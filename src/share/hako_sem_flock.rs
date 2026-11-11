//! File locking using filelock crate for cross-platform support

use filelock::{FileLock, OwnedFileLockGuard};

/// File lock handle
///
/// Rust port of `hako::utils::flock::HakoFlockObject`. A lock is expressed as a
/// file on disk; holding the lock keeps an [`OwnedFileLockGuard`] alive, which
/// releases the lock on drop. The guard is borrowed across threads by the C++
/// `FileLock` API surface (`hako_flock_acquire`/`release`), so it is stored
/// owned here.
pub struct HakoFlockObject {
    guard: Option<OwnedFileLockGuard>,
    path: String,
}

impl HakoFlockObject {
    pub fn new(path: String) -> Self {
        Self { guard: None, path }
    }

    pub fn acquire(&mut self) -> Result<(), std::io::Error> {
        let file_lock = FileLock::new(&self.path)?;
        // `lock_owned` transfers ownership of the `FileLock` into a guard that
        // lives as long as we keep it stored in `self.guard`; dropping the guard
        // releases the file lock.
        self.guard = Some(file_lock.lock_owned()?);
        Ok(())
    }

    pub fn release(&mut self) {
        self.guard = None;
    }

    pub fn is_locked(&self) -> bool {
        self.guard.is_some()
    }
}

impl Drop for HakoFlockObject {
    fn drop(&mut self) {
        self.release();
    }
}

/// Create file lock
pub fn hako_flock_create(path: String) -> HakoFlockObject {
    HakoFlockObject::new(path)
}

/// Acquire file lock
pub fn hako_flock_acquire(lock: &mut HakoFlockObject) -> Result<(), std::io::Error> {
    lock.acquire()
}

/// Release file lock
pub fn hako_flock_release(lock: &mut HakoFlockObject) {
    lock.release()
}

/// Destroy file lock
pub fn hako_flock_destroy(_lock: HakoFlockObject) {
    // Drop handled automatically
}
