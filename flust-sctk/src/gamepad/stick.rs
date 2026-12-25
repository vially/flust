//! The left stick as a D-pad.

use super::GamepadKey;

/// How far the stick is pushed, of 1, when it counts as a direction, and
/// when it does not any longer.
const PRESSED: f32 = 0.5;
const RELEASED: f32 = 0.35;

/// How much further the stick has to be pushed along the other axis to
/// change its direction. Without it, the direction flickers on a diagonal.
const TURN_RATIO: f32 = 1.25;

#[derive(Clone, Copy, Debug)]
pub(super) enum StickAxis {
    /// Right is positive.
    X,
    /// Up is positive.
    Y,
}

/// Turns the position of a stick into the one direction it is pushed in.
#[derive(Default)]
pub(super) struct Stick {
    x: f32,
    y: f32,
    direction: Option<GamepadKey>,
}

impl Stick {
    /// Returns the stick's direction, or that it has none, if it changed.
    pub(super) fn moved(&mut self, axis: StickAxis, value: f32) -> Option<Option<GamepadKey>> {
        match axis {
            StickAxis::X => self.x = value,
            StickAxis::Y => self.y = value,
        }
        let direction = self.find_direction();
        if direction == self.direction {
            return None;
        }
        self.direction = direction;
        Some(direction)
    }

    fn find_direction(&self) -> Option<GamepadKey> {
        let (x, y) = (self.x, self.y);
        if let Some(direction) = self.direction {
            let (along, across) = match direction {
                GamepadKey::Left => (-x, y),
                GamepadKey::Right => (x, y),
                GamepadKey::Down => (-y, x),
                _ => (y, x),
            };
            if along >= RELEASED && across.abs() <= along * TURN_RATIO {
                return Some(direction);
            }
        }
        if x.abs().max(y.abs()) < PRESSED {
            return None;
        }
        Some(match x.abs() > y.abs() {
            true if x > 0.0 => GamepadKey::Right,
            true => GamepadKey::Left,
            false if y > 0.0 => GamepadKey::Up,
            false => GamepadKey::Down,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use StickAxis::{X, Y};

    #[test]
    fn each_way_is_its_direction() {
        for (axis, value, key) in [
            (X, 1.0, GamepadKey::Right),
            (X, -1.0, GamepadKey::Left),
            (Y, 1.0, GamepadKey::Up),
            (Y, -1.0, GamepadKey::Down),
        ] {
            let mut stick = Stick::default();
            assert_eq!(stick.moved(axis, value), Some(Some(key)));
            assert_eq!(stick.moved(axis, 0.0), Some(None));
        }
    }

    #[test]
    fn is_let_go_later_than_it_is_pressed() {
        let mut stick = Stick::default();
        assert_eq!(stick.moved(X, 0.45), None);
        assert_eq!(stick.moved(X, 0.55), Some(Some(GamepadKey::Right)));
        assert_eq!(stick.moved(X, 0.4), None);
        assert_eq!(stick.moved(X, 0.3), Some(None));
        assert_eq!(stick.moved(X, 0.45), None);
    }

    #[test]
    fn keeps_its_direction_on_a_diagonal() {
        let mut stick = Stick::default();
        assert_eq!(stick.moved(X, 0.7), Some(Some(GamepadKey::Right)));
        assert_eq!(stick.moved(Y, 0.7), None);
        assert_eq!(stick.moved(Y, 0.75), None);
        assert_eq!(stick.moved(Y, 0.95), Some(Some(GamepadKey::Up)));
        assert_eq!(stick.moved(X, 0.95), None);
    }

    #[test]
    fn turns_around_without_a_stop_in_the_middle() {
        let mut stick = Stick::default();
        stick.moved(X, 1.0);
        assert_eq!(stick.moved(X, -1.0), Some(Some(GamepadKey::Left)));
    }
}
