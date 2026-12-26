//! The light of a device that has stored one itself. The driver shows another one while the user wants
//! it. Only a save changes the stored one, and only that of the mouse.

use tartarust_hid::{ControlNode, HidError, MouseControl};
use tartarust_ipc::config::LiveLight;
use tartarust_protocol::RazerReport;
use tartarust_protocol::device::parse_brightness;
use tartarust_protocol::mouse_link::{self, Address, LightSetting, LightZone, Store};
use tartarust_protocol::stored::store_light;

use crate::device::{effect_of, effect_reports};

/// What a device should show.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WantedLight {
    pub light: LiveLight,
    /// Counts how often the user has picked the light that is set already. That is how they repair a
    /// device that shows another one.
    pub picks: u32,
}

pub struct LightWriter {
    address: Address,
    zones: Vec<LightZone>,
    wanted: WantedLight,
    has_to_write_effect: bool,
    has_to_write_brightness: bool,
}

impl LightWriter {
    pub fn new(address: Address, zones: &[LightZone]) -> Self {
        LightWriter {
            address,
            zones: zones.to_vec(),
            wanted: WantedLight::default(),
            has_to_write_effect: false,
            has_to_write_brightness: false,
        }
    }

    /// The light that the device shows by itself. The first zone stands for all of them.
    pub fn read_stored<Node: ControlNode>(&self, control: &mut MouseControl<Node>) -> LiveLight {
        let mut read = |setting| {
            let request = mouse_link::get_light(self.zones[0], setting, Store::Stored);
            control.command(request).ok()
        };
        LiveLight {
            effect: read(LightSetting::Effect).and_then(|answer| effect_of(&answer)),
            brightness: read(LightSetting::Brightness).map(|answer| parse_brightness(&answer)),
        }
    }

    /// Only what has changed is written.
    pub fn want(&mut self, wanted: WantedLight) {
        let known = &self.wanted.light;
        self.has_to_write_effect |= wanted.light.effect != known.effect;
        self.has_to_write_brightness |= wanted.light.brightness != known.brightness;
        let is_picked_again = wanted.picks != self.wanted.picks;
        self.wanted = wanted;
        if is_picked_again {
            self.on_live_light_lost();
        }
    }

    /// The device shows the stored light again.
    pub fn on_live_light_lost(&mut self) {
        self.has_to_write_effect = self.wanted.light.effect.is_some();
        self.has_to_write_brightness = self.wanted.light.brightness.is_some();
    }

    /// Only for a save of the user. The wanted light has to be written again after it.
    pub fn store<Node: ControlNode>(
        &mut self,
        light: &LiveLight,
        control: &mut MouseControl<Node>,
    ) -> Result<(), HidError> {
        self.on_live_light_lost();
        let effect = light.effect.iter().flat_map(effect_reports);
        let effect = effect.map(|report| mouse_link::set_effect(self.address, report));
        let brightness = light.brightness.iter();
        let brightness = brightness.map(|level| mouse_link::set_brightness(self.address, *level));

        let mut reports = effect.chain(brightness).map(store_light);
        reports.try_for_each(|report| control.command(report).map(drop))
    }

    /// An earlier daemon may have left a light behind that nobody wants any more. What somebody wants is
    /// written anyway.
    pub fn look_for_leftovers<Node: ControlNode>(&mut self, control: &mut MouseControl<Node>) {
        let zones = self.zones.clone();
        let is_wanted = (
            self.wanted.light.effect.is_some(),
            self.wanted.light.brightness.is_some(),
        );
        let mut is_other_light = |setting| {
            zones.iter().any(|zone| {
                let mut read =
                    |store| control.command(mouse_link::get_light(*zone, setting, store));
                match (read(Store::Live), read(Store::Stored)) {
                    (Ok(live), Ok(stored)) => !mouse_link::is_same_light(&live, &stored),
                    _ => false,
                }
            })
        };
        self.has_to_write_effect |= !is_wanted.0 && is_other_light(LightSetting::Effect);
        self.has_to_write_brightness |= !is_wanted.1 && is_other_light(LightSetting::Brightness);
    }

    /// Writes one setting. `None` if there is nothing to write. After an error it is still to be written,
    /// unless the device has refused it.
    pub fn write_next<Node: ControlNode>(
        &mut self,
        control: &mut MouseControl<Node>,
    ) -> Option<Result<(), HidError>> {
        let (setting, wanted) = if std::mem::take(&mut self.has_to_write_effect) {
            let effect = self.wanted.light.effect.as_ref().map(effect_reports);
            let for_device = |report| mouse_link::set_effect(self.address, report);
            let reports = effect.map(|reports| reports.into_iter().map(for_device).collect());
            (LightSetting::Effect, reports)
        } else if std::mem::take(&mut self.has_to_write_brightness) {
            let level = self.wanted.light.brightness;
            let report = level.map(|level| vec![mouse_link::set_brightness(self.address, level)]);
            (LightSetting::Brightness, report)
        } else {
            return None;
        };

        let reports: Result<Vec<RazerReport>, HidError> = match wanted {
            Some(reports) => Ok(reports),
            None => self
                .zones
                .iter()
                .map(|zone| {
                    let request = mouse_link::get_light(*zone, setting, Store::Stored);
                    let stored = control.command(request)?;
                    Ok(mouse_link::show_light(*zone, &stored))
                })
                .collect(),
        };
        let outcome = reports.and_then(|reports| {
            let mut reports = reports.into_iter();
            reports.try_for_each(|report| control.command(report).map(drop))
        });
        if outcome.as_ref().is_err_and(|error| !error.is_rejection()) {
            match setting {
                LightSetting::Effect => self.has_to_write_effect = true,
                LightSetting::Brightness => self.has_to_write_brightness = true,
            }
        }
        Some(outcome)
    }
}
