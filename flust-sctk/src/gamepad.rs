//! Game controllers. Wayland has no protocol for them, so Flust reads them
//! itself, and sends their buttons to the engine as key events.
//!
//! This module has the keys that buttons are, and [`GamepadState`], which
//! decides what the engine is told. The controllers are read in `reader`.

use std::{collections::HashMap, time::Duration};

use flust_engine::{
    ffi::{
        FlutterKeyEvent, FlutterKeyEventDeviceType, FlutterKeyEventType, FlutterLogicalKey,
        FlutterPhysicalKey,
    },
    FlutterEngine,
};
use flust_plugins::keyevent::{KeyAction, KeyActionType};
use smithay_client_toolkit::seat::keyboard::Modifiers;

use crate::keyboard::GtkKeyActionModifiers;

mod ignored;
mod reader;
mod stick;

pub(crate) use reader::read_gamepads;

/// How long a direction is held before it repeats, and how often it does
/// then. Slower than the keys of a keyboard: every repeat moves the focus.
pub(crate) const REPEAT_DELAY: Duration = Duration::from_millis(400);
pub(crate) const REPEAT_INTERVAL: Duration = Duration::from_millis(100);

/// What a button of a controller is to Flutter. Buttons are named by their
/// position, with the names they have on an Xbox controller: `A` is the
/// bottom one of the four, whatever is printed on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum GamepadKey {
    A,
    B,
    C,
    X,
    Y,
    Z,
    Left1,
    Right1,
    Left2,
    Right2,
    Select,
    Start,
    Mode,
    ThumbLeft,
    ThumbRight,
    Up,
    Down,
    Left,
    Right,
}

impl GamepadKey {
    /// Directions repeat while they are held, other buttons do not.
    pub(crate) fn is_direction(self) -> bool {
        matches!(self, Self::Up | Self::Down | Self::Left | Self::Right)
    }

    /// The `LogicalKeyboardKey`: a `gameButton*`, or an arrow key.
    fn logical(self) -> FlutterLogicalKey {
        FlutterLogicalKey::new(match self {
            Self::A => 0x00200000311,
            Self::B => 0x00200000312,
            Self::C => 0x00200000313,
            Self::Left1 => 0x00200000314,
            Self::Left2 => 0x00200000315,
            Self::Mode => 0x00200000316,
            Self::Right1 => 0x00200000317,
            Self::Right2 => 0x00200000318,
            Self::Select => 0x00200000319,
            Self::Start => 0x0020000031a,
            Self::ThumbLeft => 0x0020000031b,
            Self::ThumbRight => 0x0020000031c,
            Self::X => 0x0020000031d,
            Self::Y => 0x0020000031e,
            Self::Z => 0x0020000031f,
            Self::Down => 0x00100000301,
            Self::Left => 0x00100000302,
            Self::Right => 0x00100000303,
            Self::Up => 0x00100000304,
        })
    }

    /// The `PhysicalKeyboardKey`: a `gameButton*`, or the USB HID usage of a
    /// D-pad's direction.
    ///
    /// Directions are not the arrow keys of the keyboard here. The framework
    /// keeps track of the pressed keys by their physical key, and a keyboard
    /// can hold down an arrow key at the same time.
    fn physical(self) -> FlutterPhysicalKey {
        FlutterPhysicalKey::new(match self {
            Self::A => 0x0005ff11,
            Self::B => 0x0005ff12,
            Self::C => 0x0005ff13,
            Self::Left1 => 0x0005ff14,
            Self::Left2 => 0x0005ff15,
            Self::Mode => 0x0005ff16,
            Self::Right1 => 0x0005ff17,
            Self::Right2 => 0x0005ff18,
            Self::Select => 0x0005ff19,
            Self::Start => 0x0005ff1a,
            Self::ThumbLeft => 0x0005ff1b,
            Self::ThumbRight => 0x0005ff1c,
            Self::X => 0x0005ff1d,
            Self::Y => 0x0005ff1e,
            Self::Z => 0x0005ff1f,
            Self::Up => 0x00010090,
            Self::Down => 0x00010091,
            Self::Right => 0x00010092,
            Self::Left => 0x00010093,
        })
    }

    /// The kernel's code for the button (`BTN_*`).
    fn evdev_code(self) -> u32 {
        match self {
            Self::A => 0x130,
            Self::B => 0x131,
            Self::C => 0x132,
            Self::X => 0x133,
            Self::Y => 0x134,
            Self::Z => 0x135,
            Self::Left1 => 0x136,
            Self::Right1 => 0x137,
            Self::Left2 => 0x138,
            Self::Right2 => 0x139,
            Self::Select => 0x13a,
            Self::Start => 0x13b,
            Self::Mode => 0x13c,
            Self::ThumbLeft => 0x13d,
            Self::ThumbRight => 0x13e,
            Self::Up => 0x220,
            Self::Down => 0x221,
            Self::Left => 0x222,
            Self::Right => 0x223,
        }
    }
}

/// One button of one controller, or anything else on it that presses a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GamepadSource {
    pub(crate) gamepad: usize,
    pub(crate) control: u32,
}

/// What happens on the controllers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GamepadEvent {
    Pressed {
        source: GamepadSource,
        key: GamepadKey,
        device_type: FlutterKeyEventDeviceType,
    },
    Released {
        source: GamepadSource,
    },
    Disconnected {
        gamepad: usize,
    },
}

/// A key event for the engine.
#[derive(Clone, Copy, Debug)]
pub(crate) struct GamepadKeyEvent {
    pub(crate) key: GamepadKey,
    pub(crate) kind: FlutterKeyEventType,
    pub(crate) device_type: FlutterKeyEventDeviceType,
    pub(crate) synthesized: bool,
    /// The modifiers of the keyboard, which the framework takes from every
    /// key event.
    pub(crate) modifiers: Modifiers,
}

impl GamepadKeyEvent {
    fn new(
        key: GamepadKey,
        kind: FlutterKeyEventType,
        device_type: FlutterKeyEventDeviceType,
    ) -> Self {
        Self {
            key,
            kind,
            device_type,
            synthesized: false,
            modifiers: Modifiers::default(),
        }
    }

    fn synthesized(self) -> Self {
        Self {
            synthesized: true,
            ..self
        }
    }
}

impl From<GamepadKeyEvent> for FlutterKeyEvent {
    fn from(event: GamepadKeyEvent) -> Self {
        Self::new(
            FlutterEngine::get_current_time_duration(),
            event.kind,
            event.key.physical(),
            event.key.logical(),
            None,
            event.synthesized,
            event.device_type,
        )
    }
}

impl From<GamepadKeyEvent> for KeyAction {
    fn from(event: GamepadKeyEvent) -> Self {
        let modifiers: GtkKeyActionModifiers = event.modifiers.into();

        Self {
            toolkit: "gtk".to_string(),
            // There is no keysym for it: the logical key below says what it is.
            key_code: 0,
            // As for keys: see `SctkPhysicalKey::new`.
            scan_code: (event.key.evdev_code() + 8) as i32,
            modifiers: modifiers.0,
            specified_logical_key: event.key.logical().raw() as i64,
            unicode_scalar_values: 0,
            keymap: "linux".to_string(),
            _type: match event.kind {
                FlutterKeyEventType::Up => KeyActionType::Keyup,
                FlutterKeyEventType::Down | FlutterKeyEventType::Repeat => KeyActionType::Keydown,
            },
        }
    }
}

/// Which keys are pressed, on all controllers together: a key goes down with
/// the first button that presses it, and up with the last one.
///
/// Every key that the engine is told is down, it is told is up again: when
/// it is released, or when the app stops taking input ([`Self::release_all`])
/// or the controller is unplugged before that.
#[derive(Default)]
pub(crate) struct GamepadState {
    /// The buttons that are held, whether the engine knows or not.
    held: HashMap<GamepadSource, GamepadKey>,
    /// The keys that are down as far as the engine knows, and the kind of
    /// device that pressed them.
    down: HashMap<GamepadKey, FlutterKeyEventDeviceType>,
}

impl GamepadState {
    /// Returns what to tell the engine about `event`. Presses are only sent
    /// if there is a window that `takes_input`. A button held since before
    /// that is not sent when there is: it has to be pressed again.
    pub(crate) fn handle(
        &mut self,
        event: GamepadEvent,
        takes_input: bool,
    ) -> Vec<GamepadKeyEvent> {
        match event {
            GamepadEvent::Pressed {
                source,
                key,
                device_type,
            } => {
                let mut events = Vec::new();
                if self.held.get(&source).is_some_and(|&held| held != key) {
                    events.extend(self.release(source));
                }
                let was_held = self.is_held(key);
                self.held.insert(source, key);
                if takes_input && !was_held {
                    self.down.insert(key, device_type);
                    events.push(GamepadKeyEvent::new(
                        key,
                        FlutterKeyEventType::Down,
                        device_type,
                    ));
                }
                events
            }
            GamepadEvent::Released { source } => self.release(source).into_iter().collect(),
            GamepadEvent::Disconnected { gamepad } => {
                let sources: Vec<_> = self
                    .held
                    .keys()
                    .filter(|source| source.gamepad == gamepad)
                    .copied()
                    .collect();
                sources
                    .into_iter()
                    .filter_map(|source| self.release(source))
                    .map(GamepadKeyEvent::synthesized)
                    .collect()
            }
        }
    }

    /// Releases every key that is down, for when the window stops taking
    /// input. The buttons may still be held.
    pub(crate) fn release_all(&mut self) -> Vec<GamepadKeyEvent> {
        self.down
            .drain()
            .map(|(key, device_type)| {
                GamepadKeyEvent::new(key, FlutterKeyEventType::Up, device_type).synthesized()
            })
            .collect()
    }

    /// The event for `key` being held on, if it still is.
    pub(crate) fn repeat(&self, key: GamepadKey) -> Option<GamepadKeyEvent> {
        let &device_type = self.down.get(&key)?;
        Some(GamepadKeyEvent::new(
            key,
            FlutterKeyEventType::Repeat,
            device_type,
        ))
    }

    /// Forgets everything, for when controllers can not be read any longer.
    pub(crate) fn reset(&mut self) -> Vec<GamepadKeyEvent> {
        self.held.clear();
        self.release_all()
    }

    fn is_held(&self, key: GamepadKey) -> bool {
        self.held.values().any(|&held| held == key)
    }

    fn release(&mut self, source: GamepadSource) -> Option<GamepadKeyEvent> {
        let key = self.held.remove(&source)?;
        if self.is_held(key) {
            return None;
        }
        let device_type = self.down.remove(&key)?;
        Some(GamepadKeyEvent::new(
            key,
            FlutterKeyEventType::Up,
            device_type,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use FlutterKeyEventDeviceType::{DirectionalPad, Gamepad};
    use FlutterKeyEventType::{Down, Up};

    fn source(gamepad: usize, control: u32) -> GamepadSource {
        GamepadSource { gamepad, control }
    }

    fn press(source: GamepadSource, key: GamepadKey) -> GamepadEvent {
        GamepadEvent::Pressed {
            source,
            key,
            device_type: Gamepad,
        }
    }

    fn release(source: GamepadSource) -> GamepadEvent {
        GamepadEvent::Released { source }
    }

    /// The events without what most tests do not look at.
    fn summary(events: Vec<GamepadKeyEvent>) -> Vec<(GamepadKey, FlutterKeyEventType, bool)> {
        events
            .into_iter()
            .map(|event| (event.key, event.kind, event.synthesized))
            .collect()
    }

    #[test]
    fn button_goes_down_and_up() {
        let mut state = GamepadState::default();
        let a = source(0, 1);
        assert_eq!(
            summary(state.handle(press(a, GamepadKey::A), true)),
            [(GamepadKey::A, Down, false)]
        );
        assert_eq!(
            summary(state.handle(release(a), true)),
            [(GamepadKey::A, Up, false)]
        );
        assert!(state.release_all().is_empty());
    }

    #[test]
    fn release_has_the_device_type_of_the_press() {
        let mut state = GamepadState::default();
        let event = GamepadEvent::Pressed {
            source: source(0, 1),
            key: GamepadKey::Up,
            device_type: DirectionalPad,
        };
        assert_eq!(state.handle(event, true)[0].device_type, DirectionalPad);
        let events = state.handle(release(source(0, 1)), true);
        assert_eq!(events[0].device_type, DirectionalPad);
    }

    #[test]
    fn key_pressed_twice_is_down_until_the_last_release() {
        // Two controllers, or one that shows up as two devices.
        let mut state = GamepadState::default();
        let (first, second) = (source(0, 1), source(1, 1));
        assert_eq!(state.handle(press(first, GamepadKey::A), true).len(), 1);
        assert!(state.handle(press(second, GamepadKey::A), true).is_empty());
        assert!(state.handle(release(first), true).is_empty());
        assert_eq!(
            summary(state.handle(release(second), true)),
            [(GamepadKey::A, Up, false)]
        );
    }

    #[test]
    fn unfocused_window_gets_nothing() {
        let mut state = GamepadState::default();
        let a = source(0, 1);
        assert!(state.handle(press(a, GamepadKey::A), false).is_empty());
        assert!(state.handle(release(a), false).is_empty());
    }

    #[test]
    fn losing_focus_releases_once_and_the_button_has_to_be_pressed_again() {
        let mut state = GamepadState::default();
        let (a, other) = (source(0, 1), source(1, 1));
        state.handle(press(a, GamepadKey::A), true);
        assert_eq!(summary(state.release_all()), [(GamepadKey::A, Up, true)]);
        assert!(state.release_all().is_empty());

        // The focus is back, and the button still held.
        assert!(state.handle(press(other, GamepadKey::A), true).is_empty());
        assert!(state.handle(release(other), true).is_empty());
        assert!(state.handle(release(a), true).is_empty());

        assert_eq!(
            summary(state.handle(press(a, GamepadKey::A), true)),
            [(GamepadKey::A, Down, false)]
        );
    }

    #[test]
    fn release_arrives_while_presses_are_not_taken() {
        // A modal dialog opened while the button was held.
        let mut state = GamepadState::default();
        let a = source(0, 1);
        state.handle(press(a, GamepadKey::A), true);
        assert_eq!(
            summary(state.handle(release(a), false)),
            [(GamepadKey::A, Up, false)]
        );
    }

    #[test]
    fn key_repeats_only_while_it_is_down() {
        let mut state = GamepadState::default();
        assert!(state.repeat(GamepadKey::Up).is_none());
        state.handle(press(source(0, 1), GamepadKey::Up), true);
        let event = state.repeat(GamepadKey::Up).unwrap();
        assert_eq!(event.kind, FlutterKeyEventType::Repeat);
        // Still held, but not in this window.
        state.release_all();
        assert!(state.repeat(GamepadKey::Up).is_none());
    }

    #[test]
    fn unplugging_releases_the_keys_of_that_controller() {
        let mut state = GamepadState::default();
        state.handle(press(source(0, 1), GamepadKey::A), true);
        state.handle(press(source(1, 2), GamepadKey::B), true);
        assert_eq!(
            summary(state.handle(GamepadEvent::Disconnected { gamepad: 0 }, true)),
            [(GamepadKey::A, Up, true)]
        );
        assert_eq!(
            summary(state.handle(release(source(1, 2)), true)),
            [(GamepadKey::B, Up, false)]
        );
    }

    #[test]
    fn control_that_changes_its_key_releases_the_first() {
        let mut state = GamepadState::default();
        let stick = source(0, 1);
        state.handle(press(stick, GamepadKey::Left), true);
        assert_eq!(
            summary(state.handle(press(stick, GamepadKey::Up), true)),
            [(GamepadKey::Left, Up, false), (GamepadKey::Up, Down, false)]
        );
    }

    #[test]
    fn legacy_event_names_the_logical_key() {
        let event = GamepadKeyEvent::new(GamepadKey::A, Down, Gamepad);
        let action: KeyAction = event.into();
        assert_eq!(action.specified_logical_key, 0x00200000311);
        assert_eq!(action.scan_code, 0x138);
        assert_eq!(action.unicode_scalar_values, 0);
    }
}
