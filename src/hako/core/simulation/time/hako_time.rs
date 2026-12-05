//! Simulation world clock.
//!
//! Rust port of the C++ `hako_time.hpp` `TheWorld` class. `TheWorld` holds the
//! shared-memory world clock and advances it by `delta_time_usec_` steps while
//! every asset is still within `max_delay_time_usec_`. When some asset lags
//! behind by more than the maximum delay, the world waits (accumulating
//! `wait_time_usec_`) instead of stepping.
//!
//! The stepping logic in [`TheWorld::time_begins_to_move`] is exercised by the
//! conductor's time loop and is covered by tests below.

use crate::types::hako_types::HakoTimeType;

/// The simulation world clock and its stepping policy.
#[derive(Debug, Clone, Copy)]
pub struct TheWorld {
    max_delay_time_usec: HakoTimeType,
    delta_time_usec: HakoTimeType,
    wait_time_usec: HakoTimeType,
    world_time_usec: HakoTimeType,
}

impl TheWorld {
    /// Construct a world clock with the given maximum asset delay and per-step
    /// delta (both in microseconds).
    pub fn new(max_delay_time_usec: HakoTimeType, delta_time_usec: HakoTimeType) -> Self {
        Self {
            max_delay_time_usec,
            delta_time_usec,
            wait_time_usec: 0,
            world_time_usec: 0,
        }
    }

    /// Advance the world clock by `delta_time_usec_` if every asset is within
    /// the maximum delay window; otherwise accumulate wait time.
    ///
    /// This mirrors the C++ implementation exactly:
    ///
    /// ```cpp
    /// HakoTimeType diff = asset_time - this->world_time_usec_;
    /// if (diff <= -this->max_delay_time_usec_) { canStep = false; break; }
    /// ```
    ///
    /// Returns the new world time after stepping.
    pub fn time_begins_to_move(&mut self, asset_times: &mut [HakoTimeType]) -> HakoTimeType {
        let mut can_step = true;

        for &asset_time in asset_times.iter() {
            let diff = asset_time - self.world_time_usec;
            if diff <= -self.max_delay_time_usec {
                can_step = false;
                break;
            }
        }

        if can_step {
            self.world_time_usec += self.delta_time_usec;
        } else {
            self.wait_time_usec += self.delta_time_usec;
        }

        self.world_time_usec
    }

    /// Reconfigure the maximum delay and per-step delta, resetting the clock.
    pub fn set_config_simtime(
        &mut self,
        max_delay_time_usec: HakoTimeType,
        delta_time_usec: HakoTimeType,
    ) {
        self.max_delay_time_usec = max_delay_time_usec;
        self.delta_time_usec = delta_time_usec;
        self.wait_time_usec = 0;
        self.world_time_usec = 0;
    }

    /// Reset the world clock to zero (does not clear wait time).
    pub fn reset_world_time(&mut self) {
        self.world_time_usec = 0;
    }

    /// The current world time in microseconds.
    pub fn get_world_time_usec(&self) -> HakoTimeType {
        self.world_time_usec
    }

    /// The accumulated wait time in microseconds.
    pub fn get_wait_time_usec(&self) -> HakoTimeType {
        self.wait_time_usec
    }

    /// The configured maximum asset delay in microseconds.
    pub fn get_max_delay_time_usec(&self) -> HakoTimeType {
        self.max_delay_time_usec
    }

    /// The per-step delta in microseconds.
    pub fn get_delta_time_usec(&self) -> HakoTimeType {
        self.delta_time_usec
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructs_with_zero_start() {
        let w = TheWorld::new(1_000, 100);
        assert_eq!(w.get_world_time_usec(), 0);
        assert_eq!(w.get_wait_time_usec(), 0);
        assert_eq!(w.get_max_delay_time_usec(), 1_000);
        assert_eq!(w.get_delta_time_usec(), 100);
    }

    #[test]
    fn steps_when_all_assets_within_window() {
        let mut w = TheWorld::new(1_000, 100);
        let asset_times = vec![1_000, 1_000];
        let result = w.time_begins_to_move(asset_times.clone().into_boxed_slice().as_mut());
        assert_eq!(result, 100);
        assert_eq!(w.get_world_time_usec(), 100);
        assert_eq!(w.get_wait_time_usec(), 0);
    }

    #[test]
    fn waits_when_asset_lags_beyond_max_delay() {
        let mut w = TheWorld::new(1_000, 100);
        // One asset is at 0, world at 0. diff = 0, which is > -1000, so can step.
        let asset_times = vec![0];
        assert_eq!(
            w.time_begins_to_move(asset_times.clone().into_boxed_slice().as_mut()),
            100
        );

        // Now world is 100. Asset still 0. diff = 0 - 100 = -100 <= -1000? No.
        // So it can still step. Advance world until diff <= -1000.
        // After enough steps world_time - 0 >= 1000 => diff <= -1000.
        // Simulate manually:
        let mut w2 = TheWorld::new(1_000, 100);
        let times = vec![0];
        // Step 9 times: world goes 100..=900, asset 0. diff at world=900: 0-900=-900 > -1000 => steps.
        for _ in 0..9 {
            w2.time_begins_to_move(times.clone().into_boxed_slice().as_mut());
        }
        assert_eq!(w2.get_world_time_usec(), 900);
        // Step 10: world=1000, diff = 0-1000 = -1000 <= -1000 => cannot step, wait++.
        let r = w2.time_begins_to_move(times.clone().into_boxed_slice().as_mut());
        assert_eq!(r, 1000); // world stepped
        assert_eq!(w2.get_wait_time_usec(), 0);
        // Step 11: world already 1000, diff = 0-1000 = -1000 <= -1000 => wait.
        let r = w2.time_begins_to_move(times.clone().into_boxed_slice().as_mut());
        assert_eq!(r, 1000); // world unchanged
        assert_eq!(w2.get_wait_time_usec(), 100);
    }

    #[test]
    fn multiple_assets_step_only_when_all_in_window() {
        let mut w = TheWorld::new(500, 100);
        let mut times = vec![1000, 1000];
        // Both far ahead of world (0), diff = 1000 > -500 => step.
        assert_eq!(w.time_begins_to_move(&mut times), 100);
    }

    #[test]
    fn set_config_simtime_resets_clock() {
        let mut w = TheWorld::new(1_000, 100);
        let mut times = vec![0];
        // advance
        w.time_begins_to_move(&mut times);
        assert!(w.get_world_time_usec() > 0);
        w.set_config_simtime(2_000, 50);
        assert_eq!(w.get_world_time_usec(), 0);
        assert_eq!(w.get_wait_time_usec(), 0);
        assert_eq!(w.get_max_delay_time_usec(), 2_000);
        assert_eq!(w.get_delta_time_usec(), 50);
    }

    #[test]
    fn reset_world_time_clears_only_world() {
        let mut w = TheWorld::new(1_000, 100);
        w.world_time_usec = 500;
        w.wait_time_usec = 250;
        w.reset_world_time();
        assert_eq!(w.get_world_time_usec(), 0);
        assert_eq!(w.get_wait_time_usec(), 250);
    }
}
