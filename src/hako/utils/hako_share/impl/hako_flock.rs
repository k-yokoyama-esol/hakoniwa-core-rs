//! Cross-platform advisory file-lock abstraction.
//!
//! Faithful port of `posix/hako_flock.rs`, a thin wrapper over the advisory
//! file lock that the master lock and PDU-init lock are built on. The lock
//! substrate is the standard library's file locking (`File::lock`,
//! `File::try_lock`, `File::unlock`, stable since Rust 1.89), which maps to
//! `flock(2)` on Unix and `LockFileEx`/`UnlockFile` on Windows. The previous
//! `nix`/`libc` substrate called `flock(2)` unconditionally and was the last
//! Windows blocker in the master-lock path; the syscall sequence on Linux is
//! unchanged.
//!
//! This module is a private implementation detail of the C++ port tree. It
//! reuses `HakoFlockWaitError` produced by
//! `crate::hako::utils::hako_share::r#impl::hako_flock_wait`, which is the
//! error the C++ acquire loop surfaces when a bounded wait elapses.
//!
//! The low-level file operations (`open`, positional read/write, truncate,
//! size) are performed with `std::fs::File` so the module compiles on every
//! platform the standard library supports.

use crate::config::HAKO_CONFIG_MAX_SEM;
use crate::hako::utils::hako_share::r#impl::hako_flock_wait::{
    hako_flock_wait_checkpoint, hako_flock_wait_is_enabled, hako_flock_wait_now_ms, HakoFlockWaitError,
    HakoFlockWaitErrorType,
};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::os::raw::c_int;

/// Builds the system-level error surfaced when a lock call fails for a
/// reason other than contention. Mirrors the C++
/// `HakoFlockWaitError::SystemError` path.
fn system_lock_error() -> HakoFlockWaitError {
    HakoFlockWaitError::new(
        HakoFlockWaitErrorType::SystemError,
        "file-lock acquisition failed",
    )
}

/// Writes `buf` at `offset` without moving the file position (`pwrite`).
#[cfg(unix)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.write_at(buf, offset)
}

/// Reads `buf` at `offset` without moving the file position (`pread`).
#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::unix::fs::FileExt;
    file.read_at(buf, offset)
}

/// Windows equivalent of `pwrite` (`seek_write`).
#[cfg(windows)]
fn write_at(file: &File, buf: &[u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_write(buf, offset)
}

/// Windows equivalent of `pread` (`seek_read`).
#[cfg(windows)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    use std::os::windows::fs::FileExt;
    file.seek_read(buf, offset)
}

/// Opens an existing lock file read-write without creating it.
fn open_read_write(path: &str) -> std::io::Result<File> {
    OpenOptions::new().read(true).write(true).open(path)
}

/// A single advisory file lock over a path on disk.
///
/// Mirrors the C++ `HakoFlockObjectType`, which only exposes the `lock_count`
/// and `created` fields to callers. The internal file handle and path are
/// kept private here instead of being handed out via a `void *obj` handle.
#[derive(Debug)]
pub struct HakoFlockObject {
    lock_count: c_int,
    created: bool,
    file: Option<File>,
}

impl HakoFlockObject {
    fn new(file: File, created: bool) -> Self {
        HakoFlockObject {
            lock_count: 0,
            created,
            file: Some(file),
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

        let Some(file) = self.file.as_ref() else {
            return Err(system_lock_error());
        };
        if !hako_flock_wait_is_enabled() {
            // `File::lock` is the blocking `flock(2)` LOCK_EX path and
            // retries interrupted syscalls internally.
            if file.lock().is_err() {
                return Err(system_lock_error());
            }
        } else {
            let started_at_ms = hako_flock_wait_now_ms();
            loop {
                hako_flock_wait_checkpoint(started_at_ms)?;
                match file.try_lock() {
                    Ok(()) => break,
                    // Contention (EWOULDBLOCK/EAGAIN) or an interrupted
                    // syscall keeps the bounded-wait loop spinning, matching
                    // the previous `flock(2)` LOCK_NB handling.
                    Err(TryLockError::WouldBlock) => {
                        std::thread::sleep(std::time::Duration::from_millis(20))
                    }
                    Err(TryLockError::Error(ref err))
                        if err.kind() == ErrorKind::Interrupted =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(20))
                    }
                    Err(_) => return Err(system_lock_error()),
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

        let Some(file) = self.file.as_ref() else {
            panic!("file-lock acquisition failed");
        };
        match file.try_lock() {
            Ok(()) => {
                self.lock_count = 1;
                Ok(())
            }
            Err(TryLockError::WouldBlock) => Err("busy"),
            Err(TryLockError::Error(ref err)) if err.kind() == ErrorKind::Interrupted => Err("busy"),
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
        let Some(file) = self.file.as_ref() else {
            return -1;
        };
        match file.try_lock() {
            Ok(()) => {
                self.lock_count = 1;
                0
            }
            Err(TryLockError::WouldBlock) => 1,
            Err(TryLockError::Error(ref err)) if err.kind() == ErrorKind::Interrupted => 1,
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
            if let Some(file) = self.file.as_ref() {
                let _ = file.unlock();
            }
        }
    }

    /// Writes a single `i32` at `index`, offset by `index * sizeof(i32)`.
    ///
    /// Mirrors the C++ `hako_flock_write`.
    pub fn write_int(&self, index: usize, value: i32) {
        let offset = index * std::mem::size_of::<i32>();
        let value_bytes = value.to_ne_bytes();
        if !self.write_bytes(offset, &value_bytes) {
            eprintln!("ERROR: hako_flock_write() error=incomplete write");
        }
    }

    /// Reads a single `i32` at `index`, offset by `index * sizeof(i32)`.
    ///
    /// Mirrors the C++ `hako_flock_read`.
    pub fn read_int(&self, index: usize) -> Option<i32> {
        let offset = index * std::mem::size_of::<i32>();
        let mut buf = [0u8; std::mem::size_of::<i32>()];
        if self.read_bytes(offset, &mut buf) {
            Some(i32::from_ne_bytes(buf))
        } else {
            None
        }
    }

    /// Writes `data` at `offset`. Returns `true` on a full write.
    ///
    /// Mirrors the C++ `hako_flock_write_bytes`.
    pub fn write_bytes(&self, offset: usize, data: &[u8]) -> bool {
        let Some(file) = self.file.as_ref() else {
            return false;
        };
        let mut written = 0usize;
        while written < data.len() {
            match write_at(file, &data[written..], (offset + written) as u64) {
                Ok(0) => return false,
                Ok(n) => written += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return false,
            }
        }
        true
    }

    /// Reads exactly `data.len()` bytes at `offset`. Returns `true` on a full
    /// read.
    ///
    /// Mirrors the C++ `hako_flock_read_bytes`.
    pub fn read_bytes(&self, offset: usize, data: &mut [u8]) -> bool {
        let Some(file) = self.file.as_ref() else {
            return false;
        };
        let mut read = 0usize;
        while read < data.len() {
            match read_at(file, &mut data[read..], (offset + read) as u64) {
                Ok(0) => return false,
                Ok(n) => read += n,
                Err(err) if err.kind() == ErrorKind::Interrupted => continue,
                Err(_) => return false,
            }
        }
        true
    }

    /// Returns the size of the backing file in bytes, or `0` on error.
    ///
    /// Mirrors the C++ `hako_flock_size`.
    pub fn size(&self) -> usize {
        match self.file.as_ref().map(|file| file.metadata()) {
            Some(Ok(meta)) => meta.len() as usize,
            _ => 0,
        }
    }

    /// Closes the backing file without releasing the lock nesting.
    ///
    /// The OS releases any advisory lock still held once the handle is
    /// dropped, so closing is infallible through the standard library.
    ///
    /// Mirrors the C++ `hako_flock_close`.
    pub fn close(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.file = None;
        Ok(())
    }

    /// Drops the lock and closes the backing file.
    ///
    /// Mirrors the C++ `hako_flock_destroy`, which delegates to
    /// `hako_flock_close`.
    pub fn destroy(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.close()
    }
}

impl Drop for HakoFlockObject {
    fn drop(&mut self) {
        // A leaked lock is not catastrophic; the OS releases it on handle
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
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o644);
    }
    match options.open(path) {
        Ok(file) => {
            // Resize the file to the requested size (ftruncate).
            if let Err(err) = file.set_len(create_size as u64) {
                eprintln!("ERROR: can not set size of flock file:{}: {}", path, err);
                return None;
            }
            Some(HakoFlockObject::new(file, true))
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            // File already exists, open it read-write.
            match open_read_write(path) {
                Ok(file) => Some(HakoFlockObject::new(file, false)),
                Err(err) => {
                    eprintln!("ERROR: can not open flock file:{}: {:?}", path, err);
                    None
                }
            }
        }
        Err(err) => {
            eprintln!("ERROR: can not create flock file:{}: {:?}", path, err);
            None
        }
    }
}

/// Opens an existing lock without creating the backing file.
///
/// Returns `None` if the file does not exist or cannot be opened.
///
/// Mirrors the C++ `hako_flock_open`.
pub fn open(path: &str) -> Option<HakoFlockObject> {
    match open_read_write(path) {
        Ok(file) => Some(HakoFlockObject::new(file, false)),
        Err(err) => {
            eprintln!("ERROR: can not open flock file:{}: {:?}", path, err);
            None
        }
    }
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
        assert_eq!(flock_obj.size(), 4 * HAKO_CONFIG_MAX_SEM);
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
        assert_eq!(flock_obj.size(), 4 * HAKO_CONFIG_MAX_SEM);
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
