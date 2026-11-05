//! Master lock for coordinating simulation access

use crate::share::hako_sem_flock::{HakoFlockObject, hako_flock_create, hako_flock_acquire, hako_flock_release};
use std::sync::{Arc, Mutex};

/// Master lock for shared memory coordination
pub struct HakoMasterLock {
    lock: Mutex<Option<HakoFlockObject>>,
    path: String,
}

impl HakoMasterLock {
    pub fn new(path: String) -> Self {
        Self {
            lock: Mutex::new(None),
            path,
        }
    }

    pub fn acquire(&self) -> Result<(), std::io::Error> {
        let mut lock_guard = self.lock.lock().unwrap();
        if lock_guard.is_none() {
            let mut flock = hako_flock_create(self.path.clone());
            hako_flock_acquire(&mut flock)?;
            *lock_guard = Some(flock);
        }
        Ok(())
    }

    pub fn release(&self) {
        let mut lock_guard = self.lock.lock().unwrap();
        if let Some(mut flock) = lock_guard.take() {
            hako_flock_release(&mut flock);
        }
    }

    pub fn is_locked(&self) -> bool {
        let lock_guard = self.lock.lock().unwrap();
        lock_guard.is_some()
    }
}

impl Drop for HakoMasterLock {
    fn drop(&mut self) {
        self.release();
    }
}
