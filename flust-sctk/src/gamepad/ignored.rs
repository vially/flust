//! The controllers that are left alone. Steam presents a controller of its
//! own to games in place of the one the user holds, and asks them to ignore
//! that one with a variable of SDL's, which other launchers use as well.

use std::{collections::HashSet, env, fs};

use tracing::warn;

/// The devices to ignore, and those to ignore all others for. A list of
/// `0xVVVV/0xPPPP` (vendor and product), separated by commas, or `@` and the
/// path of a file with one.
const IGNORE_DEVICES: &str = "SDL_GAMECONTROLLER_IGNORE_DEVICES";
const IGNORE_DEVICES_EXCEPT: &str = "SDL_GAMECONTROLLER_IGNORE_DEVICES_EXCEPT";

/// The vendor and product of a controller.
type DeviceId = (u16, u16);

/// The controller that Steam presents. The lists are not about it.
const STEAM_VIRTUAL_GAMEPAD: DeviceId = (0x28de, 0x11ff);

#[derive(Debug, Default)]
pub(super) struct IgnoredGamepads {
    ignored: HashSet<DeviceId>,
    /// If there are any, only these are not ignored.
    except: HashSet<DeviceId>,
}

impl IgnoredGamepads {
    pub(super) fn from_env() -> Self {
        Self {
            ignored: devices_from_env(IGNORE_DEVICES),
            except: devices_from_env(IGNORE_DEVICES_EXCEPT),
        }
    }

    pub(super) fn contains(&self, vendor: u16, product: u16) -> bool {
        let device = (vendor, product);
        if device == STEAM_VIRTUAL_GAMEPAD {
            false
        } else if self.except.is_empty() {
            self.ignored.contains(&device)
        } else {
            !self.except.contains(&device)
        }
    }
}

fn devices_from_env(variable: &str) -> HashSet<DeviceId> {
    let Ok(value) = env::var(variable) else {
        return HashSet::new();
    };
    match value.strip_prefix('@') {
        Some(path) => match fs::read_to_string(path) {
            Ok(list) => parse_devices(&list),
            Err(err) => {
                warn!("{variable}: {path} can not be read: {err}");
                HashSet::new()
            }
        },
        None => parse_devices(&value),
    }
}

/// Entries that are not valid are left out. SDL reads on to the next number
/// instead, and pairs up the wrong ones from there on.
fn parse_devices(list: &str) -> HashSet<DeviceId> {
    list.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let device = parse_device(entry);
            if device.is_none() {
                warn!("not a game controller to ignore: {entry:?}");
            }
            device
        })
        .collect()
}

fn parse_device(entry: &str) -> Option<DeviceId> {
    let (vendor, product) = entry.split_once('/')?;
    let id = |number: &str| u16::from_str_radix(number.strip_prefix("0x")?, 16).ok();
    Some((id(vendor)?, id(product)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const XBOX_360: DeviceId = (0x045e, 0x028e);
    const DUALSENSE: DeviceId = (0x054c, 0x0ce6);

    fn ignored_gamepads(ignored: &str, except: &str) -> IgnoredGamepads {
        IgnoredGamepads {
            ignored: parse_devices(ignored),
            except: parse_devices(except),
        }
    }

    fn ignores(ignored: &IgnoredGamepads, (vendor, product): DeviceId) -> bool {
        ignored.contains(vendor, product)
    }

    #[test]
    fn reads_a_list() {
        assert_eq!(
            parse_devices("0x045e/0x028e,0x054C/0x0CE6"),
            HashSet::from([XBOX_360, DUALSENSE])
        );
        // As a file may have it.
        assert_eq!(
            parse_devices("0x045e/0x028e,\n0x54c/0xce6,\n"),
            HashSet::from([XBOX_360, DUALSENSE])
        );
        assert_eq!(parse_devices(""), HashSet::new());
    }

    #[test]
    fn leaves_out_only_the_entries_that_are_not_valid() {
        for entry in [
            "0x045e",
            "0x045e/",
            "/0x028e",
            "045e/028e",
            "0x045e/0x",
            "0x045e/0xpad",
            "0x1045e/0x028e",
            "0x045e/0x028e/0x0110",
            "gamepad",
        ] {
            assert_eq!(
                parse_devices(&format!("{entry},0x054c/0x0ce6")),
                HashSet::from([DUALSENSE]),
                "{entry}"
            );
        }
    }

    #[test]
    fn ignores_nothing_without_lists() {
        assert!(!ignores(&IgnoredGamepads::default(), XBOX_360));
    }

    #[test]
    fn ignores_what_is_listed() {
        let ignored = ignored_gamepads("0x045e/0x028e", "");
        assert!(ignores(&ignored, XBOX_360));
        assert!(!ignores(&ignored, DUALSENSE));
    }

    #[test]
    fn exceptions_replace_the_list() {
        let ignored = ignored_gamepads("0x045e/0x028e", "0x045e/0x028e");
        assert!(!ignores(&ignored, XBOX_360));
        assert!(ignores(&ignored, DUALSENSE));
    }

    #[test]
    fn never_ignores_the_one_of_steam() {
        for ignored in [
            ignored_gamepads("0x28de/0x11ff", ""),
            ignored_gamepads("", "0x045e/0x028e"),
        ] {
            assert!(!ignores(&ignored, STEAM_VIRTUAL_GAMEPAD));
        }
    }
}
