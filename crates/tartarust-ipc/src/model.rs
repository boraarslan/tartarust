use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
pub use tartarust_protocol::lighting::{EffectSpeed, Rgb, WaveDirection};

use tartarust_protocol::control::{ControlId, GridKey};
use tartarust_protocol::stored::ScrollMode;

use crate::config::{KeyActuation, LiveLight};
use crate::key::OutputKey;
use crate::names::{MacroName, ProfileName, WindowClass};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    Base,
    Hypershift,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThumbAxisMode {
    /// Two directions pressed together are a diagonal, if it has a bind.
    #[default]
    Eight,
    Four,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum BindAction {
    Key {
        /// A chord, pressed in order and released in reverse.
        keys: Vec<OutputKey>,
    },
    MouseButton {
        button: OutputKey,
    },
    Macro {
        name: MacroName,
    },
    SwitchProfile {
        name: ProfileName,
    },
    LaunchProgram {
        /// The executable followed by its arguments.
        command: Vec<String>,
    },
    Device(DeviceAction),
    /// The Hypershift trigger is whatever key this is bound to in a profile's base layer.
    Hypershift,
    Disable,
    Passthrough,
}

/// What a key of any device can make the Naga V3 Pro do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeviceAction {
    /// The one after the current one, and after the last the first again.
    NextScrollMode,
    SetScrollMode {
        mode: ScrollMode,
    },
    /// The one after the current one, and after the last the first again.
    NextDpiStage,
    DpiStageUp,
    DpiStageDown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case", deny_unknown_fields)]
pub enum Effect {
    None,
    Static {
        color: Rgb,
    },
    Breathing {
        /// No colors means random, one single, two dual.
        colors: Vec<Rgb>,
        #[serde(default, skip_serializing_if = "EffectSpeed::is_normal")]
        speed: EffectSpeed,
    },
    Spectrum {
        #[serde(default, skip_serializing_if = "EffectSpeed::is_normal")]
        speed: EffectSpeed,
    },
    Wave {
        direction: WaveDirection,
        #[serde(default, skip_serializing_if = "EffectSpeed::is_normal")]
        speed: EffectSpeed,
    },
    Reactive {
        /// 1 to 4.
        speed: u8,
        color: Rgb,
    },
    Starlight {
        speed: u8,
        /// No colors means random, one single, two dual.
        colors: Vec<Rgb>,
    },
    Custom {
        /// The keys 01 to 19, the wheel and the key 20. Missing entries are off.
        frame: Vec<Rgb>,
    },
}

impl Effect {
    pub const FULL_BRIGHTNESS: u8 = 255;

    /// An effect that the user picks has to be visible. Returns the brightness to set with it if the
    /// device is dark now, or if nobody knows its brightness.
    pub fn needed_brightness(&self, shown: Option<u8>) -> Option<u8> {
        let is_dark = shown.unwrap_or(0) == 0;
        (is_dark && *self != Effect::None).then_some(Self::FULL_BRIGHTNESS)
    }
}

impl Default for Effect {
    fn default() -> Self {
        Effect::Spectrum {
            speed: EffectSpeed::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LightingState {
    pub effect: Effect,
    pub brightness: u8,
}

impl Default for LightingState {
    fn default() -> Self {
        LightingState {
            effect: Effect::default(),
            brightness: 255,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub enum MacroStep {
    Press {
        key: OutputKey,
    },
    Release {
        key: OutputKey,
    },
    Delay {
        #[serde(rename = "ms")]
        milliseconds: u64,
    },
}

/// 24 hours. The config file and export bundles are TOML, whose integers are `i64`: a larger delay
/// would be accepted as JSON over IPC and then make every later config save fail.
pub const MAX_MACRO_DELAY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Macro {
    pub steps: Vec<MacroStep>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_app: Option<WindowClass>,
    pub thumb_axis_mode: ThumbAxisMode,
    pub lighting: LightingState,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub base: BTreeMap<ControlId, BindAction>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hypershift: BTreeMap<ControlId, BindAction>,
    /// The keys that differ from the default.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub actuation: BTreeMap<GridKey, KeyActuation>,
}

impl Profile {
    pub fn actuation_of(&self, key: GridKey) -> KeyActuation {
        self.actuation.get(&key).copied().unwrap_or_default()
    }

    pub fn layer(&self, layer: Layer) -> &BTreeMap<ControlId, BindAction> {
        match layer {
            Layer::Base => &self.base,
            Layer::Hypershift => &self.hypershift,
        }
    }
}

/// A profile of the Naga V3 Pro.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NagaProfile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked_app: Option<WindowClass>,
    #[serde(skip_serializing_if = "LiveLight::is_empty")]
    pub lighting: LiveLight,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub base: BTreeMap<ControlId, BindAction>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub hypershift: BTreeMap<ControlId, BindAction>,
}

/// What the profiles of all devices have in common.
pub trait DeviceProfile: Clone + Default {
    fn linked_app_mut(&mut self) -> &mut Option<WindowClass>;
    fn layer_mut(&mut self, layer: Layer) -> &mut BTreeMap<ControlId, BindAction>;
}

impl DeviceProfile for Profile {
    fn linked_app_mut(&mut self) -> &mut Option<WindowClass> {
        &mut self.linked_app
    }

    fn layer_mut(&mut self, layer: Layer) -> &mut BTreeMap<ControlId, BindAction> {
        match layer {
            Layer::Base => &mut self.base,
            Layer::Hypershift => &mut self.hypershift,
        }
    }
}

impl DeviceProfile for NagaProfile {
    fn linked_app_mut(&mut self) -> &mut Option<WindowClass> {
        &mut self.linked_app
    }

    fn layer_mut(&mut self, layer: Layer) -> &mut BTreeMap<ControlId, BindAction> {
        match layer {
            Layer::Base => &mut self.base,
            Layer::Hypershift => &mut self.hypershift,
        }
    }
}

pub fn referenced_macro_names(profile: &Profile) -> BTreeSet<MacroName> {
    profile
        .base
        .values()
        .chain(profile.hypershift.values())
        .filter_map(|action| match action {
            BindAction::Macro { name } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picked_effect_lights_up_a_dark_device() {
        let spectrum = Effect::default();
        assert_eq!(spectrum.needed_brightness(Some(0)), Some(255));
        assert_eq!(spectrum.needed_brightness(None), Some(255), "nobody knows");
        assert_eq!(spectrum.needed_brightness(Some(9)), None);
        assert_eq!(Effect::None.needed_brightness(Some(0)), None);
    }
}
