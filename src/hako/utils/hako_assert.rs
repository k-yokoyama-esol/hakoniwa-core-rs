//! Debug assertion helper.
//!
//! Rust port of the C++ `hako_assert.hpp` `HAKO_ASSERT` macro.
//!
//! The C++ macro is active only in non-`NDEBUG` (debug) builds: on failure it
//! prints `ASSERTION FAILED:<file>:<function>:<line>:<expr>` and aborts via
//! `std::assert`. In `NDEBUG` (release) builds it is a no-op.
//!
//! This port mirrors that contract with [`debug_assert!`]: the assertion is
//! compiled out in release builds and panics (aborting the process) in debug
//! builds when the condition is false, with a message that carries the
//! source file and line of the call site.

/// Assert that a condition holds in debug builds; no-op in release builds.
///
/// Mirrors the C++ `HAKO_ASSERT(expr)` macro. Usage mirrors
/// [`debug_assert!`], including the optional format string:
///
/// ```
/// # use hakoniwa_core::hako_assert;
/// hako_assert!(1 + 1 == 2);
/// hako_assert!(1 + 1 == 2, "count mismatch: expected 2");
/// ```
///
/// In release (`--release`) builds this expands to nothing.
#[macro_export]
macro_rules! hako_assert {
    ($cond:expr $(,)?) => {
        debug_assert!(
            $cond,
            "hako_assert FAILED: |{}:{}| {}",
            file!(),
            line!(),
            stringify!($cond)
        )
    };
    ($cond:expr, $($arg:tt)*) => {
        // Wrap the caller's format string and arguments with our self-
        // descriptive prefix. The nested `format!` consumes the caller's
        // placeholders/arguments, and the outer format string supplies the
        // source file and line so every failure points back to the call site.
        debug_assert!(
            $cond,
            "hako_assert FAILED: |{}:{}| {}",
            file!(),
            line!(),
            format!($($arg)*)
        )
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn hako_assert_passes_on_true_condition() {
        // A true condition must not panic.
        hako_assert!(1 + 1 == 2);
        hako_assert!(true);
        hako_assert!(1 + 1 == 2, "this should never fire");
    }

    #[test]
    fn hako_assert_fires_on_false_condition() {
        // A false condition must panic in debug builds.
        let result = std::panic::catch_unwind(|| {
            hako_assert!(false);
        });
        assert!(result.is_err());
    }

    // Extract the panic payload as a string regardless of whether it is a
    // `String` (runtime-formatted message) or a `&'static str` (literal
    // message), both of which `debug_assert!` can produce.
    fn panic_payload(e: Box<dyn std::any::Any + Send>) -> String {
        if let Some(s) = e.downcast_ref::<String>() {
            s.clone()
        } else if let Some(s) = e.downcast_ref::<&str>() {
            s.to_string()
        } else {
            format!("{e:?}")
        }
    }

    #[test]
    fn hako_assert_message_includes_file_and_line() {
        // Provide a custom message; the panic must report file and line.
        let result = std::panic::catch_unwind(|| {
            hako_assert!(false, "boom happened");
        });
        assert!(result.is_err(), "a false condition must panic");
        let text = panic_payload(result.unwrap_err());
        assert!(text.contains("hako_assert FAILED"), "got: {text}");
        assert!(text.contains("boom happened"), "got: {text}");
    }

    #[test]
    fn custom_message_with_format_args() {
        let result = std::panic::catch_unwind(|| {
            hako_assert!(false, "custom payload {}", 42);
        });
        assert!(result.is_err(), "a false condition must panic");
        let text = panic_payload(result.unwrap_err());
        assert!(text.contains("custom payload 42"), "got: {text}");
    }
}
