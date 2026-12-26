//! The fingers on the app's windows, and what the engine is told about them.

use std::collections::BTreeMap;

use dpi::LogicalPosition;
use flust_engine::ffi::{
    FlutterPointerDeviceKind, FlutterPointerEvent, FlutterPointerMouseButtons, FlutterPointerPhase,
    FlutterPointerSignalKind, FlutterViewId,
};
use flust_engine::FlutterEngine;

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
    /// The event has the time it is converted at, as those of pointers do,
    /// and not the compositor's: gamescope counts events instead of
    /// milliseconds when it runs nested, and Flutter would take every swipe
    /// for a very fast one.
    pub(crate) fn to_pointer_event(self, scale_factor: f64) -> FlutterPointerEvent {
        let position = LogicalPosition::<f64>::from(self.position).to_physical::<f64>(scale_factor);
        FlutterPointerEvent::new(
            FlutterEngine::get_current_time_duration(),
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

/// The fingers on the app's windows. Every one is a device of its own to the
/// engine, added when it goes down and removed when it is up.
#[derive(Debug, Default)]
pub(crate) struct Touches {
    fingers: BTreeMap<FingerId, Finger>,
    /// What the engine has not been told yet.
    events: Vec<TouchEvent>,
}

impl Touches {
    pub(crate) fn down(&mut self, id: FingerId, view_id: FlutterViewId, position: (f64, f64)) {
        // Its up never came.
        self.end(id, FlutterPointerPhase::Cancel);

        let finger = Finger {
            view_id,
            device: self.free_device(),
            position,
        };
        self.push(&finger, FlutterPointerPhase::Add);
        self.push(&finger, FlutterPointerPhase::Down);
        self.fingers.insert(id, finger);
    }

    /// The finger moved. Does nothing if no window took it when it went down,
    /// and neither does `up`.
    pub(crate) fn motion(&mut self, id: FingerId, position: (f64, f64)) {
        if let Some(mut finger) = self.fingers.remove(&id) {
            finger.position = position;
            self.push(&finger, FlutterPointerPhase::Move);
            self.fingers.insert(id, finger);
        }
    }

    pub(crate) fn up(&mut self, id: FingerId) {
        self.end(id, FlutterPointerPhase::Up);
    }

    /// Ends all touches of a touchscreen, without the fingers going up.
    pub(crate) fn cancel(&mut self, touchscreen: u32) {
        self.cancel_where(|id, _| id.touchscreen == touchscreen);
    }

    /// Ends the touches of a window, without the fingers going up.
    pub(crate) fn end_view(&mut self, view_id: FlutterViewId) {
        self.cancel_where(|_, finger| finger.view_id == view_id);
    }

    /// What happened since the last call, in order.
    pub(crate) fn take_events(&mut self) -> Vec<TouchEvent> {
        std::mem::take(&mut self.events)
    }

    fn cancel_where(&mut self, matches: impl Fn(&FingerId, &Finger) -> bool) {
        let ids: Vec<FingerId> = self
            .fingers
            .iter()
            .filter(|(id, finger)| matches(id, finger))
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            self.end(id, FlutterPointerPhase::Cancel);
        }
    }

    fn end(&mut self, id: FingerId, phase: FlutterPointerPhase) {
        if let Some(finger) = self.fingers.remove(&id) {
            self.push(&finger, phase);
            self.push(&finger, FlutterPointerPhase::Remove);
        }
    }

    fn push(&mut self, finger: &Finger, phase: FlutterPointerPhase) {
        self.events.push(TouchEvent {
            view_id: finger.view_id,
            device: finger.device,
            phase,
            position: finger.position,
        });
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
            .take_events()
            .into_iter()
            .map(|event| {
                let device = event.device - FIRST_DEVICE;
                (event.view_id, device, event.phase, event.position)
            })
            .collect()
    }

    #[test]
    fn a_tap_is_a_device_that_comes_and_goes() {
        let mut touches = Touches::default();
        touches.down(FIRST, 0, (10.0, 20.0));
        touches.motion(FIRST, (11.0, 20.0));
        touches.up(FIRST);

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
        touches.down(FIRST, 0, (10.0, 10.0));
        touches.down(SECOND, 0, (90.0, 90.0));
        take(&mut touches);

        touches.motion(SECOND, (80.0, 80.0));
        touches.motion(FIRST, (20.0, 20.0));
        assert_eq!(
            take(&mut touches),
            [(0, 1, Move, (80.0, 80.0)), (0, 0, Move, (20.0, 20.0)),]
        );

        // The second one stays the device it is, and the first one's is free
        // for the next finger, whatever the compositor calls it.
        touches.up(FIRST);
        touches.down(finger(1, 7), 0, (5.0, 5.0));
        touches.up(SECOND);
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
        touches.down(FIRST, 3, (10.0, 10.0));
        touches.down(SECOND, 4, (10.0, 10.0));
        take(&mut touches);

        // Out of the window.
        touches.motion(FIRST, (-50.0, 900.0));
        assert_eq!(take(&mut touches), [(3, 0, Move, (-50.0, 900.0))]);
    }

    #[test]
    fn cancel_ends_all_touches_of_a_touchscreen() {
        let other = finger(2, 0);
        let mut touches = Touches::default();
        touches.down(FIRST, 0, (10.0, 10.0));
        touches.down(other, 0, (50.0, 50.0));
        touches.down(SECOND, 0, (90.0, 90.0));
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
        touches.motion(FIRST, (11.0, 11.0));
        touches.up(FIRST);
        touches.cancel(1);
        assert_eq!(take(&mut touches), []);

        touches.up(other);
        assert_eq!(take(&mut touches)[0], (0, 1, Up, (50.0, 50.0)));
    }

    #[test]
    fn a_window_that_closes_ends_its_touches() {
        let mut touches = Touches::default();
        touches.down(FIRST, 3, (10.0, 10.0));
        touches.down(SECOND, 4, (90.0, 90.0));
        take(&mut touches);

        touches.end_view(3);
        // The finger is still on the screen.
        touches.motion(FIRST, (20.0, 20.0));
        touches.up(FIRST);
        assert_eq!(
            take(&mut touches),
            [(3, 0, Cancel, (10.0, 10.0)), (3, 0, Remove, (10.0, 10.0)),]
        );

        touches.up(SECOND);
        assert_eq!(take(&mut touches)[0], (4, 1, Up, (90.0, 90.0)));
    }

    #[test]
    fn a_finger_that_no_window_took_does_nothing() {
        let mut touches = Touches::default();
        touches.motion(FIRST, (20.0, 20.0));
        touches.up(FIRST);
        touches.cancel(1);
        assert_eq!(take(&mut touches), []);
    }

    #[test]
    fn a_second_down_ends_the_first() {
        let mut touches = Touches::default();
        touches.down(FIRST, 3, (10.0, 10.0));
        take(&mut touches);

        touches.down(FIRST, 4, (30.0, 30.0));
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

    #[test]
    fn positions_follow_the_scale_of_the_window() {
        let event = TouchEvent {
            view_id: 3,
            device: FIRST_DEVICE,
            phase: Down,
            position: (10.0, 20.5),
        };
        let event: flust_engine_sys::FlutterPointerEvent = event.to_pointer_event(1.5).into();
        assert_eq!((event.x, event.y), (15.0, 30.75));
        assert_eq!(event.view_id, 3);
        assert_eq!(
            event.device_kind,
            flust_engine_sys::FlutterPointerDeviceKind::kFlutterPointerDeviceKindTouch
        );
    }
}
