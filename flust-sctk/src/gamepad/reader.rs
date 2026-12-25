//! Reads the controllers, on a thread of its own: gilrs can wait for their
//! events, but does not say what it waits on, so the event loop can not.

use std::{collections::HashMap, io, thread, time::Duration};

use flust_engine::ffi::FlutterKeyEventDeviceType;
use gilrs::{ev::Code, Axis, Button, EventType, Gamepad, GilrsBuilder};
use smithay_client_toolkit::reexports::calloop::channel::{channel, Channel, Sender};
use tracing::{info, warn};

use super::{
    ignored::IgnoredGamepads,
    stick::{Stick, StickAxis},
    GamepadEvent, GamepadKey, GamepadSource,
};

/// How far a trigger is pulled, of 1, when it counts as pressed, and as
/// released again.
const TRIGGER_PRESSED: f32 = 0.5;
const TRIGGER_RELEASED: f32 = 0.4;

/// The left stick as a [`GamepadSource::control`]: it is one, with several
/// keys. Buttons have the kernel's codes, which are all smaller.
const LEFT_STICK: u32 = u32::MAX;

/// Starts reading the controllers, those that are connected and those that
/// will be. The channel closes if that stops working.
pub(crate) fn read_gamepads() -> io::Result<Channel<GamepadEvent>> {
    let (sender, receiver) = channel();
    let ignored = IgnoredGamepads::from_env();
    thread::Builder::new()
        .name("flust-gamepad".to_owned())
        .spawn(move || run(sender, ignored))?;
    Ok(receiver)
}

fn run(sender: Sender<GamepadEvent>, ignored: IgnoredGamepads) {
    let gilrs = GilrsBuilder::new()
        .set_axis_to_btn(TRIGGER_PRESSED, TRIGGER_RELEASED)
        .with_force_feedback(false)
        .build();
    let mut gilrs = match gilrs {
        Ok(gilrs) => gilrs,
        Err(err) => {
            warn!("gamepads can not be read: {err}");
            return;
        }
    };

    for (_, gamepad) in gilrs.gamepads() {
        log_connected(gamepad, &ignored);
    }

    let mut left_sticks = HashMap::new();
    loop {
        let Some(event) = gilrs.next_event_blocking(None) else {
            // Not an event of a controller that gilrs reads, or waiting
            // failed. Should it keep failing, this is not to keep a CPU busy.
            thread::sleep(Duration::from_millis(10));
            continue;
        };
        let gamepad = gilrs.gamepad(event.id);
        if event.event == EventType::Connected {
            log_connected(gamepad, &ignored);
        }
        if is_ignored(gamepad, &ignored) {
            continue;
        }
        if let Some(event) = gamepad_event(event.id.into(), event.event, &mut left_sticks) {
            if sender.send(event).is_err() {
                // The application is gone.
                return;
            }
        }
    }
}

fn is_ignored(gamepad: Gamepad, ignored: &IgnoredGamepads) -> bool {
    ignored.contains(
        gamepad.vendor_id().unwrap_or_default(),
        gamepad.product_id().unwrap_or_default(),
    )
}

fn log_connected(gamepad: Gamepad, ignored: &IgnoredGamepads) {
    let state = match is_ignored(gamepad, ignored) {
        true => "ignored",
        false => "connected",
    };
    info!(
        "gamepad {} {state}: {} ({:04x}:{:04x}, {:?})",
        gamepad.id(),
        gamepad.os_name(),
        gamepad.vendor_id().unwrap_or_default(),
        gamepad.product_id().unwrap_or_default(),
        gamepad.mapping_source(),
    );
}

/// Returns what the application has to know about `event`, if anything. A
/// stick sends events all the time while it moves, which are not to wake it
/// up unless its direction changes.
fn gamepad_event(
    gamepad: usize,
    event: EventType,
    left_sticks: &mut HashMap<usize, Stick>,
) -> Option<GamepadEvent> {
    let source = |code: Code| GamepadSource {
        gamepad,
        control: code.into_u32(),
    };
    match event {
        EventType::ButtonPressed(button, code) => {
            let (key, device_type) = button_key(button)?;
            Some(GamepadEvent::Pressed {
                source: source(code),
                key,
                device_type,
            })
        }
        EventType::ButtonReleased(_, code) => Some(GamepadEvent::Released {
            source: source(code),
        }),
        EventType::AxisChanged(axis, value, _) => {
            let axis = match axis {
                Axis::LeftStickX => StickAxis::X,
                Axis::LeftStickY => StickAxis::Y,
                _ => return None,
            };
            let direction = left_sticks.entry(gamepad).or_default().moved(axis, value)?;
            let source = GamepadSource {
                gamepad,
                control: LEFT_STICK,
            };
            Some(match direction {
                Some(key) => GamepadEvent::Pressed {
                    source,
                    key,
                    device_type: FlutterKeyEventDeviceType::Joystick,
                },
                None => GamepadEvent::Released { source },
            })
        }
        EventType::Disconnected => {
            left_sticks.remove(&gamepad);
            info!("gamepad {gamepad} disconnected");
            Some(GamepadEvent::Disconnected { gamepad })
        }
        _ => None,
    }
}

fn button_key(button: Button) -> Option<(GamepadKey, FlutterKeyEventDeviceType)> {
    let key = match button {
        Button::South => GamepadKey::A,
        Button::East => GamepadKey::B,
        Button::West => GamepadKey::X,
        Button::North => GamepadKey::Y,
        Button::C => GamepadKey::C,
        Button::Z => GamepadKey::Z,
        Button::LeftTrigger => GamepadKey::Left1,
        Button::RightTrigger => GamepadKey::Right1,
        Button::LeftTrigger2 => GamepadKey::Left2,
        Button::RightTrigger2 => GamepadKey::Right2,
        Button::Select => GamepadKey::Select,
        Button::Start => GamepadKey::Start,
        Button::Mode => GamepadKey::Mode,
        Button::LeftThumb => GamepadKey::ThumbLeft,
        Button::RightThumb => GamepadKey::ThumbRight,
        Button::DPadUp => GamepadKey::Up,
        Button::DPadDown => GamepadKey::Down,
        Button::DPadLeft => GamepadKey::Left,
        Button::DPadRight => GamepadKey::Right,
        Button::Unknown => return None,
    };
    let device_type = match key.is_direction() {
        true => FlutterKeyEventDeviceType::DirectionalPad,
        false => FlutterKeyEventDeviceType::Gamepad,
    };
    Some((key, device_type))
}
