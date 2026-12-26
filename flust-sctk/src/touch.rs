//! The fingers on the app's windows, and what the engine is told about them.

use std::{collections::BTreeMap, time::Duration};

use dpi::LogicalPosition;
use flust_engine::ffi::{
    FlutterPointerDeviceKind, FlutterPointerEvent, FlutterPointerMouseButtons, FlutterPointerPhase,
    FlutterPointerSignalKind, FlutterViewId,
};

/// A finger, as the compositor names it. It may use the name again once the
/// finger is up.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct FingerId {
    /// The object id of the `wl_touch`: every seat has its own.
    pub(crate) touchscreen: u32,
    pub(crate) id: i32,
}

/// Where the devices of fingers start for the engine. Pointers are devices
/// too, by the object id of their `wl_pointer`, which stays well below this.
/// Flutter's GTK embedder starts at the same number.
const FIRST_DEVICE: i32 = 2 << 28;

/// Touchscreens say at least this often where a finger that moves is.
const MAX_INTERVAL: Duration = Duration::from_nanos(1_000_000_000 / 60);

/// If the app gets touches this soon after it starts to wait for them, they
/// came before, while it was busy.
const NO_WAIT: Duration = Duration::from_millis(2);

#[derive(Debug)]
struct Finger {
    /// The window it went down on. It stays with it until it is up, wherever
    /// it moves.
    view_id: FlutterViewId,
    device: i32,
    /// The last known one: `wl_touch.up` and `wl_touch.cancel` have none.
    position: (f64, f64),
}

/// Something a finger did, for the engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TouchEvent {
    pub(crate) view_id: FlutterViewId,
    pub(crate) device: i32,
    pub(crate) phase: FlutterPointerPhase,
    /// In the window's logical pixels.
    pub(crate) position: (f64, f64),
}

impl TouchEvent {
    /// `time` is when it happened, on the engine's clock.
    pub(crate) fn to_pointer_event(self, time: Duration, scale_factor: f64) -> FlutterPointerEvent {
        let position = LogicalPosition::<f64>::from(self.position).to_physical::<f64>(scale_factor);
        FlutterPointerEvent::new(
            time,
            self.device,
            self.phase,
            (position.x, position.y),
            FlutterPointerSignalKind::None,
            (0.0, 0.0),
            FlutterPointerDeviceKind::Touch,
            // The engine sets the one that stands for contact itself.
            FlutterPointerMouseButtons::None,
            self.view_id,
        )
    }
}

/// What fingers did at the same time: each of them one thing at most.
#[derive(Debug, Default)]
struct Step {
    /// When, if the compositor says so.
    time: Option<Duration>,
    fingers: Vec<FingerId>,
    events: Vec<TouchEvent>,
}

/// How often the touchscreen says where the fingers are, while they move.
#[derive(Debug, Default)]
struct Pace {
    first: Duration,
    last: Duration,
    moves: u32,
}

impl Pace {
    fn add_move(&mut self, time: Duration) {
        // It says nothing while they rest.
        if self.moves == 0 || time.saturating_sub(self.last) > 2 * MAX_INTERVAL {
            *self = Self {
                first: time,
                ..Default::default()
            };
        }
        self.last = time;
        self.moves += 1;
    }

    /// The average: a single one is off by as much as the app or the
    /// compositor was late.
    fn interval(&self) -> Duration {
        if self.moves < 3 {
            return MAX_INTERVAL;
        }
        (self.last.saturating_sub(self.first) / (self.moves - 1)).min(MAX_INTERVAL)
    }
}

/// The fingers on the app's windows. Every one is a device of its own to the
/// engine, added when it goes down and removed when it is up.
#[derive(Debug, Default)]
pub(crate) struct Touches {
    fingers: BTreeMap<FingerId, Finger>,
    /// What the engine has not been told yet.
    steps: Vec<Step>,
    /// Everything that the compositor had sent by then is handled.
    read_until: Duration,
    /// When the app began to wait for more. It was busy since `read_until`.
    waiting_since: Duration,
    /// Since the last finger went down.
    pace: Pace,
}

impl Touches {
    /// A finger went down. `time` is when, if the compositor says so, here and
    /// below.
    pub(crate) fn down(
        &mut self,
        id: FingerId,
        view_id: FlutterViewId,
        position: (f64, f64),
        time: Option<Duration>,
    ) {
        // Its up never came.
        self.end(id, FlutterPointerPhase::Cancel, time);

        self.pace = Pace::default();
        let finger = Finger {
            view_id,
            device: self.free_device(),
            position,
        };
        self.push(
            id,
            &finger,
            &[FlutterPointerPhase::Add, FlutterPointerPhase::Down],
            time,
        );
        self.fingers.insert(id, finger);
    }

    /// The finger moved. Does nothing if no window took it when it went down,
    /// and neither does `up`.
    pub(crate) fn motion(&mut self, id: FingerId, position: (f64, f64), time: Option<Duration>) {
        if let Some(mut finger) = self.fingers.remove(&id) {
            finger.position = position;
            self.push(id, &finger, &[FlutterPointerPhase::Move], time);
            self.fingers.insert(id, finger);
        }
    }

    pub(crate) fn up(&mut self, id: FingerId, time: Option<Duration>) {
        self.end(id, FlutterPointerPhase::Up, time);
    }

    /// Ends all touches of a touchscreen, without the fingers going up.
    pub(crate) fn cancel(&mut self, touchscreen: u32) {
        self.cancel_where(|id, _| id.touchscreen == touchscreen);
    }

    /// Ends the touches of a window, without the fingers going up.
    pub(crate) fn end_view(&mut self, view_id: FlutterViewId) {
        self.cancel_where(|_, finger| finger.view_id == view_id);
    }

    /// What happened since the last call, in order: when, and what happened
    /// then.
    ///
    /// What the compositor has no time for happened after everything before
    /// it was read, and by `now`. If that is only one step, it is a recent
    /// one. Several of them have piled up while the app was busy, and are
    /// spread out over that time: if they all had the same, a finger would
    /// seem to jump.
    ///
    /// Fingers that are still down have moved until `now`, as far as is known.
    /// If they are up already, they may have been for a while, but they went
    /// on without a break when the app got busy. With a gap there, a finger
    /// would seem to have come to rest before it was up, and a list that it
    /// flicked would stop.
    pub(crate) fn take_steps(&mut self, now: Duration) -> Vec<(Duration, Vec<TouchEvent>)> {
        let steps = std::mem::take(&mut self.steps);
        let mut later = steps.iter().filter(|step| step.time.is_none()).count() as u32;
        let interval = now
            .saturating_sub(self.read_until)
            .checked_div(later)
            .unwrap_or_default()
            .min(self.pace.interval());

        let was_busy = now.saturating_sub(self.waiting_since) < NO_WAIT;
        let are_up = steps
            .iter()
            .filter(|step| step.time.is_none())
            .flat_map(|step| &step.fingers)
            .all(|id| !self.fingers.contains_key(id));
        let last = if was_busy && are_up {
            self.read_until + interval * later
        } else {
            now
        };

        steps
            .into_iter()
            .map(|step| {
                let time = step.time.unwrap_or_else(|| {
                    later -= 1;
                    last.saturating_sub(interval * later)
                });
                if step
                    .events
                    .iter()
                    .any(|event| event.phase == FlutterPointerPhase::Move)
                {
                    self.pace.add_move(time);
                }
                (time, step.events)
            })
            .collect()
    }

    /// Everything that the compositor has sent until `now` is handled.
    pub(crate) fn set_read_until(&mut self, now: Duration) {
        self.read_until = now;
    }

    /// The app is done with what it had to do, and waits for more.
    pub(crate) fn set_waiting_since(&mut self, now: Duration) {
        self.waiting_since = now;
    }

    fn cancel_where(&mut self, matches: impl Fn(&FingerId, &Finger) -> bool) {
        let ids: Vec<FingerId> = self
            .fingers
            .iter()
            .filter(|(id, finger)| matches(id, finger))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.end(id, FlutterPointerPhase::Cancel, None);
        }
    }

    fn end(&mut self, id: FingerId, phase: FlutterPointerPhase, time: Option<Duration>) {
        if let Some(finger) = self.fingers.remove(&id) {
            self.push(id, &finger, &[phase, FlutterPointerPhase::Remove], time);
        }
    }

    /// Adds what a finger did at once. That starts a new step if the finger
    /// did something in the last one already, or if the time is another.
    fn push(
        &mut self,
        id: FingerId,
        finger: &Finger,
        phases: &[FlutterPointerPhase],
        time: Option<Duration>,
    ) {
        let step = match self.steps.last_mut() {
            Some(step) if step.time == time && !step.fingers.contains(&id) => step,
            _ => {
                self.steps.push(Step {
                    time,
                    ..Default::default()
                });
                self.steps.last_mut().expect("one was just added")
            }
        };
        step.fingers.push(id);
        step.events.extend(phases.iter().map(|&phase| TouchEvent {
            view_id: finger.view_id,
            device: finger.device,
            phase,
            position: finger.position,
        }));
    }

    /// The first device that no finger has.
    fn free_device(&self) -> i32 {
        (FIRST_DEVICE..)
            .find(|&device| self.fingers.values().all(|finger| finger.device != device))
            .expect("there are fewer fingers than devices")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FlutterPointerPhase::*;

    const FIRST: FingerId = finger(1, 0);
    const SECOND: FingerId = finger(1, 1);

    const fn finger(touchscreen: u32, id: i32) -> FingerId {
        FingerId { touchscreen, id }
    }

    /// The events, as (view, device counted from 0, phase, position).
    fn take(touches: &mut Touches) -> Vec<(i64, i32, FlutterPointerPhase, (f64, f64))> {
        touches
            .take_steps(Duration::ZERO)
            .into_iter()
            .flat_map(|(_, events)| events)
            .map(|event| {
                let device = event.device - FIRST_DEVICE;
                (event.view_id, device, event.phase, event.position)
            })
            .collect()
    }

    #[test]
    fn a_tap_is_a_device_that_comes_and_goes() {
        let mut touches = Touches::default();
        touches.down(FIRST, 0, (10.0, 20.0), None);
        touches.motion(FIRST, (11.0, 20.0), None);
        touches.up(FIRST, None);

        assert_eq!(
            take(&mut touches),
            [
                (0, 0, Add, (10.0, 20.0)),
                (0, 0, Down, (10.0, 20.0)),
                (0, 0, Move, (11.0, 20.0)),
                (0, 0, Up, (11.0, 20.0)),
                (0, 0, Remove, (11.0, 20.0)),
            ]
        );
        assert_eq!(take(&mut touches), []);
    }

    #[test]
    fn fingers_are_devices_of_their_own() {
        let mut touches = Touches::default();
        touches.down(FIRST, 0, (10.0, 10.0), None);
        touches.down(SECOND, 0, (90.0, 90.0), None);
        take(&mut touches);

        touches.motion(SECOND, (80.0, 80.0), None);
        touches.motion(FIRST, (20.0, 20.0), None);
        assert_eq!(
            take(&mut touches),
            [(0, 1, Move, (80.0, 80.0)), (0, 0, Move, (20.0, 20.0)),]
        );

        // The second one stays the device it is, and the first one's is free
        // for the next finger, whatever the compositor calls it.
        touches.up(FIRST, None);
        touches.down(finger(1, 7), 0, (5.0, 5.0), None);
        touches.up(SECOND, None);
        assert_eq!(
            take(&mut touches),
            [
                (0, 0, Up, (20.0, 20.0)),
                (0, 0, Remove, (20.0, 20.0)),
                (0, 0, Add, (5.0, 5.0)),
                (0, 0, Down, (5.0, 5.0)),
                (0, 1, Up, (80.0, 80.0)),
                (0, 1, Remove, (80.0, 80.0)),
            ]
        );
    }

    #[test]
    fn a_finger_stays_with_its_window() {
        let mut touches = Touches::default();
        touches.down(FIRST, 3, (10.0, 10.0), None);
        touches.down(SECOND, 4, (10.0, 10.0), None);
        take(&mut touches);

        // Out of the window.
        touches.motion(FIRST, (-50.0, 900.0), None);
        assert_eq!(take(&mut touches), [(3, 0, Move, (-50.0, 900.0))]);
    }

    #[test]
    fn cancel_ends_all_touches_of_a_touchscreen() {
        let other = finger(2, 0);
        let mut touches = Touches::default();
        touches.down(FIRST, 0, (10.0, 10.0), None);
        touches.down(other, 0, (50.0, 50.0), None);
        touches.down(SECOND, 0, (90.0, 90.0), None);
        take(&mut touches);

        touches.cancel(1);
        assert_eq!(
            take(&mut touches),
            [
                (0, 0, Cancel, (10.0, 10.0)),
                (0, 0, Remove, (10.0, 10.0)),
                (0, 2, Cancel, (90.0, 90.0)),
                (0, 2, Remove, (90.0, 90.0)),
            ]
        );

        // Nothing is left to go up.
        touches.motion(FIRST, (11.0, 11.0), None);
        touches.up(FIRST, None);
        touches.cancel(1);
        assert_eq!(take(&mut touches), []);

        touches.up(other, None);
        assert_eq!(take(&mut touches)[0], (0, 1, Up, (50.0, 50.0)));
    }

    #[test]
    fn a_window_that_closes_ends_its_touches() {
        let mut touches = Touches::default();
        touches.down(FIRST, 3, (10.0, 10.0), None);
        touches.down(SECOND, 4, (90.0, 90.0), None);
        take(&mut touches);

        touches.end_view(3);
        // The finger is still on the screen.
        touches.motion(FIRST, (20.0, 20.0), None);
        touches.up(FIRST, None);
        assert_eq!(
            take(&mut touches),
            [(3, 0, Cancel, (10.0, 10.0)), (3, 0, Remove, (10.0, 10.0)),]
        );

        touches.up(SECOND, None);
        assert_eq!(take(&mut touches)[0], (4, 1, Up, (90.0, 90.0)));
    }

    #[test]
    fn a_finger_that_no_window_took_does_nothing() {
        let mut touches = Touches::default();
        touches.motion(FIRST, (20.0, 20.0), None);
        touches.up(FIRST, None);
        touches.cancel(1);
        assert_eq!(take(&mut touches), []);
    }

    #[test]
    fn a_second_down_ends_the_first() {
        let mut touches = Touches::default();
        touches.down(FIRST, 3, (10.0, 10.0), None);
        take(&mut touches);

        touches.down(FIRST, 4, (30.0, 30.0), None);
        assert_eq!(
            take(&mut touches),
            [
                (3, 0, Cancel, (10.0, 10.0)),
                (3, 0, Remove, (10.0, 10.0)),
                (4, 0, Add, (30.0, 30.0)),
                (4, 0, Down, (30.0, 30.0)),
            ]
        );
    }

    /// The steps, as (milliseconds, phases).
    fn take_times(touches: &mut Touches, now: u64) -> Vec<(u64, Vec<FlutterPointerPhase>)> {
        touches
            .take_steps(Duration::from_millis(now))
            .into_iter()
            .map(|(time, events)| {
                let phases = events.into_iter().map(|event| event.phase).collect();
                (time.as_millis() as u64, phases)
            })
            .collect()
    }

    #[test]
    fn the_times_of_the_compositor_are_kept() {
        let at = |millis| Some(Duration::from_millis(millis));
        let mut touches = Touches::default();
        touches.set_read_until(Duration::from_millis(100));
        touches.down(FIRST, 0, (10.0, 10.0), at(103));
        touches.down(SECOND, 0, (90.0, 90.0), at(103));
        touches.motion(FIRST, (11.0, 10.0), at(111));
        touches.motion(SECOND, (91.0, 90.0), at(112));
        touches.up(FIRST, at(119));

        assert_eq!(
            take_times(&mut touches, 150),
            [
                (103, vec![Add, Down, Add, Down]),
                (111, vec![Move]),
                (112, vec![Move]),
                (119, vec![Up, Remove]),
            ]
        );
    }

    #[test]
    fn touches_that_piled_up_are_spread_out() {
        let mut touches = Touches::default();
        touches.set_read_until(Duration::from_millis(100));
        touches.down(FIRST, 0, (10.0, 10.0), None);
        touches.down(SECOND, 0, (90.0, 90.0), None);
        // On its own, it has just happened.
        assert_eq!(
            take_times(&mut touches, 140),
            [(140, vec![Add, Down, Add, Down])]
        );

        // Two fingers move together, whether there are frames or not.
        touches.set_read_until(Duration::from_millis(140));
        for _ in 0..3 {
            touches.motion(FIRST, (11.0, 10.0), None);
            touches.motion(SECOND, (91.0, 90.0), None);
        }
        touches.up(FIRST, None);
        assert_eq!(
            take_times(&mut touches, 180),
            [
                (150, vec![Move, Move]),
                (160, vec![Move, Move]),
                (170, vec![Move, Move]),
                (180, vec![Up, Remove]),
            ]
        );

        // The finger was still for most of the time.
        touches.set_read_until(Duration::from_millis(180));
        touches.motion(SECOND, (80.0, 80.0), None);
        touches.motion(SECOND, (70.0, 70.0), None);
        assert_eq!(
            take_times(&mut touches, 5_000),
            [(4_990, vec![Move]), (5_000, vec![Move])]
        );
    }

    #[test]
    fn a_finger_that_is_up_did_not_rest_while_the_app_was_busy() {
        let flick = |touches: &mut Touches| {
            touches.down(FIRST, 0, (10.0, 400.0), None);
            take_times(touches, 100);
            touches.set_read_until(Duration::from_millis(100));
            touches.motion(FIRST, (10.0, 360.0), None);
            touches.up(FIRST, None);
        };

        // The app was busy for 60 ms, and both were there when it was done.
        let mut touches = Touches::default();
        flick(&mut touches);
        touches.set_waiting_since(Duration::from_millis(160));
        assert_eq!(
            take_times(&mut touches, 160),
            [(116, vec![Move]), (133, vec![Up, Remove])]
        );

        // The app waited for them: the finger did rest.
        let mut touches = Touches::default();
        flick(&mut touches);
        touches.set_waiting_since(Duration::from_millis(101));
        assert_eq!(
            take_times(&mut touches, 160),
            [(143, vec![Move]), (160, vec![Up, Remove])]
        );
    }

    #[test]
    fn touches_that_piled_up_keep_the_pace_of_the_finger() {
        let mut touches = Touches::default();
        touches.down(FIRST, 0, (10.0, 400.0), None);
        take_times(&mut touches, 100);
        // Every 12 ms, and handled a bit late once.
        for now in [150, 162, 180, 186] {
            touches.motion(FIRST, (10.0, now as f64), None);
            assert_eq!(take_times(&mut touches, now), [(now, vec![Move])]);
            touches.set_read_until(Duration::from_millis(now));
        }

        touches.motion(FIRST, (10.0, 200.0), None);
        touches.up(FIRST, None);
        touches.set_waiting_since(Duration::from_millis(250));
        assert_eq!(
            take_times(&mut touches, 250),
            [(198, vec![Move]), (210, vec![Up, Remove])]
        );
    }

    #[test]
    fn positions_follow_the_scale_of_the_window() {
        let event = TouchEvent {
            view_id: 3,
            device: FIRST_DEVICE,
            phase: Down,
            position: (10.0, 20.5),
        };
        let event: flust_engine_sys::FlutterPointerEvent =
            event.to_pointer_event(Duration::from_millis(7), 1.5).into();
        assert_eq!((event.x, event.y), (15.0, 30.75));
        assert_eq!(event.timestamp, 7_000);
        assert_eq!(event.view_id, 3);
        assert_eq!(
            event.device_kind,
            flust_engine_sys::FlutterPointerDeviceKind::kFlutterPointerDeviceKindTouch
        );
    }
}
