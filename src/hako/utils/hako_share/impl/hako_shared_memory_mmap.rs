//! mmap shared-memory backend.
//!
//! Ported from the C++ `hako::utils::HakoSharedMemoryMmap` in
//! `hakoniwa-core-cpp/.../hako_share/hako_shared_memory_mmap.hpp`.
//!
//! The backend owns a map of shared-memory regions identified by an integer
//! `key`. Each region is a file-backed mmap that begins with a
//! [`SharedMemoryMetaDataType`] header describing the layout version, magic and
//! the associated semaphore `id`. The semaphore provides a cross-process
//! master lock used to coordinate concurrent access.
//!
//! This is the POSIX implementation (`hako_mmap` wraps `mmap`/`munmap`). On
//! non-POSIX hosts the underlying helpers degrade gracefully and return
//! `null_mut()`, which the callers detect.

use std::collections::HashMap;
use std::fmt;
use std::os::raw::{c_char, c_void};
use std::path::Path;

/// Append a message to `/tmp/hako_mmap_dbg.log`, flushing immediately so the
/// output survives a hard crash (SIGSEGV/SIGABRT). Used for debugging the mmap
/// backend only.
fn log_dbg(msg: impl std::fmt::Display) {
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/tmp/hako_mmap_dbg.log")
    {
        let _ = writeln!(f, "{}", msg);
    }
}

use crate::hako::utils::hako_share::r#impl::hako_mmap::{
    hako_mmap_close, hako_mmap_create, hako_mmap_destroy, hako_mmap_open, HakoMmapObjectType,
};
use crate::hako::utils::hako_share::r#impl::hako_sem_flock;

/// Magic constant embedded in the shared-memory header (C++ `HAKO_SHM_MAGIC`).
pub const HAKO_SHM_MAGIC: u32 = 0x4841_4B4F;

/// Layout version embedded in the shared-memory header (C++ `HAKO_SHM_LAYOUT_VERSION`).
pub const HAKO_SHM_LAYOUT_VERSION: u32 = 2;

/// Size of the shared-memory header, matching `sizeof(SharedMemoryMetaDataType)`.
///
/// Layout: `magic` (u32) + `version` (u32) + `shm_id` (i32) + `sem_id` (i32) +
/// `data_size` (u64) + `data[4]` (pad) = 24 + 4 = 28 bytes.
pub const SHARED_MEMORY_META_DATA_TYPE_SIZE: usize =
    std::mem::size_of::<SharedMemoryMetaDataType>();

/// Shared-memory header structure (C++ `SharedMemoryMetaDataType`).
///
/// This struct is written to the very beginning of every mmap region and is
/// validated by [`SharedMemoryMmap::load_memory_shmid`] before the region is
/// used. The layout must remain `#[repr(C)]` so that the on-disk bytes are
/// identical to the C++ original.
#[repr(C)]
pub struct SharedMemoryMetaDataType {
    /// Magic marker used to detect corruption / wrong format.
    pub magic: u32,
    /// Layout version (`HAKO_SHM_LAYOUT_VERSION`).
    pub version: u32,
    /// Shared-memory id (kept for API parity; mmap backend uses `-1`).
    pub shm_id: i32,
    /// Semaphore id used to coordinate a master lock on this region.
    pub sem_id: i32,
    /// User payload size in bytes (excludes this header).
    pub data_size: u64,
    /// Placeholder for the payload region. The real payload begins at
    /// `data[0]` (byte offset 24).
    pub data: [c_char; 4],
}

/// Per-region bookkeeping (C++ `SharedMemoryInfoType`).
#[repr(C)]
pub struct SharedMemoryInfoType {
    /// Pointer to the header of the mapped region.
    pub addr: *mut SharedMemoryMetaDataType,
    /// Shared-memory id (kept for API parity).
    pub shm_id: i32,
    /// mmap handle owned by this backend.
    pub mmap_obj: *mut HakoMmapObjectType,
    /// Semaphore id used to coordinate a master lock on this region.
    pub sem_id: i32,
}

impl fmt::Debug for SharedMemoryInfoType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharedMemoryInfoType")
            .field("addr", &self.addr)
            .field("shm_id", &self.shm_id)
            .field("sem_id", &self.sem_id)
            .field("data_size", &{
                if self.addr.is_null() {
                    0u64
                } else {
                    unsafe { (*self.addr).data_size }
                }
            })
            .finish()
    }
}

/// Error returned by the mmap shared-memory backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SharedMemoryError {
    /// The requested payload size would overflow the mmap total size.
    SizeOverflow { key: i32, size: usize },
    /// Header magic mismatch during load.
    MagicMismatch { key: i32, found: u32, expected: u32 },
    /// Layout version mismatch during load.
    VersionMismatch { key: i32, found: u32, expected: u32 },
    /// Payload size in the header does not match the requested size.
    SizeMismatch {
        key: i32,
        found: u64,
        requested: usize,
    },
    /// mmap handle could not be opened.
    MmapOpenFailed { key: i32 },
    /// The runtime config (`core_mmap_path`) could not be resolved, so the
    /// backing-file location is unknown. No working-directory fallback is
    /// attempted; the operation is refused with this diagnostic.
    ConfigUnavailable { key: i32, reason: String },
}

impl fmt::Display for SharedMemoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SharedMemoryError::SizeOverflow { key, size } => {
                write!(f, "create_memory() size overflow key={} size={}", key, size)
            }
            SharedMemoryError::MagicMismatch {
                key,
                found,
                expected,
            } => write!(
                f,
                "shared memory magic mismatch key={} magic=0x{:x} expected=0x{:x}",
                key, found, expected
            ),
            SharedMemoryError::VersionMismatch {
                key,
                found,
                expected,
            } => write!(
                f,
                "shared memory layout version mismatch key={} version={} expected={}",
                key, found, expected
            ),
            SharedMemoryError::SizeMismatch {
                key,
                found,
                requested,
            } => write!(
                f,
                "shared memory data_size mismatch key={} data_size={} requested_size={}",
                key, found, requested
            ),
            SharedMemoryError::MmapOpenFailed { key } => {
                write!(f, "hako_mmap_open() key={} failed", key)
            }
            SharedMemoryError::ConfigUnavailable { key, reason } => write!(
                f,
                "hako_mmap: core_mmap_path unavailable for key={}: {}",
                key, reason
            ),
        }
    }
}

impl std::error::Error for SharedMemoryError {}

/// mmap backend for the shared-memory layer.
///
/// Mirrors the C++ `hako::utils::HakoSharedMemoryMmap`. A single instance owns
/// the [`shared_memory_map`] that keys mmap regions by `key`.
///
/// [`shared_memory_map`]: SharedMemoryMmap::shared_memory_map
pub struct SharedMemoryMmap {
    /// Per-region bookkeeping, keyed by shared-memory `key`.
    pub shared_memory_map: HashMap<i32, SharedMemoryInfoType>,
}

impl SharedMemoryMmap {
    /// Construct a new, empty mmap backend.
    pub fn new() -> Self {
        Self {
            shared_memory_map: HashMap::new(),
        }
    }

    /// Build the per-key mmap file path (C++ `get_core_filepath`).
    ///
    /// Reads `core_mmap_path` from the parsed config and appends
    /// `/mmap-0x{key:02x}.bin`. There is no `./` working-directory fallback:
    /// a missing or invalid config is an `Err` and the caller fails the
    /// operation instead of scattering backing files into the current
    /// directory.
    fn core_filepath(&self, key: i32) -> Result<String, String> {
        let core_mmap_path = crate::hako::utils::hako_config_loader::core_mmap_path()?;
        Ok(format!("{}/mmap-0x{:x}.bin", core_mmap_path, key as u32))
    }

    /// Look up a region's info by `key`, returning an error when absent.
    fn find_memory_info(&self, key: i32) -> Result<&SharedMemoryInfoType, SharedMemoryError> {
        self.shared_memory_map
            .get(&key)
            .ok_or(SharedMemoryError::SizeOverflow { key, size: 0 })
    }

    /// Create a new mmap region (C++ `create_memory`).
    ///
    /// Allocates the file-backed region of `size`, seeds the header with the
    /// magic/version/sem_id, and registers it in [`shared_memory_map`].
    ///
    /// [`shared_memory_map`]: SharedMemoryMmap::shared_memory_map
    pub fn create_memory(&mut self, key: i32, size: usize) -> Result<(), SharedMemoryError> {
        // Size-overflow guard (C++ `size > max - sizeof(SharedMemoryMetaDataType)`).
        if size > usize::MAX - SHARED_MEMORY_META_DATA_TYPE_SIZE {
            return Err(SharedMemoryError::SizeOverflow { key, size });
        }
        let total_size = size + SHARED_MEMORY_META_DATA_TYPE_SIZE;
        let filepath = match self.core_filepath(key) {
            Ok(p) => p,
            Err(reason) => {
                eprintln!(
                    "ERROR: create_memory() key={} refused: core_mmap_path unavailable: {}",
                    key, reason
                );
                return Err(SharedMemoryError::ConfigUnavailable { key, reason });
            }
        };

        let mmap_obj = unsafe { hako_mmap_create(Path::new(&filepath), total_size) };
        if mmap_obj.is_null() {
            return Err(SharedMemoryError::MmapOpenFailed { key });
        }

        let shared_memory = HakoMmapObjectType::addr(mmap_obj);
        if shared_memory.is_null() {
            unsafe { hako_mmap_destroy(mmap_obj) };
            return Err(SharedMemoryError::MmapOpenFailed { key });
        }

        let sem_id = hako_sem_flock::create(key);
        if sem_id < 0 {
            unsafe { hako_mmap_destroy(mmap_obj) };
            return Err(SharedMemoryError::SizeOverflow { key, size });
        }

        let metap = shared_memory as *mut SharedMemoryMetaDataType;
        // Safety: `metap` points inside the mmap we just created and zero-filled.
        unsafe {
            (*metap).magic = HAKO_SHM_MAGIC;
            (*metap).version = HAKO_SHM_LAYOUT_VERSION;
            (*metap).sem_id = sem_id;
            (*metap).shm_id = -1;
            (*metap).data_size = size as u64;
        }

        let info = SharedMemoryInfoType {
            addr: metap,
            shm_id: -1,
            mmap_obj,
            sem_id,
        };
        self.shared_memory_map.insert(key, info);
        Ok(())
    }

    /// Load a region for an existing mmap by `key` (C++ `load_memory`).
    ///
    /// Returns a pointer to the payload (past the header) on success.
    pub fn load_memory(&mut self, key: i32, size: usize) -> Result<*mut c_void, SharedMemoryError> {
        if size == 0 {
            return Err(SharedMemoryError::MmapOpenFailed { key });
        }
        self.load_memory_shmid(key, -1, size)
    }

    /// Load a region, optionally reusing an existing shared-memory `shmid`
    /// (C++ `load_memory_shmid`).
    pub fn load_memory_shmid(
        &mut self,
        key: i32,
        shmid: i32,
        size: usize,
    ) -> Result<*mut c_void, SharedMemoryError> {
        log_dbg(format!("load_memory_shmid ENTRY key={} size={}", key, size));
        if shmid >= 0 {
            return Err(SharedMemoryError::MmapOpenFailed { key });
        }

        if !self.shared_memory_map.contains_key(&key) {
            let filepath = match self.core_filepath(key) {
                Ok(p) => p,
                Err(reason) => {
                    eprintln!(
                        "ERROR: load_memory() key={} refused: core_mmap_path unavailable: {}",
                        key, reason
                    );
                    return Err(SharedMemoryError::ConfigUnavailable { key, reason });
                }
            };

            let mmap_obj = unsafe { hako_mmap_open(Path::new(&filepath)) };
            if mmap_obj.is_null() {
                return Err(SharedMemoryError::MmapOpenFailed { key });
            }

            let shared_memory = HakoMmapObjectType::addr(mmap_obj);
            log_dbg(format!(
                "load_memory_shmid key={} mmap_obj={:?} shared_memory={:?}",
                key, mmap_obj, shared_memory
            ));
            if shared_memory.is_null() {
                unsafe { hako_mmap_close(mmap_obj) };
                return Err(SharedMemoryError::MmapOpenFailed { key });
            }

            let metap = shared_memory as *mut SharedMemoryMetaDataType;

            // Header fields captured by the validation block below while the
            // region is guaranteed mapped. Definite-assignment analysis proves
            // they are set on every path that reaches `info` below (every
            // mismatch returns early).
            let found_shm_id: i32;
            let found_sem_id: i32;

            // Safety: `metap` points inside the mmap we just opened.
            unsafe {
                log_dbg(format!(
                    "DEBUG metap={:?} ptr_ok magic_addr={:?} size={}",
                    metap, metap as usize, size
                ));
                // Read the fields we need before any close/munmap, since
                // `hako_mmap_close` unmaps this region and the pointers below
                // would then dangle.
                let found_magic = (*metap).magic;
                let found_version = (*metap).version;
                let found_data_size = (*metap).data_size;
                // Read the remaining header fields here too: `hako_mmap_close`
                // below would unmap the region, so reading them any later than
                // inside this block would need a second unsafe deref.
                found_shm_id = (*metap).shm_id;
                found_sem_id = (*metap).sem_id;
                if found_magic != HAKO_SHM_MAGIC {
                    hako_mmap_close(mmap_obj);
                    return Err(SharedMemoryError::MagicMismatch {
                        key,
                        found: found_magic,
                        expected: HAKO_SHM_MAGIC,
                    });
                }
                if found_version != HAKO_SHM_LAYOUT_VERSION {
                    hako_mmap_close(mmap_obj);
                    return Err(SharedMemoryError::VersionMismatch {
                        key,
                        found: found_version,
                        expected: HAKO_SHM_LAYOUT_VERSION,
                    });
                }
                if found_data_size as usize != size {
                    hako_mmap_close(mmap_obj);
                    return Err(SharedMemoryError::SizeMismatch {
                        key,
                        found: found_data_size,
                        requested: size,
                    });
                }
            }

            let info = SharedMemoryInfoType {
                addr: metap,
                shm_id: found_shm_id,
                mmap_obj,
                sem_id: found_sem_id,
            };
            self.shared_memory_map.insert(key, info);
        }

        let info = self.find_memory_info(key)?;
        // Payload pointer = header base + offset of `data` (24 bytes).
        let payload = info.addr as usize + std::mem::offset_of!(SharedMemoryMetaDataType, data);
        Ok(payload as *mut c_void)
    }

    /// Acquire the master lock on the region (C++ `lock_memory`).
    pub fn lock_memory(&mut self, key: i32) -> Result<*mut c_void, SharedMemoryError> {
        let info = self.find_memory_info(key)?;
        hako_sem_flock::master_lock(info.sem_id);
        let payload = info.addr as usize + std::mem::offset_of!(SharedMemoryMetaDataType, data);
        Ok(payload as *mut c_void)
    }

    /// Release the master lock on the region (C++ `unlock_memory`).
    pub fn unlock_memory(&mut self, key: i32) {
        if let Ok(info) = self.find_memory_info(key) {
            hako_sem_flock::master_unlock(info.sem_id);
        }
    }

    /// Destroy the region: unmap, release the semaphore, drop bookkeeping.
    /// (C++ `destroy_memory`).
    pub fn destroy_memory(&mut self, key: i32) {
        if let Some(info) = self.shared_memory_map.get(&key) {
            if !info.addr.is_null() {
                if !info.mmap_obj.is_null() {
                    unsafe { hako_mmap_destroy(info.mmap_obj) };
                }
                hako_sem_flock::destroy(info.sem_id);
                self.shared_memory_map.remove(&key);
            }
        }
    }

    /// Return the semaphore id for `key`, or `-1` when unknown (C++ `get_semid`).
    pub fn get_semid(&self, key: i32) -> i32 {
        match self.shared_memory_map.get(&key) {
            Some(i) => i.sem_id,
            None => -1,
        }
    }
}

impl Default for SharedMemoryMmap {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The mmap backend persists regions to `./mmap-0x{key}.bin`. Giving every
    // test its own `key` keeps the backing files independent so tests can run
    // in parallel without clobbering each other's header/state (e.g. the zero-
    // size test truncating the file the other tests read from).
    const KEY_ROUNDTRIP: i32 = 0x0100;
    const KEY_ZERO_SIZE: i32 = 0x0101;
    const KEY_LOAD_AFTER_CREATE: i32 = 0x0102;
    const KEY_WRONG_SIZE: i32 = 0x0103;
    const KEY_ZERO_SIZE_NOOP: i32 = 0x0104;
    const KEY_LOCK_UNKNOWN: i32 = 0x0105;
    const TEST_SIZE: usize = 1024;

    #[test]
    fn create_then_destroy_roundtrip() {
        let _serial = crate::test_support::config_serial_lock();
        let (_cfg, _dir) = crate::test_support::TempCoreConfig::new();
        let mut shm = SharedMemoryMmap::new();
        assert!(shm.create_memory(KEY_ROUNDTRIP, TEST_SIZE).is_ok());
        assert_eq!(shm.get_semid(KEY_ROUNDTRIP), KEY_ROUNDTRIP);
        // Header must have been seeded.
        let info = &shm.shared_memory_map[&KEY_ROUNDTRIP];
        assert_eq!(unsafe { (*info.addr).magic }, HAKO_SHM_MAGIC);
        assert_eq!(unsafe { (*info.addr).version }, HAKO_SHM_LAYOUT_VERSION);
        assert_eq!(unsafe { (*info.addr).data_size }, TEST_SIZE as u64);
        shm.destroy_memory(KEY_ROUNDTRIP);
        assert_eq!(shm.get_semid(KEY_ROUNDTRIP), -1);
        assert!(!shm.shared_memory_map.contains_key(&KEY_ROUNDTRIP));
    }

    #[test]
    fn create_zero_size_allocates_only_header() {
        let _serial = crate::test_support::config_serial_lock();
        let (_cfg, _dir) = crate::test_support::TempCoreConfig::new();
        let mut shm = SharedMemoryMmap::new();
        assert!(shm.create_memory(KEY_ZERO_SIZE, 0).is_ok());
        let info = &shm.shared_memory_map[&KEY_ZERO_SIZE];
        assert_eq!(unsafe { (*info.addr).data_size }, 0);
        shm.destroy_memory(KEY_ZERO_SIZE);
    }

    #[test]
    fn load_after_create_matches_data_size() {
        let _serial = crate::test_support::config_serial_lock();
        let (_cfg, _dir) = crate::test_support::TempCoreConfig::new();
        let mut shm = SharedMemoryMmap::new();
        assert!(shm.create_memory(KEY_LOAD_AFTER_CREATE, TEST_SIZE).is_ok());
        let payload = shm
            .load_memory(KEY_LOAD_AFTER_CREATE, TEST_SIZE)
            .expect("payload");
        assert!(!payload.is_null());
        // Header is 24 bytes before the payload.
        let metap = unsafe { (payload as *mut u8).sub(24) as *mut SharedMemoryMetaDataType };
        assert_eq!(unsafe { (*metap).data_size }, TEST_SIZE as u64);
        shm.destroy_memory(KEY_LOAD_AFTER_CREATE);
    }

    #[test]
    fn load_with_wrong_size_fails() {
        let _serial = crate::test_support::config_serial_lock();
        let (_cfg, _dir) = crate::test_support::TempCoreConfig::new();
        log_dbg("DEBUG test start");
        let mut shm = SharedMemoryMmap::new();
        let path = shm.core_filepath(KEY_WRONG_SIZE).expect("config installed");
        log_dbg(format!("DEBUG core_filepath={}", path));
        std::fs::create_dir_all(std::path::Path::new(&path).parent().unwrap())
            .expect("config dir must exist");
        log_dbg("DEBUG dir created");

        let mut header = unsafe { std::mem::zeroed::<SharedMemoryMetaDataType>() };
        header.magic = HAKO_SHM_MAGIC;
        header.version = HAKO_SHM_LAYOUT_VERSION;
        header.shm_id = -1;
        header.sem_id = -1;
        header.data_size = TEST_SIZE as u64;
        let header_bytes = unsafe {
            std::slice::from_raw_parts(
                &mut header as *mut SharedMemoryMetaDataType as *const u8,
                std::mem::size_of::<SharedMemoryMetaDataType>(),
            )
        };
        log_dbg(format!("DEBUG header_bytes len={}", header_bytes.len()));
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .read(true)
            .open(&path)
            .unwrap();
        file.set_len(TEST_SIZE as u64).unwrap();
        use std::io::Write;
        file.write_all(header_bytes).unwrap();
        log_dbg("DEBUG file written");

        // Request a different size than the stored one.
        log_dbg("DEBUG calling load_memory_shmid");
        let err = shm
            .load_memory_shmid(KEY_WRONG_SIZE, -1, TEST_SIZE + 8)
            .unwrap_err();
        match err {
            SharedMemoryError::SizeMismatch { .. } => {}
            other => panic!("expected SizeMismatch, got {:?}", other),
        }
        assert!(!shm.shared_memory_map.contains_key(&KEY_WRONG_SIZE));
    }

    #[test]
    fn load_zero_size_is_noop() {
        let _serial = crate::test_support::config_serial_lock();
        let (_cfg, _dir) = crate::test_support::TempCoreConfig::new();
        let mut shm = SharedMemoryMmap::new();
        assert!(shm.create_memory(KEY_ZERO_SIZE_NOOP, TEST_SIZE).is_ok());
        assert!(shm.load_memory(KEY_ZERO_SIZE_NOOP, 0).is_err());
        assert!(shm.shared_memory_map.contains_key(&KEY_ZERO_SIZE_NOOP));
        shm.destroy_memory(KEY_ZERO_SIZE_NOOP);
    }

    #[test]
    fn lock_unknown_key_returns_none() {
        let _serial = crate::test_support::config_serial_lock();
        let mut shm = SharedMemoryMmap::new();
        assert!(shm.lock_memory(KEY_LOCK_UNKNOWN).is_err());
        shm.unlock_memory(KEY_LOCK_UNKNOWN);
    }
}
