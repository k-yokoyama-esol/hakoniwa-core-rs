//! Core types for hakoniwa simulation

use serde::{Deserialize, Serialize};

/// Microseconds since epoch
pub type HakoTimeType = i64;

pub type HakoAssetIdType = i32;
pub type HakoPduChannelIdType = i32;

/// Fixed-length string for shared memory compatibility
///
/// The data buffer is `HAKO_FIXED_STRLEN_MAX + 1` bytes to match the C++
/// `char data[HAKO_FIXED_STRLEN_MAX + 1]` member. `sizeof` must be 264.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HakoFixedStringType {
    pub len: u32,
    pub data: [u8; 257],
}

impl Default for HakoFixedStringType {
    fn default() -> Self {
        Self {
            len: 0,
            data: [0; 257],
        }
    }
}

impl HakoFixedStringType {
    /// Construct a fixed-string by copying up to `HAKO_FIXED_STRLEN_MAX` bytes.
    ///
    /// Named `from_str` intentionally to mirror the C++ factory. It does not
    /// implement `std::str::FromStr`; the name is a convenience constructor.
    #[allow(clippy::should_implement_trait)]
    pub fn from_str(s: &str) -> Self {
        let mut data = [0u8; 257];
        let bytes = s.as_bytes();
        let len = bytes.len().min(HAKO_FIXED_STRLEN_MAX);
        data[..len].copy_from_slice(&bytes[..len]);
        Self {
            len: len as u32,
            data,
        }
    }

    pub fn as_str(&self) -> &str {
        let len = self.len as usize;
        if len == 0 {
            return "";
        }
        std::str::from_utf8(&self.data[..len]).unwrap_or("")
    }
}

/// Asset lifecycle callbacks
///
/// C++ layout: three non-nullable `void (*)()` function pointers, 8 bytes
/// each (24 bytes total). Using `Option<fn()>` here adds per-pointer null
/// padding and inflates the struct, breaking binary compatibility. Store
/// raw `fn()` pointers instead; a null pointer is a valid "no callback".
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AssetCallbackType {
    pub start: fn(),
    pub stop: fn(),
    pub reset: fn(),
}

impl Default for AssetCallbackType {
    fn default() -> Self {
        // Null function pointers represent "no callback". Zero-initializing a
        // `fn()` pointer is undefined behavior, and transmuting a null
        // `*const ()` to `fn()` is also UB (a null pointer is not a valid code
        // target — the optimizer exploits this, which is why the release build
        // can SIGILL). We therefore reinterpret the primitive integer `0`
        // instead: integers carry no provenance, so this transmute is sound and
        // yields a null `fn()` (ABI-compatible with C++ `void (*)()`).
        #[allow(clippy::transmute_null_to_fn)]
        #[allow(invalid_value)]
        let null: fn() = unsafe { core::mem::transmute::<usize, fn()>(0usize) };
        Self {
            start: null,
            stop: null,
            reset: null,
        }
    }
}

/// Simulation state enumeration
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HakoSimulationStateType {
    Stopped = 0,
    Runnable = 1,
    Running = 2,
    Stopping = 3,
    Resetting = 4,
    Error = 5,
    Terminated = 6,
    Any = 7,
    Count = 8,
}

impl HakoSimulationStateType {
    /// All variants of the enum.
    pub const VARIANTS: [HakoSimulationStateType; 8] = [
        HakoSimulationStateType::Stopped,
        HakoSimulationStateType::Runnable,
        HakoSimulationStateType::Running,
        HakoSimulationStateType::Stopping,
        HakoSimulationStateType::Resetting,
        HakoSimulationStateType::Error,
        HakoSimulationStateType::Terminated,
        HakoSimulationStateType::Any,
    ];
}

/// Simulation asset event enumeration
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HakoSimulationAssetEventType {
    None = 0,
    Start = 1,
    Stop = 2,
    Reset = 3,
    Error = 4,
    Count = 5,
}

// Module-private copy: the canonical cross-module definition lives in
// [`crate::config`]. Keeping this duplicate private avoids a conflicting
// constant name in the cbindgen-generated header.
const HAKO_FIXED_STRLEN_MAX: usize = 256;
