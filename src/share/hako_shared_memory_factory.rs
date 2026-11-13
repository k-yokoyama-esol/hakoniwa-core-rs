//! Factory for creating shared memory instances

use crate::share::hako_shared_memory::HakoSharedMemory;

/// Shared memory factory
pub struct HakoSharedMemoryFactory;

impl HakoSharedMemoryFactory {
    /// Create a shared-memory handle.
    ///
    /// `shm_type` selects the backend ("mmap" for file-backed memory-mapped
    /// files, "shm" for System V shared memory). Only the `mmap` backend is
    /// implemented today; `mmap` is the default, and any other value is
    /// accepted but still routes through the mmap backend. Extending this to
    /// the other backends is the next step (see TODO).
    pub fn create_shared_memory(shm_type: &str) -> HakoSharedMemory {
        // TODO: Support different types (mmap, shm, file) by dispatching on
        //       `shm_type` to a per-backend `HakoSharedMemory` constructor.
        let _ = shm_type;
        HakoSharedMemory::new()
    }
}

/// Create shared memory instance
pub fn hako_shared_memory_create(shm_type: &str) -> HakoSharedMemory {
    HakoSharedMemoryFactory::create_shared_memory(shm_type)
}
