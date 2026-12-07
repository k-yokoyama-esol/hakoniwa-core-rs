//! Thread-local last-error bridge for the flat C ABI.
//!
//! Rust cannot throw a C++ exception, and must never unwind across the
//! extern "C" boundary -- see docs/runtime-error-contract.md -- so every FFI
//! entry point that can fail reports why here instead. The failure is split
//! into a machine-readable code and a human-readable message, stored
//! per-thread so concurrent callers on different threads never clobber each
//! other's diagnostics.
//!
//! This is the single error channel shared by every language binding. C++
//! turns a non-zero outcome plus message into the project's exception types;
//! Python ctypes/cffi and Node.js napi-rs/node-ffi read the same two
//! accessors and raise their own exception types.
//!
//! A successful call clears the slot so a later success never leaves a stale
//! error observable.

use std::cell::RefCell;
use std::ffi::c_char;

/// Sentinel outcome meaning "no error" (also the success code for the
/// outcome-returning entry points).
pub const HAKO_OK: i32 = 0;

/// Per-thread last-failure record: machine code + human message.
struct LastError {
    code: i32,
    message: String,
}

thread_local! {
    /// Last FFI failure on this thread (`code == HAKO_OK` when none).
    static LAST_ERROR: RefCell<LastError> = const {
        RefCell::new(LastError {
            code: HAKO_OK,
            message: String::new(),
        })
    };
}

/// Record a failure for the calling thread.
///
/// Called from FFI bodies right before returning a non-zero outcome so the
/// generated C++/Python/Node wrappers can fetch the detail. `message` is
/// clamped to a bounded length to keep the thread-local slot small.
pub fn set_last_error(code: i32, message: &str) {
    const MAX: usize = 512;
    let clipped: &str = if message.len() > MAX {
        // Clamp to a UTF-8 char boundary to stay valid.
        let mut end = MAX;
        while end > 0 && !message.is_char_boundary(end) {
            end -= 1;
        }
        &message[..end]
    } else {
        message
    };
    LAST_ERROR.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.code = code;
        slot.message.clear();
        slot.message.push_str(clipped);
    });
}

/// Clear the calling thread's last-error slot (success path).
pub fn clear_last_error() {
    LAST_ERROR.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.code = HAKO_OK;
        slot.message.clear();
    });
}

/// Outcome code of the last FFI failure on this thread (0 = none).
#[no_mangle]
pub extern "C" fn hako_last_error_code() -> i32 {
    LAST_ERROR.with(|slot| slot.borrow().code)
}

/// Copy the last failure message into `buf` as a NUL-terminated UTF-8 string.
///
/// Writes at most `len - 1` bytes and always NUL-terminates (when `len > 0`).
/// Returns the number of message bytes written (excluding the terminator).
/// Passing `buf == NULL` returns the total message length so a caller can size
/// its buffer; an empty message yields `0`.
///
/// # Safety
/// `buf` must be NULL or point to at least `len` writable bytes.
#[no_mangle]
pub unsafe extern "C" fn hako_last_error_message(buf: *mut c_char, len: usize) -> usize {
    let message = LAST_ERROR.with(|slot| slot.borrow().message.clone());
    let bytes = message.as_bytes();
    if buf.is_null() || len == 0 {
        return bytes.len();
    }
    let copy = bytes.len().min(len - 1);
    // SAFETY: the caller guarantees `buf` has room for `len` bytes and we
    // write exactly `copy` (< len) bytes plus a terminator at index `copy`.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr() as *const c_char, buf, copy);
        *buf.add(copy) = 0;
    }
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    #[test]
    fn set_and_read_back() {
        set_last_error(7, "boom");
        assert_eq!(hako_last_error_code(), 7);
        let mut buf = [0i8; 32];
        let n = unsafe { hako_last_error_message(buf.as_mut_ptr(), buf.len()) };
        assert_eq!(n, 4);
        assert_eq!(unsafe { CStr::from_ptr(buf.as_ptr()) }.to_str().unwrap(), "boom");
        clear_last_error();
        assert_eq!(hako_last_error_code(), HAKO_OK);
    }

    #[test]
    fn null_buffer_returns_length() {
        set_last_error(1, "abcdef");
        assert_eq!(unsafe { hako_last_error_message(std::ptr::null_mut(), 0) }, 6);
        // Truncation to a smaller buffer still NUL-terminates.
        let mut small = [0i8; 4];
        let n = unsafe { hako_last_error_message(small.as_mut_ptr(), small.len()) };
        assert_eq!(n, 3);
        assert_eq!(unsafe { CStr::from_ptr(small.as_ptr()) }.to_str().unwrap(), "abc");
        clear_last_error();
    }
}
