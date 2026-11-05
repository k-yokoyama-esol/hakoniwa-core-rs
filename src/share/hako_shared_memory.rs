//! Shared memory interface for hakoniwa simulation

use memmap2::MmapMut;
use std::fs::OpenOptions;
use std::path::Path;
use std::sync::Arc;

/// Shared memory handle
pub struct HakoSharedMemory {
    mmap: Option<MmapMut>,
    path: String,
    size: usize,
}

impl HakoSharedMemory {
    pub fn new() -> Self {
        Self {
            mmap: None,
            path: String::new(),
            size: 0,
        }
    }

    pub fn create_memory(&mut self, id: i32, size: usize) -> Result<i32, std::io::Error> {
        let path = format!("/tmp/hakoniwa_shm_{}.dat", id);
        self.path = path.clone();
        self.size = size;

        // Create file with required size
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)?;

        file.set_len(size as u64)?;

        let mmap = unsafe { MmapMut::map_mut(&file)? };
        self.mmap = Some(mmap);
        Ok(id)
    }

    pub fn load_memory(&mut self, id: i32, size: usize) -> Result<*mut u8, std::io::Error> {
        let path = format!("/tmp/hakoniwa_shm_{}.dat", id);
        self.path = path.clone();
        self.size = size;

        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)?;

        let mmap = unsafe { MmapMut::map_mut(&file)? };
        self.mmap = Some(mmap);

        let ptr = self.mmap.as_mut().unwrap().as_mut_ptr();
        Ok(ptr)
    }

    pub fn lock_memory(&mut self, _id: i32) -> *mut u8 {
        if let Some(mmap) = &mut self.mmap {
            mmap.as_mut_ptr()
        } else {
            std::ptr::null_mut()
        }
    }

    pub fn unlock_memory(&self, _id: i32) {
        // MmapMut is automatically unmapped on drop
    }

    pub fn get_semid(&self, _id: i32) -> i32 {
        // File locking ID
        1
    }
}

impl Default for HakoSharedMemory {
    fn default() -> Self {
        Self::new()
    }
}
