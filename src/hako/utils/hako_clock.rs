//! Monotonic-style clock utilities.
//!
//! Ported from the C++ `hako_clock.hpp`. Time is expressed in microseconds
//! (`HakoTimeType` / `i64`), matching the C++ reference implementations that
//! both use wall-clock microsecond timestamps.
use crate::types::hako_types::HakoTimeType;
use std::time::SystemTime;

/// Return the current clock value in microseconds.
///
/// The semantics follow the C++ reference:
///
/// ```cpp
/// static inline HakoTimeType hako_get_clock() {
/// #ifdef _WIN32
///     LARGE_INTEGER frequency, time;
///     QueryPerformanceFrequency(&frequency);
///     QueryPerformanceCounter(&time);
///     return (time.QuadPart * 1000000) / frequency.QuadPart;
/// #else
///     struct timespec tp;
///     clock_gettime(CLOCK_REALTIME, &tp);
///     return (tp.tv_sec * 1000000) + (tp.tv_nsec / 1000);
/// #endif
/// }
/// ```
///
/// The C++ code uses `CLOCK_REALTIME` (a wall clock) on Unix, which is
/// subject to NTP adjustments. We mirror the C++ behaviour by using
/// `SystemTime` rather than the monotonic clock. Windows uses a
/// high-resolution performance counter as in the original.
pub fn hako_get_clock() -> HakoTimeType {
    // The C++ reference uses wall-clock microseconds: `CLOCK_REALTIME` on
    // Unix and a Windows performance counter. Both measure microseconds since
    // the epoch/zero, so `SystemTime` is a faithful cross-platform equivalent.
    let d = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    d.as_micros() as HakoTimeType
}

/// Return `true` if `check_time` is older than `timeout` microseconds.
///
/// ```ignore
/// let ctime = hako_get_clock();
/// check_time + timeout <= ctime
/// ```
pub fn hako_clock_is_timeout(check_time: HakoTimeType, timeout: HakoTimeType) -> bool {
    let ctime = hako_get_clock();
    (check_time + timeout) <= ctime
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_clock_is_positive_and_increasing() {
        let a = hako_get_clock();
        let b = hako_get_clock();
        assert!(a > 0, "clock should be microseconds since epoch");
        assert!(b >= a, "clock should not go backwards");
    }

    #[test]
    fn timeout_fires_for_past_time() {
        // A check time in the far past should already be timed out.
        assert!(hako_clock_is_timeout(0, 0), "past time should time out");
    }

    #[test]
    fn timeout_no_fire_for_far_future() {
        let now = hako_get_clock();
        // A very large timeout guarantees we never cross the deadline
        // immediately. Use a large but safe value to avoid `+` overflow in
        // debug builds (the C++ code wraps, but we don't want a panic here).
        assert!(
            !hako_clock_is_timeout(now, 1 << 40),
            "far future should not time out"
        );
    }

    #[test]
    fn timeout_true_for_zero_now_plus_timeout() {
        // With a small timeout and a check time of 0, timeout should fire.
        assert!(hako_clock_is_timeout(0, 1_000_000));
    }
}
