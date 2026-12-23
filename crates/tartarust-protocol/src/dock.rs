//! Pairing with the Mouse Dock Pro. The commands come from a capture of Synapse 4 with firmware 2.02,
//! except [`unpair`], which is from OpenRazer.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

use crate::mouse_link::{Address, NAGA_DONGLE_PRODUCT_ID, command};
use crate::report::RazerReport;

/// The USB product of a mouse. The dock names mice by it, so it cannot tell two of a kind apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MouseProduct(u16);

impl MouseProduct {
    pub const NAGA_V3_PRO: MouseProduct = MouseProduct(NAGA_DONGLE_PRODUCT_ID);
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

    pub(crate) fn from_bytes(bytes: [u8; 2]) -> Self {
        MouseProduct(u16::from_be_bytes(bytes))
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
    command(Address::Dock, 0x00, 0xBF, 0x50, &[])
}

/// The number of slots, and for each whether its mouse is linked, and the product.
pub fn parse_slots(answer: &RazerReport) -> Vec<Option<PairedMouse>> {
    let slot_count = usize::from(answer.arguments[0]);
    let (slots, _) = answer.arguments[1..].as_chunks::<3>();
    slots
        .iter()
        .take(slot_count)
        .map(|slot| PairedMouse {
            product: MouseProduct::from_bytes([slot[1], slot[2]]),
            is_linked: slot[0] == 1,
        })
        .map(|mouse| Some(mouse).filter(|mouse| mouse.product != MouseProduct::NONE))
        .collect()
}

/// The dock answers with [`crate::mouse_link::Notice::MouseFound`] up to ten seconds later. Synapse
/// sends this and [`pair`] to the first mouse, also while nothing is paired.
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn a_product_reads_back_as_it_is_written() {
        let naga = MouseProduct::NAGA_V3_PRO;
        assert_eq!(naga.to_string(), "00e8");
        assert_eq!("00E8".parse(), Ok(naga));
        assert!("mouse".parse::<MouseProduct>().is_err());
    }
}
