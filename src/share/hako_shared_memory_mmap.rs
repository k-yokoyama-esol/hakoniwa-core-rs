//! Memory-mapped file implementation using memmap2

use memmap2::{Mmap, MmapMut};
use std::fs::File;
use std::path::Path;

/// Memory-mapped file operations
pub struct HakoSharedMemoryMmap {
    path: String,
    file: Option<File>,
    mmap: Option<MmapMut>,
}

impl HakoSharedMemoryMmap {
    pub fn new(path: String) -> Self {
        Self {
            path,
            file: None,
            mmap: None,
        }
    }

    pub fn create(&mut self, size: usize) -> std::io::Result<()> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&self.path)?;

        file.set_len(size as u64)?;

        let mmap = unsafe { MmapMut::map_mut(&file)? };
        self.file = Some(file);
        self.mmap = Some(mmap);
        Ok(())
    }

    pub fn open(&mut self, size: usize) -> std::io::Result<()> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&self.path)?;

        let mmap = unsafe { MmapMut::map_mut(&file)? };
        self.file = Some(file);
        self.mmap = Some(mmap);
        Ok(())
    }

    pub fn get_ptr(&mut self) -> *mut u8 {
        if let Some(mmap) = &mut self.mmap {
            mmap.as_mut_ptr()
        } else {
            std::ptr::null_mut()
        }
    }

    pub fn size(&self) -> usize {
        if let Some(mmap) = &self.mmap {
            mmap.len()
        } else {
            0
        }
    }
}

impl Drop for HakoSharedMemoryMmap {
    fn drop(&mut self) {
        // MmapMut is automatically unmapped
    }
}
