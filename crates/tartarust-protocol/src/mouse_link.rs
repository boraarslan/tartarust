//! What the cable and the dongle of the mouse and the Mouse Dock Pro have in common. The dock passes
//! on the commands for the mice that are paired to it, so the top three bits of a transaction id are
//! an address. Recorded from Synapse 4 and checked on the devices, see
//! `docs/research/12-naga-v3-pro-handshake.md`.

use crate::lighting::{NOSTORE, ZERO_LED};
use crate::naga::SidePlate;
use crate::report::RazerReport;
use crate::stored::ScrollMode;

pub const NAGA_CABLE_PRODUCT_ID: u16 = 0x00E7;
pub const NAGA_DONGLE_PRODUCT_ID: u16 = 0x00E8;
pub const DOCK_PRODUCT_ID: u16 = 0x00A4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Address {
    Dock = 0xE0,
    /// Also the mouse on its cable or dongle.
    FirstMouse = 0x00,
    SecondMouse = 0x20,
}

pub(crate) const READ: u8 = 0x80;
const LIGHT_CLASS: u8 = 0x0F;
const EFFECT: u8 = 0x02;
const BRIGHTNESS: u8 = 0x04;

pub(crate) fn command(
    address: Address,
    class: u8,
    id: u8,
    size: u8,
    arguments: &[u8],
) -> RazerReport {
    let mut report = RazerReport::new();
    report.transaction_id = address as u8;
    report.command_class = class;
    report.command_id = id;
    report.data_size = size;
    report.arguments[..arguments.len()].copy_from_slice(arguments);
    report.update_crc();
    report
}

/// The answer reads like the one of the keypad.
pub fn get_firmware_version(address: Address) -> RazerReport {
    command(address, 0x00, 0x87, 0x04, &[])
}

/// The first argument of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Store {
    /// What the device does now, until it sleeps or loses its power.
    Live = NOSTORE,
    /// What it does after that. Only `stored.rs` writes it, for a save of the user.
    Stored = 0x01,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightSetting {
    Effect,
    Brightness,
}

/// A part of a device that has a light of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LightZone {
    address: Address,
    /// Where the light can be read.
    read_at: u8,
    write_to: u8,
}

/// The dock is read and written under different numbers.
pub const DOCK_ZONES: [LightZone; 1] = [LightZone {
    address: Address::Dock,
    read_at: 0x0F,
    write_to: ZERO_LED,
}];

/// The wheel, the logo and the side plate.
pub fn mouse_zones(address: Address) -> [LightZone; 3] {
    [0x01, 0x04, 0x05].map(|zone| LightZone {
        address,
        read_at: zone,
        write_to: zone,
    })
}

/// Makes an effect of the keypad one for all zones of another device. The mouse knows all but
/// starlight, and the dock also not reactive.
pub fn set_effect(address: Address, mut keypad_effect: RazerReport) -> RazerReport {
    keypad_effect.transaction_id = address as u8;
    keypad_effect.arguments[1] = ZERO_LED;
    keypad_effect.update_crc();
    keypad_effect
}

/// For all zones.
pub fn set_brightness(address: Address, level: u8) -> RazerReport {
    let arguments = [NOSTORE, ZERO_LED, level];
    command(address, LIGHT_CLASS, BRIGHTNESS, 0x03, &arguments)
}

pub fn get_light(zone: LightZone, setting: LightSetting, store: Store) -> RazerReport {
    let (id, size) = match setting {
        LightSetting::Effect => (EFFECT, 0x0C),
        LightSetting::Brightness => (BRIGHTNESS, 0x03),
    };
    let arguments = [store as u8, zone.read_at];
    command(zone.address, LIGHT_CLASS, READ | id, size, &arguments)
}

/// Whether two answers to [`get_light`] tell the same light.
pub fn is_same_light(first: &RazerReport, second: &RazerReport) -> bool {
    first.arguments[2..] == second.arguments[2..]
}

/// Makes the zone show the light that it answered to [`get_light`].
pub fn show_light(zone: LightZone, answer: &RazerReport) -> RazerReport {
    let mut arguments = answer.arguments;
    arguments[..2].copy_from_slice(&[NOSTORE, zone.write_to]);
    let id = answer.command_id & !READ;
    command(zone.address, LIGHT_CLASS, id, answer.data_size, &arguments)
}

/// Whether the mouse charges, which it and the dock show as a colour.
pub fn get_charging(address: Address) -> RazerReport {
    command(address, 0x07, 0x84, 0x02, &[])
}

pub fn parse_charging(answer: &RazerReport) -> bool {
    answer.arguments[1] == 1
}

/// What a device tells without being asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// The mouse has woken, was switched on, or has come into reach. Its live settings are gone.
    LinkUp,
    LinkDown,
    SidePlate(SidePlate),
    Battery,
    Charging(bool),
    /// The user has pressed a DPI button of the mouse.
    Dpi(u16),
    /// The user has pressed the scroll mode button, and the mouse has stored it.
    ScrollMode(ScrollMode),
    /// The dock has found a mouse to pair.
    MouseFound(crate::dock::MouseProduct),
    Paired,
}

impl Notice {
    /// Reads an input report of interface 1.
    pub fn decode(report: &[u8]) -> Option<Self> {
        Some(match report {
            [0x05, 0x02, high, low, ..] => Notice::Dpi(u16::from_be_bytes([*high, *low])),
            [0x05, 0x09, 0x02, ..] => Notice::LinkDown,
            [0x05, 0x09, 0x03, ..] => Notice::LinkUp,
            [0x05, 0x0C, charging, ..] => Notice::Charging(*charging == 1),
            [0x05, 0x0E, plate, ..] => Notice::SidePlate(SidePlate::from_byte(*plate)?),
            [0x05, 0x31, ..] => Notice::Battery,
            [0x05, 0x39, mode, ..] => Notice::ScrollMode(ScrollMode::from_byte(*mode)?),
            [0x05, 0x36, 0x02, ..] => Notice::Paired,
            [0x05, 0x37, 0x02, count, high, low, ..] if *count > 0 => {
                Notice::MouseFound(crate::dock::MouseProduct::from_bytes([*high, *low]))
            }
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device;
    use crate::lighting::{self, Rgb};

    fn answer(request: RazerReport, arguments: &[u8]) -> RazerReport {
        let mut answer = request;
        answer.arguments[..arguments.len()].copy_from_slice(arguments);
        answer
    }

    /// From the captures of the dongle, the dock and a pairing.
    #[test]
    fn notices_are_read_from_the_captured_reports() {
        let notice = |bytes: &[u8]| {
            let mut report = [0; 16];
            report[..bytes.len()].copy_from_slice(bytes);
            Notice::decode(&report)
        };
        assert_eq!(notice(&[5, 0x37, 1]), None, "the search has begun");
        let naga = "00e8".parse().unwrap();
        assert_eq!(
            notice(&[5, 0x37, 2, 1, 0, 0xE8]),
            Some(Notice::MouseFound(naga))
        );
        assert_eq!(notice(&[5, 0x36, 1]), None, "the pairing has begun");
        assert_eq!(notice(&[5, 0x36, 2]), Some(Notice::Paired));
        assert_eq!(notice(&[5, 9, 2, 1]), Some(Notice::LinkDown));
        assert_eq!(notice(&[5, 9, 3, 1]), Some(Notice::LinkUp));
        assert_eq!(notice(&[5, 0x0C, 1]), Some(Notice::Charging(true)));
        assert_eq!(notice(&[5, 0x0C, 0]), Some(Notice::Charging(false)));
        assert_eq!(
            notice(&[5, 0x0E, 4]),
            Some(Notice::SidePlate(SidePlate::Six))
        );
        assert_eq!(notice(&[5, 0x31, 0xFF, 0, 0, 1]), Some(Notice::Battery));
        assert_eq!(notice(&[5, 2, 3, 0x20, 3, 0x20]), Some(Notice::Dpi(800)));
        assert_eq!(
            notice(&[5, 0x39, 1]),
            Some(Notice::ScrollMode(ScrollMode::FreeSpin))
        );
        assert_eq!(notice(&[4, 9]), None, "buttons in driver mode");
        assert_eq!(Notice::decode(&[]), None);
    }

    #[test]
    fn the_firmware_is_read_as_on_the_keypad() {
        let request = get_firmware_version(Address::FirstMouse);
        let version = device::parse_firmware_version(&answer(request, &[2, 1, 0, 0]));
        assert_eq!(version.to_string(), "v2.01");
    }

    /// The stored light is the user's. Only they may change it.
    #[test]
    fn no_light_command_changes_what_is_stored() {
        let color = Rgb::new(1, 2, 3);
        for (address, zones) in [
            (Address::Dock, &DOCK_ZONES[..]),
            (Address::SecondMouse, &mouse_zones(Address::SecondMouse)[..]),
        ] {
            let effects = [
                lighting::effect_none(),
                lighting::effect_static(color),
                lighting::effect_spectrum(),
                lighting::effect_wave(lighting::WaveDirection::Left),
                lighting::effect_reactive(2, color),
                lighting::effect_breathing_random(),
                lighting::effect_breathing_single(color),
                lighting::effect_breathing_dual(color, color),
            ];
            let mut commands = effects.map(|effect| set_effect(address, effect)).to_vec();
            commands.push(set_brightness(address, 7));
            for zone in zones {
                let request = get_light(*zone, LightSetting::Effect, Store::Stored);
                let stored = [1, zone.read_at, 3, 1, 0x28, 1, 9, 9, 9, 9, 9, 9];
                let shown = show_light(*zone, &answer(request, &stored));
                assert_eq!(
                    shown.arguments[1..12],
                    [&[zone.write_to], &stored[2..]].concat()
                );
                commands.push(shown);
                let request = get_light(*zone, LightSetting::Brightness, Store::Stored);
                commands.push(show_light(
                    *zone,
                    &answer(request, &[1, zone.read_at, 0x80]),
                ));
            }
            for command in commands {
                assert_eq!(command.transaction_id, address as u8);
                assert_eq!(command.command_class, LIGHT_CLASS);
                assert!([EFFECT, BRIGHTNESS].contains(&command.command_id));
                assert_eq!(command.arguments[0], Store::Live as u8, "{command:?}");
                assert!(command.verify_crc());
            }
        }
    }
}
