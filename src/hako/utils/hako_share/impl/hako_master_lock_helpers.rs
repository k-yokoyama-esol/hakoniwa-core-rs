//! Master-lock enumeration helpers.
//!
//! Pure string-mapping helpers from the C++ master-lock implementation
//! (`hako_sem_flock.cpp::master_lock_*_name`). The C++ `switch` statements
//! fall through to a default name, so this port mirrors that behaviour.

/// Health of a master lock as reported by inspection.
///
/// The discriminants are part of the flat FFI ABI (`hako_sem_flock_inspect`)
/// and match the C++ `enum class MasterLockHealth` declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterLockHealth {
    Ok = 0,
    Abort = 1,
    Unknown = 2,
}

/// State of a master lock as reported by inspection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterLockState {
    Unlocked = 0,
    Acquiring = 1,
    Locked = 2,
    Releasing = 3,
}

/// Cause of an unknown master-lock health as reported by inspection.
/// The discriminants are part of the flat FFI ABI and match the C++
/// `enum class MasterLockUnknownCause` declaration order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterLockUnknownCause {
    None = 0,
    Identity = 1,
    Format = 2,
    Corrupt = 3,
    Unsupported = 4,
    Contention = 5,
    System = 6,
}

/// Human-readable health name; falls back to `"UNKNOWN"`.
pub fn master_lock_health_name(health: MasterLockHealth) -> &'static str {
    match health {
        MasterLockHealth::Ok => "OK",
        MasterLockHealth::Abort => "ABORT",
        MasterLockHealth::Unknown => "UNKNOWN",
    }
}

/// Human-readable state name; falls back to `"INVALID"`.
pub fn master_lock_state_name(state: MasterLockState) -> &'static str {
    match state {
        MasterLockState::Unlocked => "UNLOCKED",
        MasterLockState::Acquiring => "ACQUIRING",
        MasterLockState::Locked => "LOCKED",
        MasterLockState::Releasing => "RELEASING",
    }
}

/// Human-readable unknown-cause name; falls back to `"SYSTEM"`.
pub fn master_lock_unknown_cause_name(cause: MasterLockUnknownCause) -> &'static str {
    match cause {
        MasterLockUnknownCause::None => "NONE",
        MasterLockUnknownCause::Identity => "IDENTITY",
        MasterLockUnknownCause::Format => "FORMAT",
        MasterLockUnknownCause::Corrupt => "CORRUPT",
        MasterLockUnknownCause::Unsupported => "UNSUPPORTED",
        MasterLockUnknownCause::Contention => "CONTENTION",
        MasterLockUnknownCause::System => "SYSTEM",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn health_names() {
        assert_eq!(master_lock_health_name(MasterLockHealth::Ok), "OK");
        assert_eq!(master_lock_health_name(MasterLockHealth::Abort), "ABORT");
        assert_eq!(
            master_lock_health_name(MasterLockHealth::Unknown),
            "UNKNOWN"
        );
    }

    #[test]
    fn state_names() {
        assert_eq!(
            master_lock_state_name(MasterLockState::Unlocked),
            "UNLOCKED"
        );
        assert_eq!(
            master_lock_state_name(MasterLockState::Acquiring),
            "ACQUIRING"
        );
        assert_eq!(master_lock_state_name(MasterLockState::Locked), "LOCKED");
        assert_eq!(
            master_lock_state_name(MasterLockState::Releasing),
            "RELEASING"
        );
    }

    #[test]
    fn unknown_cause_names() {
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::None),
            "NONE"
        );
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::Identity),
            "IDENTITY"
        );
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::Format),
            "FORMAT"
        );
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::Corrupt),
            "CORRUPT"
        );
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::Unsupported),
            "UNSUPPORTED"
        );
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::Contention),
            "CONTENTION"
        );
        assert_eq!(
            master_lock_unknown_cause_name(MasterLockUnknownCause::System),
            "SYSTEM"
        );
    }
}
