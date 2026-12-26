//! Where the input of touchscreens goes: to the window that a finger went
//! down on.
//!
//! SCTK's `TouchHandler` is not used. It holds events back until
//! `wl_touch.frame`, or until no finger is left, and not every compositor
//! sends that event: gamescope does not before 3.17.1. A swipe would then
//! arrive all at once, when it is over. Here, events are sent once everything
//! that the compositor has sent so far is handled, and nothing depends on
//! frames.

use std::time::Duration;

use flust_engine::FlutterEngine;
use tracing::{debug, trace};
use wayland_client::{
    protocol::{
        wl_seat::WlSeat,
        wl_surface::WlSurface,
        wl_touch::{self, WlTouch},
    },
    Connection, Dispatch, Proxy, QueueHandle,
};

use super::SctkApplicationState;
use crate::{event_time, touch::FingerId, window::SctkViewState};

/// User data of a `wl_touch`.
pub(super) struct TouchscreenData {
    seat: WlSeat,
}

impl SctkApplicationState {
    /// To be called when the app has nothing left to do before the compositor
    /// sends more.
    pub(super) fn wait_for_touches(&self) {
        let now = FlutterEngine::get_current_time_duration();
        self.windows.touches().set_waiting_since(now);
    }

    /// Sends the engine the touches that came in. To be called when
    /// everything that the compositor has sent so far is handled.
    pub(super) fn send_touches(&self) {
        // Before Dart gets to run: what happens meanwhile is read later.
        let now = FlutterEngine::get_current_time_duration();
        self.windows.send_touches();
        self.windows.touches().set_read_until(now);
    }

    pub(super) fn add_touchscreen(&mut self, qh: &QueueHandle<Self>, seat: WlSeat) {
        debug!("[{}] new touchscreen", seat.id());
        let touchscreen = seat.get_touch(qh, TouchscreenData { seat: seat.clone() });
        self.touchscreens.insert(seat.id(), touchscreen);
    }

    /// The touchscreen of `seat` is gone, and nothing more comes from it: its
    /// touches end.
    pub(super) fn remove_touchscreen(&mut self, seat: &WlSeat) {
        let Some(touchscreen) = self.touchscreens.remove(&seat.id()) else {
            return;
        };
        debug!("[{}] touchscreen removed", seat.id());
        self.windows.touches().cancel(id_of(&touchscreen));
        if touchscreen.version() >= wl_touch::REQ_RELEASE_SINCE {
            touchscreen.release();
        }
    }

    /// A finger went down. If the window does not take it, nothing that the
    /// finger does later is for it either.
    fn touch_down(
        &mut self,
        finger: FingerId,
        surface: &WlSurface,
        position: (f64, f64),
        time: Option<Duration>,
    ) {
        let Some(window) = self.find_window_by_surface_id(surface.id()) else {
            debug!(
                "[{}] ignoring touch on unknown flutter window",
                surface.id()
            );
            return;
        };
        if !self.is_engine_running() || window.view_state() != SctkViewState::Added {
            return;
        }

        // As a press of the pointer: outside of the open popups, it
        // dismisses them, and does nothing else.
        let popups = self.windows.popups_outside(window.view_id());
        if !popups.is_empty() {
            self.dismiss_popups(&popups);
            return;
        }
        // A window with a modal dialog open takes no input.
        if self.windows.is_blocked(window.view_id()) {
            return;
        }

        self.windows
            .touches()
            .down(finger, window.view_id(), position, time);
    }
}

/// Tells the touchscreens of several seats apart: see `FingerId`.
fn id_of(touchscreen: &WlTouch) -> u32 {
    touchscreen.id().protocol_id()
}

impl Dispatch<WlTouch, TouchscreenData> for SctkApplicationState {
    fn event(
        state: &mut Self,
        touchscreen: &WlTouch,
        event: wl_touch::Event,
        data: &TouchscreenData,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        trace!("touch: {event:?}");
        let finger = |id| FingerId {
            touchscreen: id_of(touchscreen),
            id,
        };

        let time =
            |time| event_time::from_compositor(time, FlutterEngine::get_current_time_duration());

        match event {
            wl_touch::Event::Down {
                serial,
                time: at,
                surface,
                id,
                x,
                y,
            } => {
                state.user_input(Some(data.seat.clone()), serial);
                state.touch_down(finger(id), &surface, (x, y), time(at));
            }
            wl_touch::Event::Motion { time: at, id, x, y } => {
                let mut touches = state.windows.touches();
                touches.motion(finger(id), (x, y), time(at));
            }
            wl_touch::Event::Up {
                serial,
                time: at,
                id,
            } => {
                state.user_input(Some(data.seat.clone()), serial);
                state.windows.touches().up(finger(id), time(at));
            }
            // See above.
            wl_touch::Event::Frame => {}
            // The compositor took over, for example for a gesture of its
            // own. This is for all fingers, and no frame follows.
            wl_touch::Event::Cancel => {
                state.windows.touches().cancel(id_of(touchscreen));
            }
            // Flutter's embedder API has nothing for them.
            wl_touch::Event::Shape { .. } | wl_touch::Event::Orientation { .. } => {}
            _ => {}
        }
    }
}
