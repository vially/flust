//! When input happened, on the clock of the engine.
//!
//! Flutter computes speeds from the times of pointer events, such as the one
//! a list goes on with after a flick. The time at which an event is handled
//! does not do for that: Dart runs on the same thread, and what happens while
//! it is busy is all handled at once afterwards.

use std::time::Duration;

/// The longest that an event is believed to have waited.
const MAX_AGE: Duration = Duration::from_secs(10);

/// The time of an event, from the one that the compositor gives it: a number
/// of milliseconds that wraps around. `now` is the engine's current time.
///
/// Wayland does not say where the compositor counts from. In practice it is
/// what libinput does: `CLOCK_MONOTONIC`, which is the engine's clock too. A
/// time that is a moment ago on that clock is taken for one. It is not
/// otherwise, and there is no telling when the event happened: a gamescope
/// that runs in a window counts events instead of milliseconds.
pub(crate) fn from_compositor(time: u32, now: Duration) -> Option<Duration> {
    let now = now.as_millis() as u64;
    let age = (now as u32).wrapping_sub(time);
    (u128::from(age) <= MAX_AGE.as_millis())
        .then(|| Duration::from_millis(now.saturating_sub(age.into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_of_the_same_clock_is_used() {
        let now = Duration::from_micros(5_000_900);
        let millis = Duration::from_millis;
        assert_eq!(from_compositor(5_000, now), Some(millis(5_000)));
        assert_eq!(from_compositor(4_940, now), Some(millis(4_940)));
    }

    #[test]
    fn the_time_wraps_around() {
        // After 49.7 days.
        let wrap = 1u64 << 32;
        let now = Duration::from_millis(3 * wrap + 5);
        assert_eq!(
            from_compositor(u32::MAX, now),
            Some(Duration::from_millis(3 * wrap - 1))
        );
        assert_eq!(from_compositor(5, now), Some(now));
    }

    #[test]
    fn a_time_of_another_clock_is_not() {
        let now = Duration::from_secs(3_600);
        // A count of events.
        assert_eq!(from_compositor(0, now), None);
        assert_eq!(from_compositor(1_234, now), None);
        // Another base, before or after ours.
        assert_eq!(from_compositor(3_580_000, now), None);
        assert_eq!(from_compositor(3_600_001, now), None);
    }
}
