//! Factory for creating shared memory instances

use crate::share::hako_shared_memory::HakoSharedMemory;

/// Shared memory factory
pub struct HakoSharedMemoryFactory;

impl HakoSharedMemoryFactory {
    pub fn create_shared_memory(shm_type: &str) -> HakoSharedMemory {
        let mut shm = HakoSharedMemory::new();
        // TODO: Support different types (shm, file, etc.)
        shm
    }
}

/// Create shared memory instance
pub fn hako_shared_memory_create(shm_type: &str) -> HakoSharedMemory {
    HakoSharedMemoryFactory::create_shared_memory(shm_type)
}
