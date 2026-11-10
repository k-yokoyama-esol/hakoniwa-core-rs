//! POSIX file-lock abstraction.
//!
//! Faithful port of `posix/hako_flock.rs`, a thin wrapper over the POSIX
//! `flock(2)` advisory lock. It deliberately avoids the System V `shmget`/
//! `shmat` primitives that the rest of the shared-memory layer also avoids.
//!
//! This module is a private implementation detail of the C++ port tree. It
//! reuses `HakoFlockWaitError` produced by
//! `crate::hako::utils::hako_share::h_impl::hako_flock_wait`, which is the
//! error the C++ acquire loop surfaces when a bounded wait elapses.
//!
//! The low-level fd operations (`open`, `pwrite`, `pread`, `ftruncate`,
//! `fstat`) are performed with the `libc` crate directly.

use crate::config::HAKO_CONFIG_MAX_SEM;
use crate::hako::utils::hako_share::h_impl::hako_flock_wait::{
    hako_flock_wait_checkpoint, hako_flock_wait_is_enabled, hako_flock_wait_now_ms, HakoFlockWaitError,
    HakoFlockWaitErrorType,
};
use nix::errno::Errno;
use nix::fcntl::open as nix_open;
use nix::fcntl::{flock, FlockArg, OFlag};
use nix::sys::stat::fstat;
use nix::sys::stat::Mode;
use std::os::raw::c_int;
use std::os::raw::c_void;

// Re-export libc helpers used by this module.
use libc::{close, ftruncate, pread, pwrite};

/// A single POSIX advisory file lock over a path on disk.
///
/// Mirrors the C++ `HakoFlockObjectType`, which only exposes the `lock_count`
/// and `created` fields to callers. The internal file descriptor and path are
/// kept private here instead of being handed out via a `void *obj` handle.
#[derive(Debug)]
pub struct HakoFlockObject {
    lock_count: c_int,
    created: bool,
    fd: c_int,
}

impl HakoFlockObject {
    fn new(fd: c_int, created: bool) -> Self {
        HakoFlockObject {
            lock_count: 0,
            created,
            fd,
        }
    }

    /// Returns the current nesting depth of this lock. `0` means unlocked.
    pub fn lock_count(&self) -> c_int {
        self.lock_count
    }

    /// Returns `true` when this handle created the backing file.
    pub fn created(&self) -> bool {
        self.created
    }

    /// Acquires the lock. Blocks until acquired unless a bounded wait scope is
    /// active on the current thread, in which case the timeout is honoured.
    ///
    /// Mirrors the C++ `hako_flock_acquire`, which reuses the flock_wait
    /// checkpoint loop for non-blocking acquisition.
    pub fn acquire(&mut self) -> Result<(), HakoFlockWaitError> {
        if self.lock_count > 0 {
            self.lock_count += 1;
            return Ok(());
        }

        let fd = self.fd;
        if !hako_flock_wait_is_enabled() {
            loop {
                match flock(fd, FlockArg::LockExclusive) {
                    Ok(()) => break,
                    Err(Errno::EINTR) => continue,
                    Err(_) => {
                        return Err(HakoFlockWaitError::new(
                            HakoFlockWaitErrorType::SystemError,
                            "file-lock acquisition failed",
                        ));
                    }
                }
            }
        } else {
            let started_at_ms = hako_flock_wait_now_ms();
            loop {
                hako_flock_wait_checkpoint(started_at_ms)?;
                match flock(fd, FlockArg::LockExclusiveNonblock) {
                    Ok(()) => break,
                    Err(Errno::EWOULDBLOCK) | Err(Errno::EINTR) => {
                        std::thread::sleep(std::time::Duration::from_millis(20))
                    }
                    Err(_) => {
                        return Err(HakoFlockWaitError::new(
                            HakoFlockWaitErrorType::SystemError,
                            "file-lock acquisition failed",
                        ));
                    }
                }
            }
        }

        self.lock_count = 1;
        Ok(())
    }

    /// Attempts a non-blocking acquire.
    ///
    /// Returns `Ok(())` when the lock was acquired and `Err("busy")` when it
    /// is already held. A system-level error surfaces as a panic, mirroring
    /// the C++ `-1` path, which throws `HakoFlockWaitError::SystemError`.
    ///
    /// Mirrors the C++ `hako_flock_try_acquire`.
    pub fn try_acquire(&mut self) -> Result<(), &'static str> {
        if self.lock_count > 0 {
            self.lock_count += 1;
            return Ok(());
        }

        match flock(self.fd, FlockArg::LockExclusiveNonblock) {
            Ok(()) => {
                self.lock_count = 1;
                Ok(())
            }
            Err(Errno::EWOULDBLOCK) | Err(Errno::EINTR) => Err("busy"),
            Err(_) => panic!("file-lock acquisition failed"),
        }
    }

    /// Tries to acquire the lock without blocking and returns the C++-style
    /// status: `0` when acquired, `1` when already held, `-1` on a system
    /// error.
    ///
    /// This is the machine-readable contract consumed by
    /// `hako::utils::sem::flock::inspect_master_lock`, which distinguishes a
    /// contended lock (`1` → `Contention`) from a system-level failure (`-1` →
    /// `System`). Mirrors the C++ `hako_flock_try_acquire`.
    pub fn try_acquire_status(&mut self) -> i32 {
        if self.lock_count > 0 {
            self.lock_count += 1;
            return 0;
        }
        match flock(self.fd, FlockArg::LockExclusiveNonblock) {
            Ok(()) => {
                self.lock_count = 1;
                0
            }
            Err(Errno::EWOULDBLOCK) | Err(Errno::EINTR) => 1,
            Err(_) => -1,
        }
    }

    /// Releases a previously acquired lock. When the nesting depth reaches
    /// zero the POSIX lock is actually released.
    ///
    /// Mirrors the C++ `hako_flock_release`.
    pub fn release(&mut self) {
        if self.lock_count > 0 {
            self.lock_count -= 1;
        }
        if self.lock_count <= 0 {
            let _ = flock(self.fd, FlockArg::Unlock);
        }
    }

    /// Writes a single `i32` at `index`, offset by `index * sizeof(i32)`.
    ///
    /// Mirrors the C++ `hako_flock_write`.
    pub fn write_int(&self, index: usize, value: i32) {
        let offset = (index * std::mem::size_of::<i32>()) as i64;
        let value_bytes = value.to_ne_bytes();
        let ret = unsafe { pwrite(self.fd, &value_bytes as *const _ as *const c_void, value_bytes.len() as usize, offset) };
        if let Err(err) = Errno::result(ret) {
            eprintln!("ERROR: hako_flock_write() error={:?}", err);
        }
    }

    /// Reads a single `i32` at `index`, offset by `index * sizeof(i32)`.
    ///
    /// Mirrors the C++ `hako_flock_read`.
    pub fn read_int(&self, index: usize) -> Option<i32> {
        let offset = (index * std::mem::size_of::<i32>()) as i64;
        let mut buf = [0u8; std::mem::size_of::<i32>()];
        let ret = unsafe { pread(self.fd, &mut buf as *mut _ as *mut c_void, buf.len() as usize, offset) };
        if Errno::result(ret).is_err() {
            return None;
        }
        Some(i32::from_ne_bytes(buf))
    }

    /// Writes `data` at `offset`. Returns `true` on a full write.
    ///
    /// Mirrors the C++ `hako_flock_write_bytes`.
    pub fn write_bytes(&self, offset: usize, data: &[u8]) -> bool {
        let bytes_written = unsafe { pwrite(self.fd, data as *const _ as *const c_void, data.len() as usize, offset as i64) };
        Errno::result(bytes_written).map(|w| w as usize == data.len()).unwrap_or(false)
    }

    /// Reads exactly `data.len()` bytes at `offset`. Returns `true` on a full
    /// read.
    ///
    /// Mirrors the C++ `hako_flock_read_bytes`.
    pub fn read_bytes(&self, offset: usize, data: &mut [u8]) -> bool {
        let bytes_read = unsafe { pread(self.fd, data as *mut _ as *mut c_void, data.len() as usize, offset as i64) };
        Errno::result(bytes_read).map(|r| r as usize == data.len()).unwrap_or(false)
    }

    /// Returns the size of the backing file in bytes, or `0` on error.
    ///
    /// Mirrors the C++ `hako_flock_size`.
    pub fn size(&self) -> usize {
        match fstat(self.fd) {
            Ok(meta) => {
                if meta.st_size < 0 {
                    0
                } else {
                    meta.st_size as usize
                }
            }
            Err(_) => 0,
        }
    }

    /// Closes the backing file descriptor without releasing the lock nesting.
    ///
    /// Mirrors the C++ `hako_flock_close`.
    pub fn close(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        if self.fd >= 0 {
            let ret = unsafe { close(self.fd) };
            Errno::result(ret)?;
        }
        self.fd = -1;
        Ok(())
    }

    /// Drops the lock and closes the backing file descriptor.
    ///
    /// Mirrors the C++ `hako_flock_destroy`, which delegates to
    /// `hako_flock_close`.
    pub fn destroy(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.close()
    }
}

impl Drop for HakoFlockObject {
    fn drop(&mut self) {
        // A leaked lock is not catastrophic; the OS releases it on descriptor
        // close. We ignore the error to keep Drop infallible.
        let _ = self.close();
    }
}

/// Creates a new lock, allocating the backing file if it does not exist.
///
/// Returns `None` if the file could not be created or opened for use.
///
/// Mirrors the C++ `hako_flock_create`, which sizes the backing file to
/// `sizeof(int) * HAKO_CONFIG_MAX_SEM` bytes (the semaphore index table).
pub fn create(path: &str) -> Option<HakoFlockObject> {
    create_with_size(path, std::mem::size_of::<i32>() * HAKO_CONFIG_MAX_SEM)
}

/// Creates a new lock, allocating the backing file with an explicit initial
/// size in bytes.
///
/// Returns `None` if the file could not be created or opened for use. Used by
/// the master lock, which needs a file large enough to hold the master-lock
/// metadata block that follows the semaphore index table.
pub fn create_with_size(path: &str, create_size: usize) -> Option<HakoFlockObject> {
    let oflag = OFlag::O_RDWR | OFlag::O_CREAT | OFlag::O_EXCL;
    let fd = match nix_open(path, oflag, Mode::from_bits_truncate(0o644)) {
        Ok(fd) => fd,
        Err(Errno::EEXIST) => {
            // File already exists, open it read-write.
            match nix_open(path, OFlag::O_RDWR, Mode::empty()) {
                Ok(fd) => return Some(HakoFlockObject::new(fd, false)),
                Err(err) => {
                    eprintln!("ERROR: can not open flock file:{}: {:?}", path, err);
                    return None;
                }
            }
        }
        Err(err) => {
            eprintln!("ERROR: can not create flock file:{}: {:?}", path, err);
            return None;
        }
    };

    // Resize the file to the requested size.
    if Errno::result(unsafe { ftruncate(fd, create_size as i64) }).is_err() {
        eprintln!("ERROR: can not set size of flock file:{}: {}", path, Errno::last());
        let _ = unsafe { close(fd) };
        return None;
    }

    Some(HakoFlockObject::new(fd, true))
}

/// Opens an existing lock without creating the backing file.
///
/// Returns `None` if the file does not exist or cannot be opened.
///
/// Mirrors the C++ `hako_flock_open`.
pub fn open(path: &str) -> Option<HakoFlockObject> {
    let fd = match nix_open(path, OFlag::O_RDWR, Mode::empty()) {
        Ok(fd) => fd,
        Err(err) => {
            eprintln!("ERROR: can not open flock file:{}: {:?}", path, err);
            return None;
        }
    };
    Some(HakoFlockObject::new(fd, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_path(tag: &str) -> String {
        // Create a persistent unique directory that survives beyond this call.
        // Use `std::env::temp_dir()` with a unique subdirectory name so the
        // directory is not deleted until the OS cleans `/tmp`. Binding it to a
        // tempdir guard would delete the directory when the function returns,
        // causing `ENOENT` in `create()`/`open()`.
        let unique = format!("hako_flock_test_{}_{}", std::process::id(), tag);
        let dir = std::env::temp_dir().join(&unique);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("hako_flock_{}.flock", tag));
        format!("{}", path.display())
    }

    #[test]
    fn create_allocates_file() {
        let flock_obj = create(&tmp_path("create")).expect("flock file should be created");
        assert!(flock_obj.created());
        assert_eq!(flock_obj.size(), 4 * HAKO_CONFIG_MAX_SEM as usize);
    }

    #[test]
    fn create_returns_existing_handle_on_existing_file() {
        // First create makes the file. A second create (EEXIST) falls back to
        // opening the existing file read-write with `created = false`, matching
        // the C++ `hako_flock_create` reference.
        let path = tmp_path("created_twice");
        let first = create(&path).expect("first create should succeed");
        assert!(first.created());
        let second = create(&path).expect("second create should open existing file");
        assert!(!second.created());
    }

    #[test]
    fn create_fails_without_write_access() {
        assert!(create("/this/path/does/not/exist/for/this/test").is_none());
    }

    #[test]
    fn open_existing_file() {
        let path = tmp_path("open");
        create(&path).expect("flock file should be created");
        let flock_obj = open(&path).expect("existing flock file should be opened");
        assert!(!flock_obj.created());
        assert_eq!(flock_obj.size(), 4 * HAKO_CONFIG_MAX_SEM as usize);
    }

    #[test]
    fn open_missing_file_fails() {
        assert!(open(&tmp_path("missing")).is_none());
    }

    #[test]
    fn nested_acquire_release_increments_counter() {
        let mut flock_obj = create(&tmp_path("nested")).expect("flock file should be created");
        flock_obj.acquire().unwrap();
        flock_obj.acquire().unwrap();
        assert_eq!(flock_obj.lock_count(), 2);
        flock_obj.release();
        assert_eq!(flock_obj.lock_count(), 1);
        flock_obj.release();
        assert_eq!(flock_obj.lock_count(), 0);
    }

    #[test]
    fn try_acquire_returns_busy_when_locked() {
        let mut flock_obj1 = create(&tmp_path("busy")).expect("flock file should be created");
        flock_obj1.acquire().unwrap();

        let mut flock_obj2 = open(&tmp_path("busy")).expect("existing flock file should be opened");
        assert!(flock_obj2.try_acquire().is_err());
    }

    #[test]
    fn try_acquire_succeeds_when_free() {
        let mut flock_obj = create(&tmp_path("free")).expect("flock file should be created");
        assert!(flock_obj.try_acquire().is_ok());
        flock_obj.release();
    }

    #[test]
    fn write_int_then_read_int() {
        let flock_obj = create(&tmp_path("int")).expect("flock file should be created");
        flock_obj.write_int(0, 0x1234_5678);
        assert_eq!(flock_obj.read_int(0), Some(0x1234_5678));
    }

    #[test]
    fn write_bytes_then_read_bytes() {
        let flock_obj = create(&tmp_path("bytes")).expect("flock file should be created");
        let data = b"hakoniwa";
        assert!(flock_obj.write_bytes(0, data));
        let mut out = [0u8; 8];
        assert!(flock_obj.read_bytes(0, &mut out));
        assert_eq!(&out[..], data);
    }

    #[test]
    fn write_and_read_multiple_int_indices() {
        let flock_obj = create(&tmp_path("int_multi")).expect("flock file should be created");
        flock_obj.write_int(1, 0x11);
        flock_obj.write_int(42, 0x2222);
        assert_eq!(flock_obj.read_int(1), Some(0x11));
        assert_eq!(flock_obj.read_int(42), Some(0x2222));
    }
}
