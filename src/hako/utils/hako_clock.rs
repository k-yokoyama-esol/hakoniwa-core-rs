//! Monotonic-style clock utilities.
//!
//! Ported from the C++ `hako_clock.hpp`. Time is expressed in microseconds
//! (`HakoTimeType` / `i64`), matching the C++ reference implementations that
//! both use wall-clock microsecond timestamps.
use crate::types::hako_types::HakoTimeType;
use std::time::SystemTime;

/// Return the current clock value in microseconds.
///
/// The C++ reference uses `CLOCK_REALTIME` (a wall clock) on Unix and a
/// high-resolution performance counter on Windows, so `SystemTime` is a
/// faithful cross-platform equivalent. Note that `CLOCK_REALTIME` is subject
/// to NTP adjustments — the original is too, and matching it matters for ABI
/// parity with the C++ pro layer.
pub fn hako_get_clock() -> HakoTimeType {
    let d = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    d.as_micros() as HakoTimeType
}

/// Return `true` if `check_time` is older than `timeout` microseconds
/// (`check_time + timeout <= now`).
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
        assert!(hako_clock_is_timeout(0, 0), "past time should time out");
    }

    #[test]
    fn timeout_no_fire_for_far_future() {
        let now = hako_get_clock();
        // A large but safe value: big enough to never cross the deadline
        // immediately, small enough to avoid `+` overflow in debug builds
        // (the C++ code wraps, but we don't want a panic here).
        assert!(
            !hako_clock_is_timeout(now, 1 << 40),
            "far future should not time out"
        );
    }

    #[test]
    fn timeout_true_for_zero_now_plus_timeout() {
        assert!(hako_clock_is_timeout(0, 1_000_000));
    }
}
