//! File locking using filelock crate for cross-platform support

use filelock::FileLock;
use std::fs::OpenOptions;

/// File lock handle
pub struct HakoFlockObject {
    lock: Option<FileLock>,
    path: String,
}

impl HakoFlockObject {
    pub fn new(path: String) -> Self {
        Self { lock: None, path }
    }

    pub fn acquire(&mut self) -> Result<(), std::io::Error> {
        let mut file_lock = FileLock::new(&self.path)?;
        file_lock.lock()?;
        self.lock = Some(file_lock);
        Ok(())
    }

    pub fn release(&mut self) {
        self.lock = None;
    }

    pub fn is_locked(&self) -> bool {
        self.lock.is_some()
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
