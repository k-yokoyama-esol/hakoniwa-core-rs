//! Factory for creating shared memory instances

use crate::share::hako_shared_memory::HakoSharedMemory;

/// Shared memory factory
pub struct HakoSharedMemoryFactory;

impl HakoSharedMemoryFactory {
    /// Create a shared-memory handle.
    ///
    /// `shm_type` selects the backend and is accepted for C++ API parity
    /// ("mmap" is the default). The mmap backend is the only implementation:
    /// the System V / file backends of the old C++ core were retired together
    /// with the legacy shared-memory layer, so any `shm_type` value routes
    /// through the mmap backend.
    pub fn create_shared_memory(shm_type: &str) -> HakoSharedMemory {
        let _ = shm_type;
        HakoSharedMemory::new()
    }
}

/// Create shared memory instance
pub fn hako_shared_memory_create(shm_type: &str) -> HakoSharedMemory {
    HakoSharedMemoryFactory::create_shared_memory(shm_type)
}
