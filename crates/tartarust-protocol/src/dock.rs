//! The Mouse Dock Pro. It passes on the commands for the mice that are paired to it, so the top three
//! bits of a transaction id are an address. The commands come from captures of Synapse 4 with firmware
//! 2.02, except [`unpair`], which is from OpenRazer.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::lighting::{NOSTORE, ZERO_LED};
use crate::report::RazerReport;

pub const PRODUCT_ID: u16 = 0x00A4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Address {
    Dock = 0xE0,
    /// Synapse sends the commands for pairing here, also while nothing is paired.
    FirstMouse = 0x00,
    SecondMouse = 0x20,
}

const SLOTS: u8 = 0xBF;
const LIGHT_CLASS: u8 = 0x0F;
const EFFECT: u8 = 0x02;
const BRIGHTNESS: u8 = 0x04;
const READ: u8 = 0x80;

/// The light is written to `ZERO_LED`, but can only be read here.
const LIGHT_ZONE: u8 = 0x0F;

fn command(address: Address, class: u8, id: u8, size: u8, arguments: &[u8]) -> RazerReport {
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
pub fn get_firmware_version() -> RazerReport {
    command(Address::Dock, 0x00, 0x87, 0x04, &[])
}

/// Makes an effect of the keypad one for the dock. Of those it knows none, static, breathing, spectrum
/// and wave.
pub fn set_effect(mut keypad_effect: RazerReport) -> RazerReport {
    keypad_effect.transaction_id = Address::Dock as u8;
    keypad_effect.arguments[1] = ZERO_LED;
    keypad_effect.update_crc();
    keypad_effect
}

pub fn set_brightness(level: u8) -> RazerReport {
    let arguments = [NOSTORE, ZERO_LED, level];
    command(Address::Dock, LIGHT_CLASS, BRIGHTNESS, 0x03, &arguments)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LightSetting {
    Effect,
    Brightness,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Store {
    /// What the dock shows. The driver writes nothing else.
    Live = NOSTORE,
    /// What it shows after it was plugged in.
    Stored = 0x01,
}

pub fn get_light(setting: LightSetting, store: Store) -> RazerReport {
    let (id, size) = match setting {
        LightSetting::Effect => (EFFECT, 0x0C),
        LightSetting::Brightness => (BRIGHTNESS, 0x03),
    };
    let arguments = [store as u8, LIGHT_ZONE];
    command(Address::Dock, LIGHT_CLASS, READ | id, size, &arguments)
}

/// Whether two answers to [`get_light`] tell the same light.
pub fn is_same_light(first: &RazerReport, second: &RazerReport) -> bool {
    first.arguments[2..] == second.arguments[2..]
}

/// Makes the dock show the light that it answered to [`get_light`].
pub fn show_light(answer: &RazerReport) -> RazerReport {
    let mut arguments = answer.arguments;
    arguments[..2].copy_from_slice(&[NOSTORE, ZERO_LED]);
    let id = answer.command_id & !READ;
    command(Address::Dock, LIGHT_CLASS, id, answer.data_size, &arguments)
}

/// Asks the mouse in the first slot, which has to be linked.
pub fn get_charging() -> RazerReport {
    command(Address::FirstMouse, 0x07, 0x84, 0x02, &[])
}

pub fn parse_charging(answer: &RazerReport) -> bool {
    answer.arguments[1] == 1
}

/// The USB product of a mouse. The dock names mice by it, so it cannot tell two of a kind apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MouseProduct(u16);

impl MouseProduct {
    const NAGA_V3_PRO: MouseProduct = MouseProduct(0x00E8);
    const NONE: MouseProduct = MouseProduct(0xFFFF);
}

/// The number, because that is what every mouse has.
impl fmt::Display for MouseProduct {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:04x}", self.0)
    }
}

impl MouseProduct {
    pub fn name(self) -> &'static str {
        match self {
            MouseProduct::NAGA_V3_PRO => "Naga V3 Pro",
            _ => "a Razer mouse",
        }
    }
}

impl FromStr for MouseProduct {
    type Err = std::num::ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        u16::from_str_radix(text, 16).map(MouseProduct)
    }
}

impl Serialize for MouseProduct {
    fn serialize<Target: Serializer>(&self, target: Target) -> Result<Target::Ok, Target::Error> {
        target.collect_str(self)
    }
}

impl<'text> Deserialize<'text> for MouseProduct {
    fn deserialize<Source: Deserializer<'text>>(source: Source) -> Result<Self, Source::Error> {
        let text = String::deserialize(source)?;
        text.parse().map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedMouse {
    pub product: MouseProduct,
    /// It is awake and in reach.
    pub is_linked: bool,
}

pub fn get_slots() -> RazerReport {
    command(Address::Dock, 0x00, SLOTS, 0x50, &[])
}

/// The number of slots, and for each whether its mouse is linked, and the product.
pub fn parse_slots(answer: &RazerReport) -> Vec<Option<PairedMouse>> {
    let slot_count = usize::from(answer.arguments[0]);
    let (slots, _) = answer.arguments[1..].as_chunks::<3>();
    slots
        .iter()
        .take(slot_count)
        .map(|slot| PairedMouse {
            product: MouseProduct(u16::from_be_bytes([slot[1], slot[2]])),
            is_linked: slot[0] == 1,
        })
        .map(|mouse| Some(mouse).filter(|mouse| mouse.product != MouseProduct::NONE))
        .collect()
}

/// The dock answers with [`Notice::MouseFound`] up to ten seconds later.
pub fn search_mouse() -> RazerReport {
    command(Address::FirstMouse, 0x00, 0x46, 0x01, &[0x01])
}

pub fn pair(mouse: MouseProduct) -> RazerReport {
    let [high, low] = mouse.0.to_be_bytes();
    command(Address::FirstMouse, 0x00, 0x41, 0x03, &[0x01, high, low])
}

pub fn unpair(mouse: MouseProduct) -> RazerReport {
    command(
        Address::SecondMouse,
        0x00,
        0x42,
        0x02,
        &mouse.0.to_be_bytes(),
    )
}

/// What the dock tells without being asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// A mouse has woken, gone to sleep, or was switched off.
    LinkChanged,
    /// While a mouse charges, the dock shows its charge. After that it shows its stored light.
    ChargingEnded,
    MouseFound(MouseProduct),
    Paired,
}

impl Notice {
    /// Reads an input report of interface 1.
    pub fn decode(report: &[u8]) -> Option<Self> {
        match report {
            [0x05, 0x09, ..] => Some(Notice::LinkChanged),
            [0x05, 0x0C, 0x00, ..] => Some(Notice::ChargingEnded),
            [0x05, 0x36, 0x02, ..] => Some(Notice::Paired),
            [0x05, 0x37, 0x02, count, high, low, ..] if *count > 0 => {
                let product = MouseProduct(u16::from_be_bytes([*high, *low]));
                Some(Notice::MouseFound(product))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device;
    use crate::lighting::{self, Rgb};

    fn parts(report: &RazerReport) -> (u8, u8, u8, u8, &[u8]) {
        (
            report.transaction_id,
            report.command_class,
            report.command_id,
            report.data_size,
            &report.arguments[..usize::from(report.data_size)],
        )
    }

    fn answer(request: RazerReport, arguments: &[u8]) -> RazerReport {
        let mut answer = request;
        answer.arguments[..arguments.len()].copy_from_slice(arguments);
        answer
    }

    /// From the captures `03-dock-first-contact` and `05-dock-pairing`.
    #[test]
    fn the_commands_are_the_captured_ones() {
        let naga = MouseProduct::NAGA_V3_PRO;
        assert_eq!(parts(&search_mouse()), (0x00, 0x00, 0x46, 1, &[1][..]));
        assert_eq!(parts(&pair(naga)), (0x00, 0x00, 0x41, 3, &[1, 0, 0xE8][..]));
        assert_eq!(parts(&unpair(naga)), (0x20, 0x00, 0x42, 2, &[0, 0xE8][..]));

        let firmware = answer(get_firmware_version(), &[2, 1, 0, 0]);
        let version = device::parse_firmware_version(&firmware);
        assert_eq!(version.to_string(), "v2.01");
    }

    #[test]
    fn slots_are_read_from_the_captured_answers() {
        let slots = |arguments: &[u8]| parse_slots(&answer(get_slots(), arguments));
        let naga = |is_linked| {
            Some(PairedMouse {
                product: MouseProduct::NAGA_V3_PRO,
                is_linked,
            })
        };
        assert_eq!(slots(&[2, 0, 0xFF, 0xFF, 0, 0xFF, 0xFF]), [None, None]);
        assert_eq!(slots(&[2, 0, 0, 0xE8, 0, 0xFF, 0xFF]), [naga(false), None]);
        assert_eq!(slots(&[2, 1, 0, 0xE8, 0, 0xFF, 0xFF]), [naga(true), None]);
    }

    #[test]
    fn notices_are_read_from_the_captured_reports() {
        let notice = |bytes: &[u8]| {
            let mut report = [0; 16];
            report[..bytes.len()].copy_from_slice(bytes);
            Notice::decode(&report)
        };
        let naga = MouseProduct::NAGA_V3_PRO;
        assert_eq!(notice(&[5, 0x37, 1]), None, "the search has begun");
        assert_eq!(
            notice(&[5, 0x37, 2, 1, 0, 0xE8]),
            Some(Notice::MouseFound(naga))
        );
        assert_eq!(notice(&[5, 0x36, 1]), None, "the pairing has begun");
        assert_eq!(notice(&[5, 0x36, 2]), Some(Notice::Paired));
        assert_eq!(notice(&[5, 9, 2, 1]), Some(Notice::LinkChanged));
        assert_eq!(notice(&[5, 0x0C, 1]), None, "it charges");
        assert_eq!(notice(&[5, 0x0C, 0]), Some(Notice::ChargingEnded));
        assert_eq!(notice(&[5, 2, 3, 0x20, 3, 0x20]), None, "the DPI");
        assert_eq!(notice(&[4, 9]), None, "buttons of the mouse");
        assert_eq!(Notice::decode(&[]), None);
    }

    /// The stored light is the user's. Only they may change it.
    #[test]
    fn no_light_command_changes_what_is_stored() {
        let color = Rgb::new(1, 2, 3);
        let stored_effect = answer(
            get_light(LightSetting::Effect, Store::Stored),
            &[1, 0x0F, 3, 1, 0x28, 1, 9, 9, 9, 9, 9, 9],
        );
        let stored_brightness = answer(
            get_light(LightSetting::Brightness, Store::Stored),
            &[1, 0x0F, 0x80],
        );
        let commands = [
            set_effect(lighting::effect_none()),
            set_effect(lighting::effect_static(color)),
            set_effect(lighting::effect_spectrum()),
            set_effect(lighting::effect_wave(lighting::WaveDirection::Left)),
            set_effect(lighting::effect_breathing_random()),
            set_effect(lighting::effect_breathing_single(color)),
            set_effect(lighting::effect_breathing_dual(color, color)),
            set_brightness(7),
            show_light(&stored_effect),
            show_light(&stored_brightness),
        ];
        for command in &commands {
            let (address, class, id, _, arguments) = parts(command);
            assert_eq!((address, class), (0xE0, LIGHT_CLASS));
            assert!([EFFECT, BRIGHTNESS].contains(&id));
            assert_eq!(arguments[..2], [NOSTORE, ZERO_LED], "{command:?}");
            assert!(command.verify_crc());
        }

        let [.., effect, brightness] = &commands;
        assert_eq!(
            parts(effect).4,
            [0, 0, 3, 1, 0x28, 1, 9, 9, 9, 9, 9, 9],
            "with its colours and speed"
        );
        assert_eq!(parts(brightness).4, [0, 0, 0x80]);
    }

    #[test]
    fn a_product_reads_back_as_it_is_written() {
        let naga = MouseProduct::NAGA_V3_PRO;
        assert_eq!(naga.to_string(), "00e8");
        assert_eq!("00E8".parse(), Ok(naga));
        assert!("mouse".parse::<MouseProduct>().is_err());
    }
}
