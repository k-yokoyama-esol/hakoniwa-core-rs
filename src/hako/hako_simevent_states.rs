//! Simulation state handling for the conductor event loop.
//!
//! Ported from the C++ `hako_simevent_states.hpp`.
//!
//! The conductor runs its event handling in a tight loop. In a few
//! simulation states the assets' feedback and timeouts actually need
//! handling — and for those the conductor takes the master lock. In every
//! other state the event handler does nothing, so the lock must *not* be
//! taken there (it would block the whole simulation unnecessarily).

use crate::types::hako_types::HakoSimulationStateType;

/// Return `true` when the conductor's event handling has work for the given
/// simulation state (assets' feedback, timeouts) and should take the master
/// lock to do it.
///
/// ```ignore
/// // C++ reference:
/// switch (state) {
///     case HakoSim_Runnable:
///     case HakoSim_Stopping:
///     case HakoSim_Resetting:
///         return true;
///     default:
///         return false;
/// }
/// ```
pub fn sim_event_needs_handling(state: HakoSimulationStateType) -> bool {
    matches!(
        state,
        HakoSimulationStateType::Runnable
            | HakoSimulationStateType::Stopping
            | HakoSimulationStateType::Resetting
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::hako_types::HakoSimulationStateType as State;

    #[test]
    fn states_that_need_handling() {
        for state in [State::Runnable, State::Stopping, State::Resetting] {
            assert!(sim_event_needs_handling(state));
        }
    }

    #[test]
    fn states_that_do_not_need_handling() {
        for state in [
            State::Stopped,
            State::Running,
            State::Error,
            State::Terminated,
            State::Any,
            State::Count,
        ] {
            assert!(!sim_event_needs_handling(state));
        }
    }

    #[test]
    fn is_match_and_switch_equivalent() {
        // The Rust `matches!` above must be equivalent to the C++ switch.
        let handled = |state: State| -> bool {
            match state {
                State::Runnable | State::Stopping | State::Resetting => true,
                _ => false,
            }
        };
        for state in State::VARIANTS {
            assert_eq!(sim_event_needs_handling(state), handled(state));
        }
    }
}
