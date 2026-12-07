//! String / fixed-string conversion utilities.
//!
//! Rust port of the C++ `hakoniwa-core-cpp/src/hako/utils/hako_string.{hpp,cpp}`.
//!
//! These helpers convert to and from [`HakoFixedStringType`], the C-style
//! fixed-length string used throughout the shared-memory layout:
//! a 4-byte little-endian `len` followed by a `HAKO_FIXED_STRLEN_MAX + 1`
//! byte buffer that is always NUL-terminated. Preserving this exact binary
//! layout is what keeps our structs ABI-compatible with the C++ processes.

use crate::config::HAKO_FIXED_STRLEN_MAX;
use crate::types::hako_types::HakoFixedStringType;

/// Interpret a fixed string as an owned UTF-8 `String`.
///
/// Mirrors `hako::utils::hako_fixed2string`, which constructs a
/// `std::string` from the first `len` bytes of the buffer. Any non-UTF-8
/// bytes in that span are replaced with the replacement character rather than
/// causing an error, matching the permissive read-mostly nature of the field.
#[inline]
pub fn hako_fixed2string(s: &HakoFixedStringType) -> String {
    String::from_utf8_lossy(s.as_bytes()).into_owned()
}

/// Copy a Rust string into a [`HakoFixedStringType`].
///
/// Mirrors `hako::utils::hako_string2fixed`:
///
/// ```ignore
/// HAKO_ASSERT(src.length() <= HAKO_FIXED_STRLEN_MAX);
/// memcpy(&dst.data[0], src.c_str(), src.length());
/// dst.len = src.length();
/// dst.data[src.length()] = 0x0;
/// ```
///
/// The destination is first zeroed so any trailing bytes beyond `len` never
/// leak from a previous value. Input longer than `HAKO_FIXED_STRLEN_MAX`
/// (256) is an error, exactly as the C++ assertion enforces.
pub fn hako_string2fixed(src: &str, dst: &mut HakoFixedStringType) -> Result<(), String> {
    let n = src.len();
    if n > HAKO_FIXED_STRLEN_MAX {
        return Err(format!(
            "hako_string2fixed: input length {n} exceeds HAKO_FIXED_STRLEN_MAX {HAKO_FIXED_STRLEN_MAX}"
        ));
    }
    // Zero the whole buffer first, then overwrite the prefix and set the terminator.
    for b in dst.data.iter_mut() {
        *b = 0;
    }
    for (dst_b, src_b) in dst.data[..n].iter_mut().zip(src.as_bytes()) {
        *dst_b = *src_b as std::ffi::c_char;
    }
    dst.data[n] = 0; // NUL terminator at the first unused slot.
    dst.len = n as u32;
    Ok(())
}

/// Convenience constructor for a [`HakoFixedStringType`] from a string slice.
///
/// Errors the same way as [`hako_string2fixed`]; the clamping done by
/// [`HakoFixedStringType::from_str`] is a softer convenience that should not
/// be relied upon for ABI-critical paths.
#[inline]
pub fn fixed_from_str(src: &str) -> Result<HakoFixedStringType, String> {
    let mut dst = HakoFixedStringType::default();
    hako_string2fixed(src, &mut dst)?;
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_fixed_to_string() {
        let dst = fixed_from_str("hello world").unwrap();
        assert_eq!(dst.len, 11);
        assert_eq!(hako_fixed2string(&dst), "hello world");
    }

    #[test]
    fn round_trip_empty() {
        let dst = fixed_from_str("").unwrap();
        assert_eq!(dst.len, 0);
        assert_eq!(hako_fixed2string(&dst), "");
        assert_eq!(dst.data[0], 0);
    }

    #[test]
    fn string2fixed_terminates_and_sets_len() {
        let mut dst = HakoFixedStringType::default();
        // Leave garbage in the buffer to prove it gets overwritten.
        for b in dst.data.iter_mut() {
            *b = -1;
        }
        hako_string2fixed("abc", &mut dst).unwrap();
        assert_eq!(dst.len, 3);
        assert_eq!(dst.as_bytes(), b"abc");
        // The byte right after the payload must be the NUL terminator.
        assert_eq!(dst.data[3], 0);
        // Trailing bytes beyond the payload must be zeroed, not leaked.
        assert_eq!(dst.data[4], 0);
        assert_eq!(dst.data[256], 0);
    }

    #[test]
    fn string2fixed_limits_boundary() {
        let mut dst = HakoFixedStringType::default();
        // Exactly at the max length must succeed and still null-terminate
        // inside the buffer (HAKO_FIXED_STRLEN_MAX is the 257th slot index).
        let long = "x".repeat(HAKO_FIXED_STRLEN_MAX);
        hako_string2fixed(&long, &mut dst).unwrap();
        assert_eq!(dst.len, HAKO_FIXED_STRLEN_MAX as u32);
        assert_eq!(dst.data[HAKO_FIXED_STRLEN_MAX], 0);
    }

    #[test]
    fn string2fixed_rejects_overlong() {
        let mut dst = HakoFixedStringType::default();
        let too_long = "x".repeat(HAKO_FIXED_STRLEN_MAX + 1);
        assert!(hako_string2fixed(&too_long, &mut dst).is_err());
    }

    #[test]
    fn string2fixed_preserves_utf8_bytes() {
        let mut dst = HakoFixedStringType::default();
        hako_string2fixed("naïve → café", &mut dst).unwrap();
        assert_eq!(hako_fixed2string(&dst), "naïve → café");
    }

    #[test]
    fn from_str_clamps_without_panic() {
        // The lenient constructor never errors; it just clamps to the max.
        let clamped = HakoFixedStringType::from_str("y".repeat(999).as_str());
        assert_eq!(clamped.len, HAKO_FIXED_STRLEN_MAX as u32);
    }
}
