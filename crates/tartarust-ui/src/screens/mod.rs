mod calibration;
mod customize;
mod lighting;
mod macros;
mod pairing;
mod performance;
mod profiles;

use std::str::FromStr;

use gpui::{AnyView, App, AppContext, Context, Entity, Window};
use tartarust_ipc::{RemappedDevice, UnsavedPart};

use crate::model::AppState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Device {
    Tartarus,
    Naga,
    Dock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    Customize,
    Lighting,
    Calibration,
    Performance,
    Macros,
    Profiles,
    Pairing,
}

impl Device {
    pub const ALL: [Device; 3] = [Device::Tartarus, Device::Naga, Device::Dock];

    pub fn label(self) -> &'static str {
        match self {
            Device::Tartarus => "TARTARUS PRO",
            Device::Naga => "NAGA V3 PRO",
            Device::Dock => "MOUSE DOCK PRO",
        }
    }

    pub fn pages(self) -> &'static [Page] {
        match self {
            Device::Tartarus => &[
                Page::Customize,
                Page::Lighting,
                Page::Calibration,
                Page::Macros,
                Page::Profiles,
            ],
            Device::Naga => &[
                Page::Customize,
                Page::Lighting,
                Page::Performance,
                Page::Macros,
                Page::Profiles,
            ],
            Device::Dock => &[Page::Lighting, Page::Pairing],
        }
    }

    /// Whether a page of the device edits this.
    pub fn has(self, part: UnsavedPart) -> bool {
        match part {
            UnsavedPart::Keypad => self == Device::Tartarus,
            UnsavedPart::Naga | UnsavedPart::MouseSettings => self == Device::Naga,
            UnsavedPart::Dock => self == Device::Dock,
            UnsavedPart::Macros | UnsavedPart::General => self.remapped().is_some(),
        }
    }

    /// The dock has no controls, so it has no profiles either.
    pub fn remapped(self) -> Option<RemappedDevice> {
        match self {
            Device::Tartarus => Some(RemappedDevice::Tartarus),
            Device::Naga => Some(RemappedDevice::Naga),
            Device::Dock => None,
        }
    }
}

impl Page {
    pub fn label(self) -> &'static str {
        match self {
            Page::Customize => "CUSTOMIZE",
            Page::Lighting => "LIGHTING",
            Page::Calibration => "CALIBRATION",
            Page::Performance => "PERFORMANCE",
            Page::Macros => "MACROS",
            Page::Profiles => "PROFILES",
            Page::Pairing => "PAIRING",
        }
    }
}

/// A page of a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Place {
    pub device: Device,
    pub page: Page,
}

/// For the harness: `naga-lighting`.
impl FromStr for Place {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        let places = Device::ALL.into_iter().flat_map(|device| {
            let pages = device.pages().iter();
            pages.map(move |&page| Place { device, page })
        });
        places
            .into_iter()
            .find(|place| {
                let first_word = place.device.label().split(' ').next().unwrap_or_default();
                let device = match place.device {
                    Device::Dock => "dock",
                    Device::Tartarus | Device::Naga => first_word,
                };
                name.eq_ignore_ascii_case(&format!("{device}-{}", place.page.label()))
            })
            .ok_or(())
    }
}

impl Place {
    /// `None` for a page that the device does not have.
    pub fn create_view(
        self,
        store: Entity<AppState>,
        window: &mut Window,
        app_context: &mut App,
    ) -> Option<AnyView> {
        let remapped = self.device.remapped();
        Some(match self.page {
            Page::Customize => {
                let device = remapped?;
                let view = |context: &mut Context<_>| {
                    customize::Customize::new(store, device, window, context)
                };
                app_context.new(view).into()
            }
            Page::Lighting => {
                let view = |context: &mut Context<_>| {
                    lighting::Lighting::new(store, self.device, window, context)
                };
                app_context.new(view).into()
            }
            Page::Calibration => {
                let view = |context: &mut Context<_>| {
                    calibration::Calibration::new(store, window, context)
                };
                app_context.new(view).into()
            }
            Page::Performance => {
                let view = |context: &mut Context<_>| {
                    performance::Performance::new(store, window, context)
                };
                app_context.new(view).into()
            }
            Page::Macros => {
                let view = |context: &mut Context<_>| macros::Macros::new(store, window, context);
                app_context.new(view).into()
            }
            Page::Profiles => {
                let device = remapped?;
                let view =
                    |context: &mut Context<_>| profiles::Profiles::new(store, device, context);
                app_context.new(view).into()
            }
            Page::Pairing => {
                let view = |context: &mut Context<_>| pairing::PairingPage::new(store, context);
                app_context.new(view).into()
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_harness_finds_every_page() {
        for (name, device, page) in [
            ("tartarus-customize", Device::Tartarus, Page::Customize),
            ("naga-performance", Device::Naga, Page::Performance),
            ("dock-pairing", Device::Dock, Page::Pairing),
        ] {
            assert_eq!(name.parse(), Ok(Place { device, page }));
        }
        assert_eq!("dock-macros".parse::<Place>(), Err(()));
    }
}
