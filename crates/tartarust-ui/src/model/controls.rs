//! What the screens call a control and what it does now.

use tartarust_ipc::{BindAction, ControlId, Layer, NagaControl, ThumbDirection};

use super::{AppState, bind_label, key_label};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegendTone {
    /// The user has set it.
    Set,
    /// The user has set it for Hypershift.
    Hypershift,
    /// What the control does by itself, or on the layer below.
    Default,
    Off,
}

/// What a control does now.
#[derive(Clone, Debug, PartialEq)]
pub struct Legend {
    /// Empty if the control does its usual work and that has no name.
    pub text: String,
    pub tone: LegendTone,
}

pub fn control_name(control: ControlId) -> String {
    let naga = match control {
        ControlId::Grid(key) => return format!("{:02}", key.index() + 1),
        ControlId::ThumbButton => return "Thumb button".into(),
        ControlId::Thumb(direction) => return arrow(direction).into(),
        ControlId::Naga(naga) => naga,
    };
    match naga {
        NagaControl::DpiUp => "DPI ▲".into(),
        NagaControl::DpiDown => "DPI ▼".into(),
        NagaControl::ScrollMode => "Scroll mode".into(),
        NagaControl::AiPrompt => "AI".into(),
        NagaControl::RingFinger => "Ring finger".into(),
        NagaControl::ProfileButton => "Profile".into(),
        NagaControl::TiltLeft => "Tilt ◀".into(),
        NagaControl::TiltRight => "Tilt ▶".into(),
        NagaControl::TwelvePlate(key) | NagaControl::SixPlate(key) => {
            format!("Side {}", key.number())
        }
    }
}

/// What the control does while nothing is bound to it, where that is one key of the keyboard.
pub fn factory_legend(control: ControlId) -> String {
    match control {
        ControlId::Thumb(direction) => arrow(direction).into(),
        ControlId::Grid(_) | ControlId::ThumbButton => {
            let key = control.factory_key().and_then(|name| name.parse().ok());
            key.map(key_label).unwrap_or_default()
        }
        ControlId::Naga(_) => String::new(),
    }
}

fn arrow(direction: ThumbDirection) -> &'static str {
    match direction {
        ThumbDirection::Up => "↑",
        ThumbDirection::UpRight => "↗",
        ThumbDirection::Right => "→",
        ThumbDirection::DownRight => "↘",
        ThumbDirection::Down => "↓",
        ThumbDirection::DownLeft => "↙",
        ThumbDirection::Left => "←",
        ThumbDirection::UpLeft => "↖",
    }
}

impl AppState {
    /// `None` also for a bind that says that the control keeps its usual work.
    pub fn bind_of(&self, control: ControlId, layer: Layer) -> Option<&BindAction> {
        let bind = self.binds(control.device(), layer).get(&control);
        bind.filter(|action| **action != BindAction::Passthrough)
    }

    /// While Hypershift is held, a control without an action of its own does what it does without.
    pub fn legend(&self, control: ControlId, layer: Layer) -> Legend {
        let own = self.bind_of(control, layer);
        let below = match layer {
            Layer::Base => None,
            Layer::Hypershift => self.bind_of(control, Layer::Base),
        };
        let action = own.or(below);
        Legend {
            text: match action {
                Some(action) => bind_label(action),
                None => factory_legend(control),
            },
            tone: match (action, own, layer) {
                (Some(BindAction::Disable), _, _) => LegendTone::Off,
                (_, Some(_), Layer::Base) => LegendTone::Set,
                (_, Some(_), Layer::Hypershift) => LegendTone::Hypershift,
                (_, None, _) => LegendTone::Default,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tartarust_ipc::RemappedDevice;

    #[test]
    fn every_control_has_a_name_of_its_own() {
        let names = |device| -> Vec<String> {
            let controls = ControlId::all_of(device).filter(|control| {
                // Both side plates count from 1, and only one of them is fitted.
                !matches!(control, ControlId::Naga(NagaControl::SixPlate(_)))
            });
            controls.map(control_name).collect()
        };
        for device in [RemappedDevice::Tartarus, RemappedDevice::Naga] {
            let names = names(device);
            let unique: BTreeSet<&String> = names.iter().collect();
            assert_eq!(names.len(), unique.len(), "{names:?}");
        }
    }

    #[test]
    fn hypershift_shows_what_a_key_really_does() {
        let state = AppState::sample();
        let legend = |name: &str, layer| {
            let legend = state.legend(name.parse().unwrap(), layer);
            (legend.text, legend.tone)
        };
        let expect = |text: &str, tone| (text.to_string(), tone);
        // The sample opens its profile “Shooter”.
        assert_eq!(legend("key-10", Layer::Base), expect("B", LegendTone::Set));
        assert_eq!(
            legend("key-10", Layer::Hypershift),
            expect("Paste line", LegendTone::Hypershift)
        );
        assert_eq!(
            legend("key-08", Layer::Base),
            expect("W", LegendTone::Default)
        );
        assert_eq!(
            legend("key-02", Layer::Hypershift),
            expect("1", LegendTone::Default),
            "falls through to its base action"
        );
        assert_eq!(
            legend("key-11", Layer::Hypershift),
            expect("Off", LegendTone::Off)
        );
        assert_eq!(
            legend("dpi-up", Layer::Base),
            expect("", LegendTone::Default)
        );
    }
}
