use tartarust_ipc::{
    DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, GridKey, KeyActuation, KeyCode, OutputKey,
    SecondStep,
};

pub const DEFAULT_SECOND_POINT: u8 = 0xC0;
const DEFAULT_SECOND_KEY: OutputKey = OutputKey::new(KeyCode::KEY_LEFTSHIFT);

/// Leaves room for a second step, which has to be strictly deeper.
pub const DEEPEST_FIRST_STEP: u8 = 254;

/// The settings of one key while its editor is open. Keeps release < actuation < second
/// step, which the daemon insists on.
pub struct KeyEdit {
    pub key: GridKey,
    pub actuation: u8,
    pub release: u8,
    pub second_step: bool,
    pub second_point: u8,
    pub second_key: OutputKey,
}

impl KeyEdit {
    pub fn new(key: GridKey, settings: KeyActuation) -> Self {
        let second_step = settings.second_step;
        Self {
            key,
            actuation: settings.actuation_point,
            release: settings.release_point,
            second_step: second_step.is_some(),
            second_point: second_step.map_or(DEFAULT_SECOND_POINT, |step| step.actuation_point),
            second_key: second_step.map_or(DEFAULT_SECOND_KEY, |step| step.key),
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

    /// The settings that this edit stands for.
    pub fn settings(&self) -> KeyActuation {
        let second_step = SecondStep {
            actuation_point: self.second_point,
            key: self.second_key,
        };
        ordered(
            self.actuation,
            self.release,
            self.second_step.then_some(second_step),
        )
    }
}

/// Moves whatever breaks the order release < actuation < second step.
pub fn ordered(actuation: u8, release: u8, second_step: Option<SecondStep>) -> KeyActuation {
    let actuation_point = match second_step {
        Some(_) => actuation.min(DEEPEST_FIRST_STEP),
        None => actuation,
    };
    KeyActuation {
        actuation_point,
        release_point: release.min(actuation_point.saturating_sub(1)),
        second_step: second_step.map(|step| SecondStep {
            actuation_point: step.actuation_point.max(actuation_point.saturating_add(1)),
            ..step
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit_of(second_point: Option<u8>) -> KeyEdit {
        let second_step = second_point.map(|actuation_point| SecondStep {
            actuation_point,
            key: KeyCode::KEY_A.into(),
        });
        let settings = KeyActuation {
            second_step,
            ..KeyActuation::default()
        };
        let edit = KeyEdit::new(GridKey::at(3).unwrap(), settings);
        assert_eq!(edit.settings(), settings, "nothing has changed yet");
        edit
    }

    #[test]
    fn moving_the_actuation_point_drags_the_others_along() {
        let mut edit = edit_of(Some(0xD0));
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
        let mut edit = edit_of(None);
        edit.set_actuation(255);
        edit.set_second_step(true);
        assert_eq!((edit.actuation, edit.second_point), (254, 255));

        let too_shallow = SecondStep {
            actuation_point: 0x10,
            key: KeyCode::KEY_A.into(),
        };
        let settings = ordered(255, 255, Some(too_shallow));
        assert_eq!(
            (settings.release_point, settings.actuation_point),
            (253, 254)
        );
        assert_eq!(settings.second_step.unwrap().actuation_point, 255);
    }
}
