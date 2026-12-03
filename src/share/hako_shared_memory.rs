//! Shared memory interface for hakoniwa simulation
//!
//! Backs the process-lifetime master-data segment (`HAKO_SHARED_MEMORY_ID_0`)
//! used by the Rust controllers. On POSIX the C++ layout is a **file-backed
//! mmap**: every backing file is prefixed with a 32-byte
//! [`SharedMemoryMetaDataType`] header (`magic`, `version`, `data_size`, …) and
//! the actual payload begins at byte offset 24 (`&data[0]`).
//!
//! The data path is derived from the `core_mmap_path` config key so the C++
//! conductor and the Rust FFI backend map the exact same backing file
//! (`<core_mmap_path>/mmap-0x{id}.bin`), falling back to `./mmap-0x{id}.bin`
//! when the config is absent. This mirrors
//! `hako_shared_memory_mmap.cpp::get_core_filepath`.

use memmap2::MmapMut;
use std::fs::OpenOptions;

use crate::hako::utils::hako_config_loader::hako_config_load;
use crate::hako::utils::hako_share::r#impl::hako_sem_flock;

/// Magic marker written into the mmap meta header (matches C++ `HAKO_SHM_MAGIC`).
pub const HAKO_SHM_MAGIC: u32 = 0x48414B4F;

/// Layout version written into the mmap meta header (matches C++ `HAKO_SHM_LAYOUT_VERSION`).
pub const HAKO_SHM_LAYOUT_VERSION: u32 = 2;

/// Size of the mmap meta header in bytes.
///
/// C++ `SharedMemoryMetaDataType` is
/// `magic` (u32) + `version` (u32) + `shm_id` (i32) + `sem_id` (i32) +
/// `data_size` (u64) = 24 bytes, padded to a 32-byte alignment, so the payload
/// begins at byte offset 24 (`&data[0]`).
pub const SHARED_MEMORY_META_HEADER_SIZE: usize = 32;

/// Payload (data region) offset inside the mmap backing file.
pub const SHARED_MEMORY_PAYLOAD_OFFSET: usize = 24;

/// Derive the on-disk backing-file path for the mmap segment backing `id`.
///
/// The Rust shared-memory id (`HAKO_SHARED_MEMORY_ID_0`/`_1`/`_2`) is already
/// the mmap key: `HaloSharedMemoryID_0 = 0x00FF`, `HaloSharedMemoryID_1 = 0x100`,
/// `HaloSharedMemoryID_2 = 0x101`. The C++ side (see `hako_shared_memory_mmap.cpp`)
/// writes the files as `mmap-0x{key}.bin` using the id directly as the key with
/// no further offset, so `mmap-0xff.bin` (ID_0) and `mmap-0x100.bin` (ID_1).
fn mmap_segment_path(id: i32) -> String {
    let key = id;
    if let Ok(cfg) = hako_config_load() {
        if let Some(param) = cfg.param {
            if let Some(core_mmap_path) =
                param.get("core_mmap_path").and_then(|v| v.as_str())
            {
                return format!(
                    "{}/mmap-0x{key:x}.bin",
                    core_mmap_path.trim_end_matches('/'),
                    key = key as u32,
                );
            }
        }
    }
    format!("./mmap-0x{key:x}.bin", key = key as u32)
}

/// Meta header written to the front of every mmap backing file.
///
/// The layout must match the C++ `SharedMemoryMetaDataType` exactly so the C++
/// conductor and the Rust FFI backend can read each other's files.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SharedMemoryMetaDataType {
    /// Magic marker (`HAKO_SHM_MAGIC`) used to detect corruption / wrong format.
    pub magic: u32,
    /// Layout version (`HAKO_SHM_LAYOUT_VERSION`).
    pub version: u32,
    /// Shared-memory id (kept for parity; the mmap backend ignores it).
    pub shm_id: i32,
    /// Semaphore id (kept for parity; the mmap backend uses file locking).
    pub sem_id: i32,
    /// Size of the payload region in bytes (excludes this header).
    pub data_size: u64,
}

/// Shared memory handle
pub struct HakoSharedMemory {
    mmap: Option<MmapMut>,
    path: String,
    size: usize,
    /// Semaphore id of this segment (mirrors C++ `SharedMemoryInfoType::sem_id`).
    ///
    /// `create_memory` allocates it via `hako_sem_flock::create` (which stamps
    /// it into the meta header); `load_memory` reads it back from the header.
    /// `lock_memory`/`unlock_memory` use it to take the real flock-based
    /// master lock, exactly like the C++ `HakoSharedMemoryMmap` backend.
    sem_id: i32,
}

impl HakoSharedMemory {
    pub fn new() -> Self {
        Self {
            mmap: None,
            path: String::new(),
            size: 0,
            sem_id: 0,
        }
    }

    pub fn create_memory(&mut self, id: i32, size: usize) -> Result<i32, std::io::Error> {
        let path = mmap_segment_path(id);
        self.path = path.clone();
        self.size = size;

        // The backing file is `size` payload bytes plus the meta header.
        let total_size = size + SHARED_MEMORY_META_HEADER_SIZE;
        // Mirror C++ `hako_mmap_create`: create the file if missing, but only
        // grow it when it is smaller than requested — never truncate an existing
        // segment. On a simulation restart the conductor re-runs `create()` while
        // the asset processes still hold this segment mapped; truncating it out
        // from under them would fault their live mapping (SIGBUS). The caller
        // (`HakoPduData::create`) zeroes the payload in place instead.
        let file = OpenOptions::new().read(true).write(true).create(true).open(&path)?;
        if file.metadata()?.len() < total_size as u64 {
            file.set_len(total_size as u64)?;
        }

        let mmap = unsafe { MmapMut::map_mut(&file)? };
        self.mmap = Some(mmap);

        // Allocate the flock-based master lock for this segment, mirroring the
        // C++ `HakoSharedMemoryMmap::create_memory` which calls
        // `hako::utils::sem::flock::create(key)` and stamps the returned
        // sem_id into the meta header. `flock::create` is idempotent on the
        // shared `flock.bin` (it only resets the asset semaphores for the
        // master segment id).
        let sem_id = hako_sem_flock::create(id);
        self.sem_id = sem_id;

        // Stamp the meta header so the C++ conductor (and any other Rust
        // backend) can validate the file.
        let metap = self.mmap.as_mut().unwrap().as_mut_ptr() as *mut SharedMemoryMetaDataType;
        unsafe {
            (*metap).magic = HAKO_SHM_MAGIC;
            (*metap).version = HAKO_SHM_LAYOUT_VERSION;
            (*metap).shm_id = -1;
            (*metap).sem_id = sem_id;
            (*metap).data_size = size as u64;
        }

        Ok(id)
    }

    pub fn load_memory(&mut self, id: i32, size: usize) -> Result<*mut u8, std::io::Error> {
        let path = mmap_segment_path(id);
        self.path = path.clone();
        self.size = size;

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)?;

        // A destroyed (truncated) or half-written backing file maps fine but
        // faults on first touch (SIGBUS). Reject a file that cannot even hold
        // the meta header before mapping, so a stale segment fails cleanly
        // instead of crashing the header validation below. (Payload-size
        // mismatches are caught by the `data_size` header check.)
        let file_len = file.metadata()?.len();
        if file_len < SHARED_MEMORY_META_HEADER_SIZE as u64 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "hako_shared_memory: file too small key={id} size={file_len} required={}",
                    SHARED_MEMORY_META_HEADER_SIZE
                ),
            ));
        }

        let mmap = unsafe { MmapMut::map_mut(&file)? };
        self.mmap = Some(mmap);

        let base = self.mmap.as_mut().unwrap().as_mut_ptr();
        let metap = base as *mut SharedMemoryMetaDataType;

        // Validate the meta header so a corrupt / mismatched backing file
        // (e.g. from a different core version) fails fast instead of being
        // interpreted as master data. The C++ conductor writes this header, so
        // a file lacking it is not ours.
        unsafe {
            if (*metap).magic != HAKO_SHM_MAGIC {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "hako_shared_memory: magic mismatch key={id} magic=0x{:x} expected=0x{:x}",
                        (*metap).magic, HAKO_SHM_MAGIC
                    ),
                ));
            }
            if (*metap).version != HAKO_SHM_LAYOUT_VERSION {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "hako_shared_memory: version mismatch key={id} version={} expected={}",
                        (*metap).version, HAKO_SHM_LAYOUT_VERSION
                    ),
                ));
            }
            if (*metap).data_size as usize != size {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!(
                        "hako_shared_memory: data_size mismatch key={id} data_size={} requested={}",
                        (*metap).data_size, size
                    ),
                ));
            }
            // Read back the sem_id stamped by the creator (C++ conductor or a
            // prior Rust create_memory) so lock_memory/unlock_memory take the
            // same flock-based master lock. Mirrors C++ load_memory_shmid,
            // which stores `info.sem_id = metap->sem_id`.
            self.sem_id = (*metap).sem_id;
        }

        // The payload region begins after the 32-byte meta header.
        Ok(unsafe { base.byte_add(SHARED_MEMORY_PAYLOAD_OFFSET) })
    }

    /// Payload pointer into the mapped region (base + payload offset), or
    /// NULL when nothing is mapped. Mirrors C++ `&info->addr->data[0]`.
    pub fn payload_ptr(&self) -> *mut u8 {
        match self.mmap.as_ref() {
            Some(mmap) => unsafe {
                (mmap.as_ptr() as *mut u8).byte_add(SHARED_MEMORY_PAYLOAD_OFFSET)
            },
            None => std::ptr::null_mut(),
        }
    }

    /// Acquire the flock-based master lock on this segment and return the
    /// payload pointer (mirrors C++ `HakoSharedMemoryMmap::lock_memory`).
    pub fn lock_memory(&mut self, _id: i32) -> *mut u8 {
        // Take the real master lock so the conductor's state machine and the
        // assets' feedback/event paths are mutually exclusive across processes
        // (and the compiler cannot hoist the shared-memory reads out of the
        // conductor's tight loop, which has no other synchronization).
        hako_sem_flock::master_lock(self.sem_id);
        self.payload_ptr()
    }

    /// Release the flock-based master lock on this segment (mirrors C++
    /// `HakoSharedMemoryMmap::unlock_memory`).
    pub fn unlock_memory(&self, _id: i32) {
        hako_sem_flock::master_unlock(self.sem_id);
    }

    /// Semaphore id of this segment (C++ `SharedMemoryInfoType::sem_id`).
    ///
    /// Exposed for the FFI region API, whose `destroy_memory` mirrors the C++
    /// `destroy_memory` by releasing the semaphore after unmapping.
    pub fn sem_id(&self) -> i32 {
        self.sem_id
    }

    pub fn get_semid(&self, _id: i32) -> i32 {
        // File locking ID
        1
    }

    /// Destroy (truncate + close) the shared-memory segment.
    ///
    /// Rust port of the C++ `destroy_memory`. The mmap is dropped (releasing the
    /// mapping) and the backing file is truncated so a subsequent `create_memory`
    /// starts from a clean slate. Returns an error if the file cannot be removed.
    pub fn destroy_memory(&mut self, _id: i32) -> Result<(), std::io::Error> {
        // Drop the mmap (unmap), then truncate the backing file to zero size.
        self.mmap = None;
        let file = std::fs::OpenOptions::new().write(true).open(&self.path)?;
        file.set_len(0)?;
        Ok(())
    }
}

impl Default for HakoSharedMemory {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A key that is (a) unique per test process so parallel runs never collide
    /// with each other, and (b) outside the mmap backend's static key range
    /// (`0x0100`–`0x0105`), so this test never races a concurrently running
    /// backend test that derives its own path from the same on-disk files.
    ///
    /// These tests deliberately avoid mutating the process-global
    /// `HAKO_CONFIG_PATH` env var: the tested mmap backend's `core_filepath`
    /// reads that same variable, so clobbering it under parallel execution
    /// produces flaky `MmapOpenFailed` failures.
    fn unique_id() -> i32 {
        0x4000 + (std::process::id() % 0x0FFF) as i32
    }

    /// Round-trip: create a backing file, read back the meta header, and
    /// confirm the data pointer points past the 32-byte meta header.
    #[test]
    fn create_then_load_roundtrip() {
        let _serial = crate::test_support::config_serial_lock();
        let id = unique_id();
        let size = 2048usize;

        let mut shmem = HakoSharedMemory::new();
        shmem.create_memory(id, size).expect("create_memory");

        // Attach to the backing file created above (as a separate process
        // would) and validate via the single `load_memory` mapping.
        let data = shmem.load_memory(id, size).expect("load_memory");

        // The meta header sits at the file base (offset 0). Read it from the
        // load mapping so the header base and payload pointer agree on the same
        // virtual address.
        let base = shmem.mmap.as_ref().expect("mmap attached").as_ptr();
        let metap = base as *const SharedMemoryMetaDataType;
        unsafe {
            assert_eq!((*metap).magic, HAKO_SHM_MAGIC);
            assert_eq!((*metap).version, HAKO_SHM_LAYOUT_VERSION);
            assert_eq!((*metap).data_size, size as u64);
            assert_eq!(data as usize, base as usize + SHARED_MEMORY_PAYLOAD_OFFSET);
        }

        shmem.destroy_memory(id).expect("destroy_memory");
    }

    #[test]
    fn data_size_mismatch_is_rejected() {
        let _serial = crate::test_support::config_serial_lock();
        let id = unique_id() + 1;
        let mut shmem = HakoSharedMemory::new();
        shmem.create_memory(id, 1024).expect("create_memory");
        let err = shmem.load_memory(id, 4096).unwrap_err();
        assert!(
            err.to_string().contains("data_size mismatch"),
            "got: {err}"
        );

        shmem.destroy_memory(id).expect("destroy_memory");
    }

    #[test]
    fn payload_offset_matches_cpp() {
        assert_eq!(SHARED_MEMORY_META_HEADER_SIZE, 32);
        assert_eq!(SHARED_MEMORY_PAYLOAD_OFFSET, 24);
        assert_eq!(HAKO_SHM_MAGIC, 0x48414B4F);
        assert_eq!(HAKO_SHM_LAYOUT_VERSION, 2);
    }
}
