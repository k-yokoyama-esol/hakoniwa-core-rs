//! Semaphore flock primitive implementing the logical master lock.
//!
//! Rust port of the C++ `hako_sem_flock.{hpp,cpp}`.
//!
//! The C++ module layers a small semaphore protocol on top of the raw flock
//! object implemented in `hako_flock`. A single master lock is expressed as a
//! set of integer semaphores carved out of the shared flock file `flock.bin`:
//!
//! * index 0 — the **master semaphore**, whose value is `1` when unlocked and
//!   `0` when locked.
//! * index 1 — the **asset semaphore** for asset 0 (the built-in conductor).
//! * index 2 — the **asset semaphore** for asset 1.
//! * …
//! * index N+1 — the **asset semaphore** for asset N-1.
//!
//! Each semaphore carries an owner identity: a 48-byte `master_lock_metadata`
//! block written at offset `4 * HAKO_CONFIG_MAX_SEM` that records the magic,
//! version, state, owner pid + start token, generation and a checksum. The
//! metadata lets the runtime tell a lock still held by a live process apart
//! from one left behind by a crashed one.
//!
//! The public free functions mirror the C++ header
//! `hako_sem_flock.hpp` exactly. The fail-stop semantics of the C++
//! `throw MasterLockStateError(...)` are represented here by a `[[noreturn]]`
//! helper that logs to stderr and aborts the process, matching the C++
//! `HAKONIWA_FAIL_STOP` contract.

use std::mem;
use std::thread::sleep;
use std::time::Duration;

use crate::config::*;
use crate::hako::utils::hako_share::r#impl::hako_flock::{
    create_with_size as hako_flock_create_with_size, open as hako_flock_open, HakoFlockObject,
};
use crate::hako::utils::hako_share::r#impl::hako_flock_wait::{
    hako_flock_wait_checkpoint, hako_flock_wait_now_ms, HakoFlockWaitErrorType,
};
use crate::hako::utils::hako_share::r#impl::hako_master_lock_helpers::{
    MasterLockHealth, MasterLockState, MasterLockUnknownCause,
};
use crate::hako::utils::hako_share::r#impl::hako_process_identity::{
    hako_check_process_identity, HakoProcessIdentity, HakoProcessIdentityStatus,
};
use crate::hako_assert;

const HAKO_SEM_INX_MASTER: usize = 0;
const HAKO_SEM_INX_ASSETS: usize = 1;

const MASTER_LOCK_MAGIC: u32 = 0x484B464Cu32; // 'H','A','K','F' (hako-flock)
const MASTER_LOCK_VERSION: u16 = 1;
const MASTER_LOCK_METADATA_OFFSET: u64 =
    (HAKO_CONFIG_MAX_SEM as u64) * mem::size_of::<i32>() as u64;
const MASTER_LOCK_FLOCK_SIZE: u64 =
    MASTER_LOCK_METADATA_OFFSET + mem::size_of::<master_lock_metadata>() as u64;
const FLOCK_INITIALIZATION_WAIT_MS: u64 = 2000;

// ============================================================================
// metadata
// ============================================================================

/// Binary layout of the master-lock metadata block written at
/// [`MASTER_LOCK_METADATA_OFFSET`].
///
/// Mirrors the C++ `struct master_lock_metadata`, which packs `magic` and
/// `state` as `uint32_t` and `version`/`size` as `uint16_t`, followed by the
/// owner identity, generation and a checksum. The `#[repr(C)]` layout
/// guarantees the field ordering matches the on-disk layout the C++ runtime
/// reads and writes.
#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct master_lock_metadata {
    /// The magic constant [`MASTER_LOCK_MAGIC`].
    pub magic: u32,
    /// The lock version ([`MASTER_LOCK_VERSION`]).
    pub version: u16,
    /// The byte size of the metadata (`sizeof(master_lock_metadata)`).
    pub size: u16,
    /// The current state of the lock as an integer.
    pub state: u32,
    /// Reserved for future use.
    pub reserved: u32,
    /// The pid of the process that acquired the lock.
    pub owner_pid: i64,
    /// The start token of the owner process.
    pub owner_start_token: u64,
    /// A monotonically increasing generation counter.
    pub generation: u64,
    /// The [`metadata_checksum`] of this block (computed with this field set
    /// to zero).
    pub checksum: u64,
}

// ============================================================================
// errors / inspection
// ============================================================================

/// The result of a failed master-lock acquisition or a health inspection.
///
/// Mirrors the C++ `MasterLockStateError` exception, carrying the failing
/// [`MasterLockHealth`], a human-readable message and the
/// [`MasterLockUnknownCause`].
#[derive(Debug, Clone)]
pub struct MasterLockStateError {
    /// The health of the lock when the error occurred.
    pub health: MasterLockHealth,
    /// A human-readable description of the failure.
    pub reason: String,
    /// The cause of the unknown classification.
    pub unknown_cause: MasterLockUnknownCause,
    /// The owner pid recorded when the error occurred (0 when unknown).
    pub owner_pid: i64,
    /// The generation recorded when the error occurred (0 when unknown).
    pub generation: u64,
}

impl MasterLockStateError {
    /// The health of the lock when the error occurred.
    pub fn health(&self) -> MasterLockHealth {
        self.health
    }

    /// The cause of the unknown classification.
    pub fn unknown_cause(&self) -> MasterLockUnknownCause {
        self.unknown_cause
    }
}

/// A snapshot of the current master-lock state.
///
/// Mirrors the C++ `struct master_lock_inspection`, which records the counter
/// value, the owner identity, the generation, the [`MasterLockState`], the
/// [`MasterLockHealth`] and the [`MasterLockUnknownCause`] plus a textual
/// reason.
#[derive(Debug, Clone)]
pub struct MasterLockInspection {
    /// The raw value of the master semaphore (1 = unlocked, 0 = locked).
    pub counter: i32,
    /// The owner pid recorded in the metadata (0 when unknown).
    pub owner_pid: i64,
    /// The owner start token recorded in the metadata (0 when unknown).
    pub owner_start_token: u64,
    /// The generation recorded in the metadata (0 when unknown).
    pub generation: u64,
    /// The current state of the lock.
    pub state: MasterLockState,
    /// The health of the lock.
    pub health: MasterLockHealth,
    /// The cause of the unknown classification.
    pub unknown_cause: MasterLockUnknownCause,
    /// A human-readable reason for the current state.
    pub reason: String,
}

/// Outcome of a master-lock acquire/release attempt at the FFI boundary.
///
/// The C++ pro layer (`hako::utils::sem::flock`) expects `master_lock`/
/// `master_unlock` to *raise* a C++ exception on failure — `MasterLockStateError`
/// for a health failure, `HakoFlockWaitError` for a bounded-wait timeout
/// or interruption — rather than aborting the process. The Rust core therefore
/// returns this structured outcome instead of aborting; the aborting public
/// wrappers preserve the Rust controllers' fail-stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterLockOutcome {
    /// The lock was acquired (or released) successfully.
    Acquired,
    /// A bounded file-lock wait elapsed while waiting for the master lock.
    WaitTimeout,
    /// The bounded file-lock wait was interrupted by an external signal flag.
    WaitInterrupted,
    /// The lock's health was not `Ok`; [`MasterLockAttempt::inspection`] carries
    /// the failing [`MasterLockInspection`].
    HealthFailure,
}

/// Result of a master-lock attempt: the outcome plus, on a health failure,
/// the inspection that explains it.
pub struct MasterLockAttempt {
    pub outcome: MasterLockOutcome,
    pub inspection: Option<MasterLockInspection>,
}

// ============================================================================
// metadata checksum
// ============================================================================

/// Compute the FNV-1a checksum of a `master_lock_metadata` block.
///
/// The checksum is computed over the block with the `checksum` field set to
/// zero, exactly as the C++ `metadata_checksum` does.
fn metadata_checksum(metadata: &master_lock_metadata) -> u64 {
    let copy = *metadata;
    let mut copy = copy;
    copy.checksum = 0;
    let bytes = unsafe { std::mem::transmute::<&master_lock_metadata, &[u8; 48]>(&copy) };
    let mut hash: u64 = 1469598103934665603;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

// ============================================================================
// flock path / handle
// ============================================================================

/// Resolve the flock file path from the `core_mmap_path` config value.
///
/// There is no `./flock` working-directory fallback: a missing or invalid
/// config is a configuration error and must fail the operation (see
/// [`core_mmap_path`]). Callers surface the `Err` as a fail-stop, a `-1`
/// return, or an inspection reason, matching their existing error contract.
///
/// [`core_mmap_path`]: crate::hako::utils::hako_config_loader::core_mmap_path
fn flock_path() -> Result<String, String> {
    let core_mmap_path = crate::hako::utils::hako_config_loader::core_mmap_path()?;
    Ok(format!("{}/flock.bin", core_mmap_path))
}

/// The flock handle guarded by [`LOCK_STATE`].
///
/// Mirrors the C++ `flock_handle` thread_local pointer.
static LOCK_STATE: std::sync::Mutex<Option<HakoFlockObject>> = std::sync::Mutex::new(None);

/// Returns a guard over the flock, opening the handle on first use.
///
/// The handle is (re)loaded inside a single critical section that holds
/// [`LOCK_STATE`] for the whole call and then hands the guard out. Because
/// callers keep that `MutexGuard<'static>` open across the flock operations
/// below (`flock.acquire()`, `read_bytes`, …), no other thread can acquire
/// `LOCK_STATE` in the meantime. That closes the TOCTOU window that made the
/// mmap tests fail ~1 in 3 runs: previously `ensure_flock_loaded()` released
/// `LOCK_STATE` and `flock_guard()` re-acquired it, so a concurrent
/// `create()`/`destroy()` could reset `LOCK_STATE` to `None` between those two
/// steps, handing a `None` guard back to a caller that then hit
/// `expect("flock loaded")`.
fn flock_guard() -> std::sync::MutexGuard<'static, Option<HakoFlockObject>> {
    let mut guard = LOCK_STATE.lock().unwrap();
    if guard.is_some() {
        return guard;
    }
    let path = match flock_path() {
        Ok(p) => p,
        Err(err) => hako_flock_throw(&err),
    };
    match hako_flock_open(&path) {
        Some(handle) => {
            *guard = Some(handle);
        }
        None => {
            hako_flock_throw(&format!("unable to open flock file at {}", path));
        }
    }
    guard
}

/// Fail-stop: log to stderr and abort, matching the C++ `[[noreturn]]`
/// `throw`/`HAKONIWA_FAIL_STOP` contract.
fn hako_flock_throw(message: &str) -> ! {
    eprintln!("HAKONIWA_FAIL_STOP {}", message);
    // Abort the process (fail-stop). `abort` never returns, so this `[[noreturn]]`
    // helper is complete.
    std::process::abort();
}

/// Sleep helper mirroring the C++ `std::this_thread::sleep_for(20ms)`.
fn sleep_20ms() {
    sleep(Duration::from_millis(20));
}

// ============================================================================
// metadata read / write
// ============================================================================

fn read_metadata(handle: &HakoFlockObject, metadata: &mut master_lock_metadata) -> bool {
    if handle.size()
        < (MASTER_LOCK_METADATA_OFFSET + mem::size_of::<master_lock_metadata>() as u64) as usize
    {
        return false;
    }
    let mut bytes = vec![0u8; mem::size_of::<master_lock_metadata>()];
    if !handle.read_bytes(MASTER_LOCK_METADATA_OFFSET as usize, &mut bytes) {
        return false;
    }
    let raw = unsafe { *(bytes.as_ptr() as *const master_lock_metadata) };
    *metadata = raw;
    true
}

fn write_metadata(handle: &HakoFlockObject, metadata: &mut master_lock_metadata) -> bool {
    let checksum = metadata_checksum(metadata);
    metadata.checksum = checksum;
    let bytes: &[u8; 48] =
        unsafe { std::mem::transmute::<&master_lock_metadata, &[u8; 48]>(metadata) };
    handle.write_bytes(MASTER_LOCK_METADATA_OFFSET as usize, bytes)
}

fn new_metadata(state: MasterLockState) -> master_lock_metadata {
    master_lock_metadata {
        magic: MASTER_LOCK_MAGIC,
        version: MASTER_LOCK_VERSION,
        size: mem::size_of::<master_lock_metadata>() as u16,
        state: state as u32,
        reserved: 0,
        owner_pid: 0,
        owner_start_token: 0,
        generation: 0,
        checksum: 0,
    }
}

// ============================================================================
// inspection
// ============================================================================

fn inspect_locked(handle: &HakoFlockObject) -> MasterLockInspection {
    let mut result = MasterLockInspection {
        counter: 0,
        owner_pid: 0,
        owner_start_token: 0,
        generation: 0,
        state: MasterLockState::Unlocked,
        health: MasterLockHealth::Unknown,
        unknown_cause: MasterLockUnknownCause::None,
        reason: String::new(),
    };

    let mut counter_bytes = [0u8; mem::size_of::<i32>()];
    if !handle.read_bytes(0, &mut counter_bytes) {
        result.unknown_cause = MasterLockUnknownCause::Corrupt;
        result.reason = "master lock counter cannot be read".to_string();
        return result;
    }
    result.counter = i32::from_ne_bytes(counter_bytes);

    let mut metadata = master_lock_metadata {
        magic: 0,
        version: 0,
        size: 0,
        state: 0,
        reserved: 0,
        owner_pid: 0,
        owner_start_token: 0,
        generation: 0,
        checksum: 0,
    };
    if !read_metadata(handle, &mut metadata) {
        result.unknown_cause = MasterLockUnknownCause::Format;
        result.reason = "master lock owner metadata is missing (legacy flock.bin)".to_string();
        return result;
    }
    if metadata.magic != MASTER_LOCK_MAGIC {
        result.unknown_cause = MasterLockUnknownCause::Format;
        result.reason = "master lock owner metadata magic is incompatible".to_string();
        return result;
    }
    if metadata.version != MASTER_LOCK_VERSION
        || metadata.size as usize != mem::size_of::<master_lock_metadata>()
    {
        result.unknown_cause = MasterLockUnknownCause::Unsupported;
        result.reason = "master lock owner metadata version is incompatible".to_string();
        return result;
    }
    if metadata.checksum != metadata_checksum(&metadata) {
        result.unknown_cause = MasterLockUnknownCause::Corrupt;
        result.reason = "master lock owner metadata checksum is invalid".to_string();
        return result;
    }
    if metadata.state > (MasterLockState::Releasing as u32) {
        result.unknown_cause = MasterLockUnknownCause::Corrupt;
        result.reason = "master lock owner metadata state is invalid".to_string();
        return result;
    }
    result.state = match metadata.state {
        0 => MasterLockState::Unlocked,
        1 => MasterLockState::Acquiring,
        2 => MasterLockState::Locked,
        3 => MasterLockState::Releasing,
        _ => MasterLockState::Unlocked,
    };
    result.owner_pid = metadata.owner_pid;
    result.owner_start_token = metadata.owner_start_token;
    result.generation = metadata.generation;

    if result.state == MasterLockState::Unlocked {
        if result.counter == 1 && result.owner_pid == 0 && result.owner_start_token == 0 {
            result.health = MasterLockHealth::Ok;
            result.reason = "master lock is unlocked".to_string();
        } else {
            result.unknown_cause = MasterLockUnknownCause::Corrupt;
            result.reason = "unlocked master lock metadata is inconsistent".to_string();
        }
        return result;
    }

    let owner_status = hako_check_process_identity(&HakoProcessIdentity {
        pid: result.owner_pid,
        start_token: result.owner_start_token,
    });
    if owner_status == HakoProcessIdentityStatus::Dead {
        result.health = MasterLockHealth::Abort;
        result.reason = "master lock owner process is no longer alive".to_string();
        return result;
    }
    if owner_status == HakoProcessIdentityStatus::Unknown {
        result.unknown_cause = MasterLockUnknownCause::Identity;
        result.reason = "master lock owner identity cannot be verified".to_string();
        return result;
    }
    if result.state == MasterLockState::Locked && result.counter == 0 {
        result.health = MasterLockHealth::Ok;
        result.reason = "master lock is held by a live process".to_string();
        return result;
    }
    result.unknown_cause = MasterLockUnknownCause::Corrupt;
    result.reason = "master lock transition was left incomplete".to_string();
    result
}

// ============================================================================
// throw_lock_health / actionable_reason
// ============================================================================

fn actionable_reason(inspection: &MasterLockInspection) -> String {
    let mut message = inspection.reason.clone();
    if inspection.health == MasterLockHealth::Abort
        || inspection.unknown_cause == MasterLockUnknownCause::Format
        || inspection.unknown_cause == MasterLockUnknownCause::Corrupt
        || inspection.unknown_cause == MasterLockUnknownCause::Unsupported
    {
        message += "; stop every Hakoniwa process, install one Core version, then run 'hako-cmd recover' before restarting";
    } else if inspection.unknown_cause == MasterLockUnknownCause::Identity {
        message += "; fix process-inspection permissions or retry with a bounded wait; do not recover while owner liveness is unknown";
    }
    message
}

/// Fail-stop with a full health report, matching the C++ `throw_lock_health`.
fn throw_lock_health(inspection: &MasterLockInspection) -> ! {
    let message = actionable_reason(inspection);
    eprintln!(
        "HAKONIWA_FAIL_STOP health={} unknown_cause={} owner_pid={} generation={} reason={}",
        master_lock_health_name(inspection.health),
        master_lock_unknown_cause_name(inspection.unknown_cause),
        inspection.owner_pid,
        inspection.generation,
        message,
    );
    let error = MasterLockStateError {
        health: inspection.health,
        reason: message,
        unknown_cause: inspection.unknown_cause,
        owner_pid: inspection.owner_pid,
        generation: inspection.generation,
    };
    eprintln!("  -> {}", error.reason);
    std::process::abort();
}

// ============================================================================
// flock initialization
// ============================================================================

fn initialize_new_flock() {
    {
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        flock.acquire().unwrap();
        for i in 0..HAKO_CONFIG_MAX_SEM {
            let value: i32 = if i == HAKO_SEM_INX_MASTER { 1 } else { 0 };
            if !flock.write_bytes(i * mem::size_of::<i32>(), &value.to_ne_bytes()) {
                flock.release();
                throw_lock_health(&MasterLockInspection {
                    counter: 0,
                    owner_pid: 0,
                    owner_start_token: 0,
                    generation: 0,
                    state: MasterLockState::Unlocked,
                    health: MasterLockHealth::Unknown,
                    unknown_cause: MasterLockUnknownCause::System,
                    reason: "failed to initialize semaphore counters".to_string(),
                });
            }
        }
        let mut metadata = new_metadata(MasterLockState::Unlocked);
        if !write_metadata(flock, &mut metadata) {
            flock.release();
            throw_lock_health(&MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Unknown,
                unknown_cause: MasterLockUnknownCause::System,
                reason: "failed to initialize master lock owner metadata".to_string(),
            });
        }
        flock.release();
    }
}

fn wait_for_existing_flock_initialization(handle: &HakoFlockObject) {
    let initial_size = handle.size();
    if initial_size == MASTER_LOCK_METADATA_OFFSET as usize {
        // Exact legacy layout: do not reinterpret it as an in-progress v1 file
        // and do not delay or modify it.
        return;
    }
    let deadline_ms = hako_flock_wait_now_ms() + FLOCK_INITIALIZATION_WAIT_MS;
    loop {
        if hako_flock_wait_now_ms() >= deadline_ms {
            break;
        }
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        let lock_result = flock.try_acquire_status();
        if lock_result < 0 {
            return;
        }
        if lock_result == 0 {
            let mut metadata = master_lock_metadata {
                magic: 0,
                version: 0,
                size: 0,
                state: 0,
                reserved: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                checksum: 0,
            };
            let initialized = read_metadata(flock, &mut metadata)
                && metadata.magic == MASTER_LOCK_MAGIC
                && metadata.version == MASTER_LOCK_VERSION
                && metadata.size as usize == mem::size_of::<master_lock_metadata>()
                && metadata.checksum == metadata_checksum(&metadata);
            flock.release();
            if initialized {
                return;
            }
        }
        // Release LOCK_STATE before sleeping: the handle mutex is process-wide,
        // and the C++ reference's thread_local handle never blocks other
        // threads. Holding it across the sleep deadlocks a conductor thread
        // in the same process that needs flock_guard() to unlock.
        drop(guard);
        sleep_20ms();
    }
    // A legacy or interrupted flock.bin must remain untouched. Its first
    // logical lock operation will report UNKNOWN through inspect_locked().
}

fn reset_asset_semaphores_for_clean_master_start() {
    {
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        flock.acquire().unwrap();
        let inspection = inspect_locked(flock);
        if inspection.health == MasterLockHealth::Ok
            && inspection.state == MasterLockState::Unlocked
            && inspection.counter == 1
        {
            for index in HAKO_SEM_INX_ASSETS..HAKO_CONFIG_MAX_SEM {
                let value: i32 = 0;
                if !flock.write_bytes(index * mem::size_of::<i32>(), &value.to_ne_bytes()) {
                    flock.release();
                    throw_lock_health(&MasterLockInspection {
                        counter: 0,
                        owner_pid: 0,
                        owner_start_token: 0,
                        generation: 0,
                        state: MasterLockState::Unlocked,
                        health: MasterLockHealth::Unknown,
                        unknown_cause: MasterLockUnknownCause::System,
                        reason: "failed to reset asset semaphore counters".to_string(),
                    });
                }
            }
        }
        flock.release();
    }
}

// ============================================================================
// semaphore primitives
// ============================================================================

fn semaphore_down(index: usize) {
    let started_at_ms = hako_flock_wait_now_ms();
    loop {
        if let Err(_err) = hako_flock_wait_checkpoint(started_at_ms) {
            hako_flock_throw(&format!("semaphore_down timed out on index {}", index));
        }
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        flock.acquire().unwrap();
        let mut buf = [0u8; 4];
        flock.read_bytes(index * mem::size_of::<i32>(), &mut buf);
        let value = i32::from_ne_bytes(buf);
        if value > 0 {
            let new_value = value - 1;
            flock.write_bytes(index * mem::size_of::<i32>(), &new_value.to_ne_bytes());
            flock.release();
            return;
        }
        flock.release();
        // See master_lock: never sleep while holding the process-wide handle mutex.
        drop(guard);
        sleep_20ms();
    }
}

fn semaphore_up(index: usize) {
    let mut guard = flock_guard();
    let flock = guard.as_mut().expect("flock loaded");
    flock.acquire().unwrap();
    let mut buf = [0u8; 4];
    flock.read_bytes(index * mem::size_of::<i32>(), &mut buf);
    let value = i32::from_ne_bytes(buf);
    let new_value = value + 1;
    flock.write_bytes(index * mem::size_of::<i32>(), &new_value.to_ne_bytes());
    flock.release();
}

// ============================================================================
// public API
// ============================================================================

/// Open/create the flock. Returns `key` on success or `-1` on failure.
///
/// Mirrors the C++ `create(int32_t key)`.
#[allow(non_snake_case)]
pub fn create(key: i32) -> i32 {
    let path = match flock_path() {
        Ok(p) => p,
        Err(err) => {
            eprintln!("ERROR: hako_sem_flock::create: {}", err);
            return -1;
        }
    };
    {
        let mut guard = LOCK_STATE.lock().unwrap();
        if guard.is_some() {
            let _ = guard.as_mut().unwrap().destroy();
            *guard = None;
        }
    }
    let handle = match hako_flock_create_with_size(&path, MASTER_LOCK_FLOCK_SIZE as usize) {
        Some(h) => h,
        None => return -1,
    };
    if handle.created() {
        initialize_new_flock();
    } else {
        // A concurrent creator publishes flock.bin before it can commit the
        // versioned metadata. Wait only here (never in the default check path)
        // so normal simultaneous startup does not mistake that short window for
        // a legacy/corrupt session. The wait is bounded and does not modify
        // legacy files.
        wait_for_existing_flock_initialization(&handle);
        if key == HAKO_SHARED_MEMORY_ID_0 {
            reset_asset_semaphores_for_clean_master_start();
        }
    }
    key
}

/// Destroy the flock handle.
///
/// Mirrors the C++ `destroy(int32_t sem_id)`.
#[allow(non_snake_case)]
pub fn destroy(sem_id: i32) {
    hako_assert!(sem_id >= 0);
    {
        let mut guard = LOCK_STATE.lock().unwrap();
        if guard.is_some() {
            let _ = guard.as_mut().unwrap().destroy();
            *guard = None;
        }
    }
}

/// Acquire the asset lock for `asset_id`.
///
/// Mirrors the C++ `asset_down(int32_t sem_id, int32_t asset_id)`.
#[allow(non_snake_case)]
pub fn asset_down(sem_id: i32, asset_id: i32) {
    hako_assert!(sem_id >= 0);
    semaphore_down(HAKO_SEM_INX_ASSETS + asset_id as usize);
}

/// Release the asset lock for `asset_id`.
///
/// Mirrors the C++ `asset_up(int32_t sem_id, int32_t asset_id)`.
#[allow(non_snake_case)]
pub fn asset_up(sem_id: i32, asset_id: i32) {
    hako_assert!(sem_id >= 0);
    semaphore_up(HAKO_SEM_INX_ASSETS + asset_id as usize);
}

/// Acquire the master lock, retrying until the bounded wait elapses.
///
/// Public wrapper preserving the Rust controllers' fail-stop: a health
/// failure aborts (via [`throw_lock_health`]), while a bounded-wait timeout
/// or interruption returns gracefully — exactly the previous behaviour. The
/// structured [`master_lock_core`] result is what the FFI boundary consumes
/// to raise the C++ `MasterLockStateError` / `HakoFlockWaitError`.
#[allow(non_snake_case)]
pub fn master_lock(sem_id: i32) {
    hako_assert!(sem_id >= 0);
    let attempt = master_lock_core(sem_id);
    if attempt.outcome == MasterLockOutcome::HealthFailure {
        // The inspection is always present on a health failure.
        throw_lock_health(attempt.inspection.as_ref().unwrap());
    }
    // Acquired / WaitTimeout / WaitInterrupted: return, matching the
    // Rust controllers' historical graceful bail-out.
}

#[doc(hidden)]
pub fn master_lock_core(sem_id: i32) -> MasterLockAttempt {
    hako_assert!(sem_id >= 0);
    let owner = match HakoProcessIdentity::current() {
        Ok(id) => id,
        Err(_) => {
            return MasterLockAttempt {
                outcome: MasterLockOutcome::HealthFailure,
                inspection: Some(MasterLockInspection {
                    counter: 0,
                    owner_pid: 0,
                    owner_start_token: 0,
                    generation: 0,
                    state: MasterLockState::Unlocked,
                    health: MasterLockHealth::Unknown,
                    unknown_cause: MasterLockUnknownCause::Identity,
                    reason: "current process identity cannot be determined".to_string(),
                }),
            };
        }
    };
    let started_at_ms = hako_flock_wait_now_ms();
    loop {
        if let Err(err) = hako_flock_wait_checkpoint(started_at_ms) {
            // Bounded wait elapsed (or was interrupted) — report the outcome.
            return MasterLockAttempt {
                outcome: match err.error_type() {
                    HakoFlockWaitErrorType::Interrupted => MasterLockOutcome::WaitInterrupted,
                    _ => MasterLockOutcome::WaitTimeout,
                },
                inspection: None,
            };
        }
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        flock.acquire().unwrap();
        let inspection = inspect_locked(flock);
        if inspection.health != MasterLockHealth::Ok {
            flock.release();
            if inspection.health == MasterLockHealth::Unknown
                && inspection.unknown_cause == MasterLockUnknownCause::Identity
                && crate::hako::utils::hako_share::r#impl::hako_flock_wait::hako_flock_wait_is_enabled()
            {
                // Never sleep while holding the process-wide handle mutex:
                // another thread in this process (e.g. an in-process conductor
                // releasing the master lock) would block in flock_guard() and
                // deadlock. The C++ handle is thread_local and never blocks
                // other threads.
                drop(guard);
                sleep_20ms();
                continue;
            }
            return MasterLockAttempt {
                outcome: MasterLockOutcome::HealthFailure,
                inspection: Some(inspection),
            };
        }
        if inspection.state == MasterLockState::Unlocked && inspection.counter == 1 {
            let mut metadata = master_lock_metadata {
                magic: 0,
                version: 0,
                size: 0,
                state: 0,
                reserved: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                checksum: 0,
            };
            if !read_metadata(flock, &mut metadata) {
                flock.release();
                return MasterLockAttempt {
                    outcome: MasterLockOutcome::HealthFailure,
                    inspection: Some(MasterLockInspection {
                        counter: 0,
                        owner_pid: 0,
                        owner_start_token: 0,
                        generation: 0,
                        state: MasterLockState::Unlocked,
                        health: MasterLockHealth::Unknown,
                        unknown_cause: MasterLockUnknownCause::Corrupt,
                        reason: "master lock metadata disappeared during acquisition".to_string(),
                    }),
                };
            }
            metadata.state = MasterLockState::Acquiring as u32;
            metadata.owner_pid = owner.pid;
            metadata.owner_start_token = owner.start_token;
            metadata.generation += 1;
            if !write_metadata(flock, &mut metadata) {
                flock.release();
                return MasterLockAttempt {
                    outcome: MasterLockOutcome::HealthFailure,
                    inspection: Some(MasterLockInspection {
                        counter: 0,
                        owner_pid: 0,
                        owner_start_token: 0,
                        generation: 0,
                        state: MasterLockState::Unlocked,
                        health: MasterLockHealth::Unknown,
                        unknown_cause: MasterLockUnknownCause::System,
                        reason: "failed to record master lock acquisition".to_string(),
                    }),
                };
            }
            let locked_counter: i32 = 0;
            if !flock.write_bytes(0, &locked_counter.to_ne_bytes()) {
                flock.release();
                return MasterLockAttempt {
                    outcome: MasterLockOutcome::HealthFailure,
                    inspection: Some(MasterLockInspection {
                        counter: 0,
                        owner_pid: owner.pid,
                        owner_start_token: owner.start_token,
                        generation: metadata.generation,
                        state: MasterLockState::Unlocked,
                        health: MasterLockHealth::Abort,
                        unknown_cause: MasterLockUnknownCause::Corrupt,
                        reason: "master lock counter acquisition failed".to_string(),
                    }),
                };
            }
            metadata.state = MasterLockState::Locked as u32;
            if !write_metadata(flock, &mut metadata) {
                flock.release();
                return MasterLockAttempt {
                    outcome: MasterLockOutcome::HealthFailure,
                    inspection: Some(MasterLockInspection {
                        counter: 0,
                        owner_pid: owner.pid,
                        owner_start_token: owner.start_token,
                        generation: metadata.generation,
                        state: MasterLockState::Unlocked,
                        health: MasterLockHealth::Abort,
                        unknown_cause: MasterLockUnknownCause::Corrupt,
                        reason: "master lock acquisition metadata was not committed".to_string(),
                    }),
                };
            }
            flock.release();
            return MasterLockAttempt {
                outcome: MasterLockOutcome::Acquired,
                inspection: None,
            };
        }
        flock.release();
        // Never sleep while holding the process-wide handle mutex (see above):
        // the conductor thread in this same process must be able to enter
        // flock_guard() to release the master lock we are waiting on.
        drop(guard);
        sleep_20ms();
    }
}

/// Release the master lock.
///
/// Release the master lock.
///
/// Mirrors the C++ `master_unlock(int32_t sem_id)`. Public wrapper preserving
/// the Rust controllers' fail-stop: a health failure aborts. The structured
/// [`master_unlock_core`] result is consumed by the FFI boundary to raise the
/// C++ `MasterLockStateError`.
#[allow(non_snake_case)]
pub fn master_unlock(sem_id: i32) {
    hako_assert!(sem_id >= 0);
    let attempt = master_unlock_core(sem_id);
    if attempt.outcome == MasterLockOutcome::HealthFailure {
        throw_lock_health(attempt.inspection.as_ref().unwrap());
    }
}

#[doc(hidden)]
pub fn master_unlock_core(sem_id: i32) -> MasterLockAttempt {
    hako_assert!(sem_id >= 0);
    let owner = match HakoProcessIdentity::current() {
        Ok(id) => id,
        Err(_) => {
            return MasterLockAttempt {
                outcome: MasterLockOutcome::HealthFailure,
                inspection: Some(MasterLockInspection {
                    counter: 0,
                    owner_pid: 0,
                    owner_start_token: 0,
                    generation: 0,
                    state: MasterLockState::Unlocked,
                    health: MasterLockHealth::Unknown,
                    unknown_cause: MasterLockUnknownCause::Identity,
                    reason: "current process identity cannot be determined".to_string(),
                }),
            };
        }
    };
    let mut guard = flock_guard();
    let flock = guard.as_mut().expect("flock loaded");
    flock.acquire().unwrap();
    let inspection = inspect_locked(flock);
    if inspection.health != MasterLockHealth::Ok
        || inspection.state != MasterLockState::Locked
        || inspection.owner_pid != owner.pid
        || inspection.owner_start_token != owner.start_token
    {
        flock.release();
        if inspection.health == MasterLockHealth::Ok {
            return MasterLockAttempt {
                outcome: MasterLockOutcome::HealthFailure,
                inspection: Some(MasterLockInspection {
                    counter: inspection.counter,
                    owner_pid: inspection.owner_pid,
                    owner_start_token: inspection.owner_start_token,
                    generation: inspection.generation,
                    state: inspection.state,
                    health: MasterLockHealth::Unknown,
                    unknown_cause: MasterLockUnknownCause::Identity,
                    reason: "master unlock attempted by a non-owner process".to_string(),
                }),
            };
        }
        return MasterLockAttempt {
            outcome: MasterLockOutcome::HealthFailure,
            inspection: Some(inspection),
        };
    }
    let mut metadata = master_lock_metadata {
        magic: 0,
        version: 0,
        size: 0,
        state: 0,
        reserved: 0,
        owner_pid: 0,
        owner_start_token: 0,
        generation: 0,
        checksum: 0,
    };
    if !read_metadata(flock, &mut metadata) {
        flock.release();
        return MasterLockAttempt {
            outcome: MasterLockOutcome::HealthFailure,
            inspection: Some(MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Unknown,
                unknown_cause: MasterLockUnknownCause::Corrupt,
                reason: "master lock metadata disappeared during release".to_string(),
            }),
        };
    }
    metadata.state = MasterLockState::Releasing as u32;
    if !write_metadata(flock, &mut metadata) {
        flock.release();
        return MasterLockAttempt {
            outcome: MasterLockOutcome::HealthFailure,
            inspection: Some(MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Abort,
                unknown_cause: MasterLockUnknownCause::Corrupt,
                reason: "failed to record master lock release".to_string(),
            }),
        };
    }
    let unlocked_counter: i32 = 1;
    if !flock.write_bytes(0, &unlocked_counter.to_ne_bytes()) {
        flock.release();
        return MasterLockAttempt {
            outcome: MasterLockOutcome::HealthFailure,
            inspection: Some(MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Abort,
                unknown_cause: MasterLockUnknownCause::Corrupt,
                reason: "master lock counter release failed".to_string(),
            }),
        };
    }
    metadata.state = MasterLockState::Unlocked as u32;
    metadata.owner_pid = 0;
    metadata.owner_start_token = 0;
    if !write_metadata(flock, &mut metadata) {
        flock.release();
        return MasterLockAttempt {
            outcome: MasterLockOutcome::HealthFailure,
            inspection: Some(MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Abort,
                unknown_cause: MasterLockUnknownCause::Corrupt,
                reason: "master lock release metadata was not committed".to_string(),
            }),
        };
    }
    flock.release();
    MasterLockAttempt {
        outcome: MasterLockOutcome::Acquired,
        inspection: None,
    }
}

/// Inspect the current master-lock state.
///
/// Mirrors the C++ `inspect_master_lock(uint32_t timeout_ms, bool force_wait)`.
/// Returns a [`MasterLockInspection`] snapshot.
#[allow(non_snake_case)]
pub fn inspect_master_lock(timeout_ms: u32, force_wait: bool) -> MasterLockInspection {
    let filepath = match flock_path() {
        Ok(p) => p,
        Err(err) => {
            return MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Unknown,
                unknown_cause: MasterLockUnknownCause::System,
                reason: err,
            };
        }
    };
    if hako_flock_open(&filepath).is_none() {
        return MasterLockInspection {
            counter: 0,
            owner_pid: 0,
            owner_start_token: 0,
            generation: 0,
            state: MasterLockState::Unlocked,
            health: MasterLockHealth::Unknown,
            unknown_cause: MasterLockUnknownCause::System,
            reason: "flock.bin cannot be opened".to_string(),
        };
    };

    let mut guard = flock_guard();
    let flock = guard.as_mut().expect("flock loaded");
    if force_wait {
        // The scope must stay alive across the acquire so the bounded wait
        // timeout is honoured; dropping it immediately would block forever.
        let _wait_scope =
            crate::hako::utils::hako_share::r#impl::hako_flock_wait::HakoFlockWaitScope::new(
                crate::hako::utils::hako_share::r#impl::hako_flock_wait::HakoFlockWaitOptions {
                    timeout_ms,
                    interrupted: None,
                },
            );
        if let Err(err) = flock.acquire() {
            // Mirrors the C++ catch: a bounded wait that elapsed reports
            // Contention; a system failure reports System. The OS lock is
            // not held here, so no release is needed.
            let unknown_cause = if err.error_type()
                == crate::hako::utils::hako_share::r#impl::hako_flock_wait::HakoFlockWaitErrorType::SystemError
            {
                MasterLockUnknownCause::System
            } else {
                MasterLockUnknownCause::Contention
            };
            return MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Unknown,
                unknown_cause,
                reason: err.to_string(),
            };
        }
    } else {
        let lock_result = flock.try_acquire_status();
        if lock_result != 0 {
            flock.release();
            let unknown_cause = if lock_result > 0 {
                MasterLockUnknownCause::Contention
            } else {
                MasterLockUnknownCause::System
            };
            let reason = if lock_result > 0 {
                "OS file lock is busy".to_string()
            } else {
                "OS file lock inspection failed".to_string()
            };
            return MasterLockInspection {
                counter: 0,
                owner_pid: 0,
                owner_start_token: 0,
                generation: 0,
                state: MasterLockState::Unlocked,
                health: MasterLockHealth::Unknown,
                unknown_cause,
                reason,
            };
        }
    }

    let inspection = inspect_locked(flock);
    flock.release();
    inspection
}

// ============================================================================
// name helpers (re-exported from hako_master_lock_helpers)
// ============================================================================

pub use crate::hako::utils::hako_share::r#impl::hako_master_lock_helpers::{
    master_lock_health_name, master_lock_state_name, master_lock_unknown_cause_name,
};

// ============================================================================
// tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_size_is_48_bytes() {
        assert_eq!(mem::size_of::<master_lock_metadata>(), 48);
    }

    #[test]
    fn magic_and_version_constants() {
        assert_eq!(MASTER_LOCK_MAGIC, 0x484B464Cu32);
        assert_eq!(MASTER_LOCK_VERSION, 1);
    }

    #[test]
    fn checksum_zeroes_checksum_field() {
        let metadata = new_metadata(MasterLockState::Unlocked);
        let checksum = metadata_checksum(&metadata);
        // The checksum over the block must equal the checksum computed with the
        // checksum field zeroed.
        let mut zeroed = metadata;
        zeroed.checksum = 0;
        assert_eq!(checksum, metadata_checksum(&zeroed));
    }

    #[test]
    fn new_metadata_has_correct_magic_version_size_state() {
        let metadata = new_metadata(MasterLockState::Locked);
        assert_eq!(metadata.magic, MASTER_LOCK_MAGIC);
        assert_eq!(metadata.version, MASTER_LOCK_VERSION);
        assert_eq!(metadata.size as usize, 48);
        assert_eq!(metadata.state, MasterLockState::Locked as u32);
        assert_eq!(metadata.checksum, 0);
    }

    #[test]
    fn inspection_default_is_unlocked() {
        let inspection = MasterLockInspection {
            counter: 1,
            owner_pid: 0,
            owner_start_token: 0,
            generation: 0,
            state: MasterLockState::Unlocked,
            health: MasterLockHealth::Ok,
            unknown_cause: MasterLockUnknownCause::None,
            reason: "test".to_string(),
        };
        assert_eq!(inspection.state, MasterLockState::Unlocked);
        assert_eq!(inspection.health, MasterLockHealth::Ok);
        assert_eq!(inspection.unknown_cause, MasterLockUnknownCause::None);
        assert_eq!(inspection.reason, "test");
    }

    #[test]
    fn error_state_accessors() {
        let error = MasterLockStateError {
            health: MasterLockHealth::Abort,
            reason: "boom".to_string(),
            unknown_cause: MasterLockUnknownCause::Corrupt,
            owner_pid: 1234,
            generation: 5,
        };
        assert_eq!(error.health(), MasterLockHealth::Abort);
        assert_eq!(error.unknown_cause(), MasterLockUnknownCause::Corrupt);
    }

    #[test]
    fn metadata_roundtrip_through_bytes() {
        let path = format!("/tmp/hako_sem_flock_test_{}.flock", std::process::id());
        let _ = std::fs::remove_file(&path);
        let mut handle = hako_flock_create_with_size(&path, 64).unwrap();
        let mut metadata = new_metadata(MasterLockState::Unlocked);
        metadata.owner_pid = 4242;
        metadata.owner_start_token = 999;
        metadata.generation = 7;
        write_metadata(&handle, &mut metadata);

        let mut read_back = master_lock_metadata {
            magic: 0,
            version: 0,
            size: 0,
            state: 0,
            reserved: 0,
            owner_pid: 0,
            owner_start_token: 0,
            generation: 0,
            checksum: 0,
        };
        assert!(read_metadata(&handle, &mut read_back));
        assert_eq!(read_back.magic, MASTER_LOCK_MAGIC);
        assert_eq!(read_back.version, MASTER_LOCK_VERSION);
        assert_eq!(read_back.size as usize, 48);
        assert_eq!(read_back.owner_pid, 4242);
        assert_eq!(read_back.owner_start_token, 999);
        assert_eq!(read_back.generation, 7);
        // The stored checksum must validate.
        assert_eq!(read_back.checksum, metadata_checksum(&read_back));

        let _ = handle.destroy();
        let _ = std::fs::remove_file(&path);
    }

    // ------------------------------------------------------------------
    // C5: corrupt master-lock metadata inspection paths
    //
    // These drive `inspect_locked` through a real flock.bin (temp config),
    // patching the on-disk metadata the way a mixed-version core or a torn
    // write would, and assert the structured health/cause classification
    // the C++ recovery tooling consumes.
    // ------------------------------------------------------------------

    /// Fresh temp config + freshly created flock. The returned id is a
    /// non-master key so `create` skips the asset-semaphore reset.
    fn flock_with_config() -> (
        crate::test_support::TempCoreConfig,
        std::sync::MutexGuard<'static, ()>,
    ) {
        let serial = crate::test_support::config_serial_lock();
        let (cfg, _dir) = crate::test_support::TempCoreConfig::new();
        assert_eq!(create(0x00FD), 0x00FD);
        (cfg, serial)
    }

    /// Patch the on-disk master-lock metadata through the cached flock handle.
    ///
    /// Bypasses `write_metadata` (which always recomputes a valid checksum):
    /// with `recompute` false the crafted `checksum` field lands on disk
    /// as-is, which is exactly how a torn write or foreign core would corrupt
    /// the block.
    fn patch_metadata(recompute: bool, mutate: impl FnOnce(&mut master_lock_metadata)) {
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        flock.acquire().unwrap();
        let mut metadata = master_lock_metadata {
            magic: 0,
            version: 0,
            size: 0,
            state: 0,
            reserved: 0,
            owner_pid: 0,
            owner_start_token: 0,
            generation: 0,
            checksum: 0,
        };
        assert!(read_metadata(flock, &mut metadata));
        mutate(&mut metadata);
        if recompute {
            metadata.checksum = metadata_checksum(&metadata);
        }
        let bytes: &[u8; 48] =
            unsafe { std::mem::transmute::<&master_lock_metadata, &[u8; 48]>(&metadata) };
        assert!(flock.write_bytes(MASTER_LOCK_METADATA_OFFSET as usize, bytes));
        flock.release();
    }

    /// Stamp the master-lock counter (offset 0) to `value`.
    fn patch_counter(value: i32) {
        let mut guard = flock_guard();
        let flock = guard.as_mut().expect("flock loaded");
        flock.acquire().unwrap();
        assert!(flock.write_bytes(0, &value.to_ne_bytes()));
        flock.release();
    }

    #[test]
    fn healthy_flock_inspects_ok() {
        let (_cfg, _serial) = flock_with_config();
        let inspection = inspect_master_lock(0, false);
        assert_eq!(inspection.health, MasterLockHealth::Ok);
        assert_eq!(inspection.state, MasterLockState::Unlocked);
        assert_eq!(inspection.unknown_cause, MasterLockUnknownCause::None);
    }

    #[test]
    fn corrupt_checksum_is_reported() {
        let (_cfg, _serial) = flock_with_config();
        patch_metadata(false, |md| md.checksum ^= 0xFFFF_FFFF_FFFF_FFFF);
        let inspection = inspect_master_lock(0, false);
        assert_eq!(inspection.health, MasterLockHealth::Unknown);
        assert_eq!(inspection.unknown_cause, MasterLockUnknownCause::Corrupt);
        assert!(
            inspection.reason.contains("checksum"),
            "{}",
            inspection.reason
        );
    }

    #[test]
    fn foreign_magic_is_reported_as_format() {
        let (_cfg, _serial) = flock_with_config();
        patch_metadata(false, |md| md.magic = 0xDEAD_BEEF);
        let inspection = inspect_master_lock(0, false);
        assert_eq!(inspection.health, MasterLockHealth::Unknown);
        assert_eq!(inspection.unknown_cause, MasterLockUnknownCause::Format);
        assert!(inspection.reason.contains("magic"), "{}", inspection.reason);
    }

    #[test]
    fn unsupported_version_is_reported() {
        let (_cfg, _serial) = flock_with_config();
        patch_metadata(true, |md| md.version = MASTER_LOCK_VERSION + 7);
        let inspection = inspect_master_lock(0, false);
        assert_eq!(inspection.health, MasterLockHealth::Unknown);
        assert_eq!(
            inspection.unknown_cause,
            MasterLockUnknownCause::Unsupported
        );
        assert!(
            inspection.reason.contains("version"),
            "{}",
            inspection.reason
        );
    }

    #[test]
    fn inconsistent_unlocked_metadata_is_corrupt() {
        let (_cfg, _serial) = flock_with_config();
        // Unlocked state must carry a zeroed owner; a leftover pid is corrupt.
        patch_metadata(true, |md| md.owner_pid = 4242);
        let inspection = inspect_master_lock(0, false);
        assert_eq!(inspection.health, MasterLockHealth::Unknown);
        assert_eq!(inspection.unknown_cause, MasterLockUnknownCause::Corrupt);
        assert!(
            inspection.reason.contains("inconsistent"),
            "{}",
            inspection.reason
        );
    }

    #[test]
    fn locked_by_dead_owner_reports_abort() {
        let (_cfg, _serial) = flock_with_config();
        // A pid far above any plausible pid_max: the kill(pid, 0) probe
        // returns ESRCH, so the identity check classifies the owner as Dead.
        let dead_pid: i64 = 0x0FFF_FFFF;
        patch_metadata(true, |md| {
            md.state = MasterLockState::Locked as u32;
            md.owner_pid = dead_pid;
            md.owner_start_token = 12345;
            md.generation = 1;
        });
        // A locked master carries counter 0 (create stamped 1).
        patch_counter(0);

        let inspection = inspect_master_lock(0, false);
        assert_eq!(inspection.health, MasterLockHealth::Abort);
        assert_eq!(inspection.state, MasterLockState::Locked);
        assert_eq!(inspection.owner_pid, dead_pid);
        assert!(
            inspection.reason.contains("no longer alive"),
            "{}",
            inspection.reason
        );

        // The locking path converts the Abort health into a structured
        // HealthFailure outcome (the FFI maps it to the health-failure code).
        let attempt = master_lock_core(0);
        assert_eq!(attempt.outcome, MasterLockOutcome::HealthFailure);
        let inspection = attempt
            .inspection
            .expect("health failure carries inspection");
        assert_eq!(inspection.health, MasterLockHealth::Abort);
    }
}
