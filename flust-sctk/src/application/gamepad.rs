//! Where the input of game controllers goes: to the window that takes it, as
//! key events.

use calloop::{
    timer::{TimeoutAction, Timer},
    LoopHandle, RegistrationToken,
};
use flust_engine::ffi::{FlutterKeyEventType, FlutterViewId};
use tracing::{error, trace};

use super::{SctkApplicationCreateError, SctkApplicationState};
use crate::{
    gamepad::{
        read_gamepads, GamepadEvent, GamepadKey, GamepadKeyEvent, GamepadState, REPEAT_DELAY,
        REPEAT_INTERVAL,
    },
    window::{SctkFlutterWindow, SctkViewState},
};

#[derive(Default)]
pub(super) struct GamepadInput {
    state: GamepadState,
    /// The window that the input goes to.
    target: Option<FlutterViewId>,
    /// The direction that repeats, the last one pressed, and its timer.
    repeat: Option<(GamepadKey, RegistrationToken)>,
}

/// Starts to read controllers. An application that can not does without.
pub(super) fn insert_gamepad_source(
    loop_handle: &LoopHandle<'static, SctkApplicationState>,
) -> Result<(), SctkApplicationCreateError> {
    let gamepad_events = match read_gamepads() {
        Ok(gamepad_events) => gamepad_events,
        Err(err) => {
            error!("Failed to start reading gamepads: {err}");
            return Ok(());
        }
    };
    loop_handle
        .insert_source(gamepad_events, |event, _, state| match event {
            calloop::channel::Event::Msg(event) => state.gamepad_event(event),
            calloop::channel::Event::Closed => {
                let events = state.gamepad.state.reset();
                state.send_gamepad_key_events(events);
            }
        })
        .map_err(|err| err.error)?;
    Ok(())
}

impl SctkApplicationState {
    /// The window that gamepad input goes to: the one with the keyboard
    /// focus. Compositors may only have a keyboard focus while there is a
    /// keyboard, and there may be none where a gamepad is used: it is the
    /// activated window then.
    fn find_gamepad_target(&self) -> Option<FlutterViewId> {
        if !self.is_engine_running() {
            return None;
        }
        let is_target = |window: &SctkFlutterWindow| match self.keyboards.is_empty() {
            true => self.active_state.get(&window.view_id()) == Some(&true),
            false => self.keyboard_focus == Some(window.wl_surface_id()),
        };
        self.windows
            .find(|window| window.view_state() == SctkViewState::Added && is_target(window))
            .map(|window| window.view_id())
    }

    /// Releases the gamepad's keys if the window that they were pressed in
    /// does not have the focus any longer.
    pub(super) fn update_gamepad_target(&mut self) {
        let target = self.find_gamepad_target();
        if self.gamepad.target != target {
            trace!("gamepad input goes to view {target:?}");
            self.gamepad.target = target;
            let events = self.gamepad.state.release_all();
            self.send_gamepad_key_events(events);
        }
    }

    fn gamepad_event(&mut self, event: GamepadEvent) {
        trace!("gamepad: {event:?}");
        self.update_gamepad_target();
        // A window with a modal dialog open takes no input, as for keys.
        let takes_input = self
            .gamepad
            .target
            .is_some_and(|view_id| !self.windows.is_blocked(view_id));
        let events = self.gamepad.state.handle(event, takes_input);
        self.send_gamepad_key_events(events);
    }

    fn send_gamepad_key_events(&mut self, events: Vec<GamepadKeyEvent>) {
        for event in events {
            match event.kind {
                FlutterKeyEventType::Down if event.key.is_direction() => {
                    self.stop_gamepad_repeat();
                    self.start_gamepad_repeat(event.key);
                }
                FlutterKeyEventType::Up
                    if self.gamepad.repeat.as_ref().map(|(key, _)| *key) == Some(event.key) =>
                {
                    self.stop_gamepad_repeat();
                }
                _ => {}
            }
            let event = GamepadKeyEvent {
                modifiers: self.modifiers,
                ..event
            };
            self.send_key_event(event, event.kind, None);
        }
    }

    fn start_gamepad_repeat(&mut self, key: GamepadKey) {
        let timer = Timer::from_duration(REPEAT_DELAY);
        let token = self
            .loop_handle
            .insert_source(timer, move |_event, _metadata, state| {
                let blocked = state
                    .gamepad
                    .target
                    .is_some_and(|view_id| state.windows.is_blocked(view_id));
                let event = state.gamepad.state.repeat(key).filter(|_| !blocked);
                state.send_gamepad_key_events(event.into_iter().collect());
                TimeoutAction::ToDuration(REPEAT_INTERVAL)
            });
        match token {
            Ok(token) => self.gamepad.repeat = Some((key, token)),
            Err(err) => error!("Failed to repeat {key:?}: {err}"),
        }
    }

    fn stop_gamepad_repeat(&mut self) {
        if let Some((_, token)) = self.gamepad.repeat.take() {
            self.loop_handle.remove(token);
        }
    }
}
