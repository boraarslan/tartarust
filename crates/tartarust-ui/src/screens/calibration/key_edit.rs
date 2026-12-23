use tartarust_ipc::config::AnalogKey;
use tartarust_ipc::{
    Actuation, DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, KeyCode, OutputKey, SecondStep,
};

pub const DEFAULT_SECOND_POINT: u8 = 0xC0;
const DEFAULT_SECOND_KEY: OutputKey = OutputKey::new(KeyCode::KEY_LEFTSHIFT);

/// Leaves room for a second step, which has to be strictly deeper.
pub const DEEPEST_FIRST_STEP: u8 = 254;

/// The settings of one key while its editor is open. Keeps release < actuation < second
/// step, which the daemon insists on.
pub struct KeyEdit {
    pub index: u8,
    pub actuation: u8,
    pub release: u8,
    pub second_step: bool,
    pub second_point: u8,
    pub second_key: OutputKey,
}

impl KeyEdit {
    pub fn new(index: u8, config: &AnalogKey) -> Self {
        Self {
            index,
            actuation: config.actuation_point,
            release: config.release_point,
            second_step: config.second_actuation_point.is_some(),
            second_point: config
                .second_actuation_point
                .unwrap_or(DEFAULT_SECOND_POINT),
            second_key: config.second_action.unwrap_or(DEFAULT_SECOND_KEY),
        }
    }

    pub fn set_actuation(&mut self, pressure: u8) {
        self.actuation = pressure;
        self.release = self.release.min(pressure.saturating_sub(1));
        if self.second_step {
            self.second_point = self.second_point.max(pressure.saturating_add(1));
        }
    }

    pub fn set_release(&mut self, pressure: u8) {
        self.release = pressure.min(self.actuation.saturating_sub(1));
    }

    pub fn set_second_point(&mut self, pressure: u8) {
        self.second_point = pressure.max(self.actuation.saturating_add(1));
    }

    pub fn set_second_step(&mut self, enabled: bool) {
        self.second_step = enabled;
        if enabled {
            self.set_actuation(self.actuation.min(DEEPEST_FIRST_STEP));
        }
    }

    pub fn reset(&mut self) {
        self.actuation = DEFAULT_ACTUATION_POINT;
        self.release = DEFAULT_RELEASE_POINT;
        self.second_step = false;
    }

    /// Whether a new edit of `config` would look different. Rendering replaces the edit
    /// when this is true, so it must be false for every edit fresh from its config, even
    /// one with half a second step. Otherwise the window would redraw forever.
    pub fn differs_from(&self, config: &AnalogKey) -> bool {
        let fresh = Self::new(self.index, config);
        let first_step_differs = (self.actuation, self.release) != (fresh.actuation, fresh.release);
        let second_step_differs = fresh.second_step
            && (self.second_point != fresh.second_point
                || (config.second_action.is_some() && self.second_key != fresh.second_key));
        first_step_differs || self.second_step != fresh.second_step || second_step_differs
    }

    pub fn actuation(&self) -> Actuation {
        let second_step = self
            .second_step
            .then_some((self.second_point, self.second_key));
        ordered_actuation(self.index, self.actuation, self.release, second_step)
    }
}

/// Moves whatever breaks the order release < actuation < second step.
pub fn ordered_actuation(
    index: u8,
    actuation: u8,
    release: u8,
    second_step: Option<(u8, OutputKey)>,
) -> Actuation {
    let actuation_point = match second_step {
        Some(_) => actuation.min(DEEPEST_FIRST_STEP),
        None => actuation,
    };
    Actuation {
        index,
        actuation_point,
        release_point: release.min(actuation_point.saturating_sub(1)),
        second_step: second_step.map(|(point, key)| SecondStep {
            actuation_point: point.max(actuation_point.saturating_add(1)),
            key,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(second_point: Option<u8>, second_action: Option<KeyCode>) -> AnalogKey {
        AnalogKey {
            key_name: "KEY_Q".to_string(),
            actuation_point: DEFAULT_ACTUATION_POINT,
            release_point: DEFAULT_RELEASE_POINT,
            second_actuation_point: second_point,
            second_action: second_action.map(Into::into),
        }
    }

    #[test]
    fn a_fresh_edit_never_differs_from_its_config() {
        for config in [
            config(None, None),
            config(Some(0xD0), Some(KeyCode::KEY_LEFTSHIFT)),
            config(None, Some(KeyCode::KEY_LEFTCTRL)),
            config(Some(0xD0), None),
        ] {
            assert!(
                !KeyEdit::new(3, &config).differs_from(&config),
                "{config:?}"
            );
        }
    }

    #[test]
    fn a_change_made_elsewhere_is_noticed() {
        let plain = config(None, None);
        let edit = KeyEdit::new(3, &plain);
        let mut deeper = plain.clone();
        deeper.actuation_point = 0x40;
        assert!(edit.differs_from(&deeper));
        let mut shallower = plain.clone();
        shallower.release_point = 0x20;
        assert!(edit.differs_from(&shallower));

        let dual_step = config(Some(0xD0), Some(KeyCode::KEY_LEFTSHIFT));
        assert!(edit.differs_from(&dual_step));
        let dual_edit = KeyEdit::new(3, &dual_step);
        assert!(dual_edit.differs_from(&config(Some(0xE0), Some(KeyCode::KEY_LEFTSHIFT))));
        assert!(dual_edit.differs_from(&config(Some(0xD0), Some(KeyCode::KEY_LEFTALT))));
        assert!(dual_edit.differs_from(&plain));
    }

    #[test]
    fn moving_the_actuation_point_drags_the_others_along() {
        let mut edit = KeyEdit::new(3, &config(Some(0xD0), Some(KeyCode::KEY_LEFTSHIFT)));
        edit.set_actuation(0xE0);
        assert_eq!((edit.release, edit.second_point), (0x50, 0xE1));
        edit.set_actuation(0x30);
        assert_eq!((edit.release, edit.second_point), (0x2F, 0xE1));

        edit.set_release(0x80);
        assert_eq!(edit.release, 0x2F);
        edit.set_second_point(0x10);
        assert_eq!(edit.second_point, 0x31);
    }

    #[test]
    fn a_second_step_always_fits_below_the_first() {
        let mut edit = KeyEdit::new(3, &config(None, None));
        edit.set_actuation(255);
        edit.set_second_step(true);
        assert_eq!((edit.actuation, edit.second_point), (254, 255));

        assert_eq!(
            ordered_actuation(7, 255, 255, Some((0x10, KeyCode::KEY_A.into()))),
            Actuation {
                index: 7,
                actuation_point: 254,
                release_point: 253,
                second_step: Some(SecondStep {
                    actuation_point: 255,
                    key: KeyCode::KEY_A.into(),
                }),
            }
        );
    }
}
