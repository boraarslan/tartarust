use std::time::{Duration, Instant};

use tartarust_ipc::{AnalogKeyConfig, DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, Request};

pub const DEFAULT_SECOND_POINT: u8 = 0xC0;
const DEFAULT_SECOND_KEY: &str = "KEY_LEFTSHIFT";

/// Leaves room for a second step, which has to be strictly deeper.
pub const DEEPEST_FIRST_STEP: u8 = 254;

/// The poll lags behind the user's own changes, so for this long a difference to the
/// daemon's config does not mean that someone else changed it.
const OWN_CHANGE_GRACE: Duration = Duration::from_millis(400);

/// The settings of one key while its editor is open. Keeps release < actuation < second
/// step, which the daemon insists on.
pub struct KeyEdit {
    pub index: u8,
    pub actuation: u8,
    pub release: u8,
    pub second_step: bool,
    pub second_point: u8,
    pub second_key: String,
    last_sent: Instant,
}

impl KeyEdit {
    pub fn new(config: &AnalogKeyConfig) -> Self {
        Self {
            index: config.index,
            actuation: config.actuation_point,
            release: config.release_point,
            second_step: config.second_actuation_point.is_some(),
            second_point: config
                .second_actuation_point
                .unwrap_or(DEFAULT_SECOND_POINT),
            second_key: config
                .second_action
                .clone()
                .unwrap_or_else(|| DEFAULT_SECOND_KEY.to_string()),
            last_sent: Instant::now(),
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
    pub fn differs_from(&self, config: &AnalogKeyConfig) -> bool {
        let fresh = Self::new(config);
        let first_step_differs = (self.actuation, self.release) != (fresh.actuation, fresh.release);
        let second_step_differs = fresh.second_step
            && (self.second_point != fresh.second_point
                || (config.second_action.is_some() && self.second_key != fresh.second_key));
        first_step_differs || self.second_step != fresh.second_step || second_step_differs
    }

    pub fn sent_recently(&self) -> bool {
        self.last_sent.elapsed() <= OWN_CHANGE_GRACE
    }

    pub fn send(&mut self) -> Request {
        self.last_sent = Instant::now();
        actuation_request(
            self.index,
            self.actuation,
            self.release,
            self.second_step
                .then(|| (self.second_point, Some(self.second_key.clone()))),
        )
    }
}

/// Moves whatever breaks the order release < actuation < second step.
pub fn actuation_request(
    index: u8,
    actuation: u8,
    release: u8,
    second_step: Option<(u8, Option<String>)>,
) -> Request {
    let actuation_point = if second_step.is_some() {
        actuation.min(DEEPEST_FIRST_STEP)
    } else {
        actuation
    };
    let (second_point, second_action) = second_step.unzip();
    Request::SetActuation {
        index,
        actuation_point,
        release_point: release.min(actuation_point.saturating_sub(1)),
        second_actuation_point: second_point
            .map(|point| point.max(actuation_point.saturating_add(1))),
        second_action: second_action.flatten(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(second_point: Option<u8>, second_action: Option<&str>) -> AnalogKeyConfig {
        AnalogKeyConfig {
            index: 3,
            key_name: "KEY_Q".to_string(),
            actuation_point: DEFAULT_ACTUATION_POINT,
            release_point: DEFAULT_RELEASE_POINT,
            second_actuation_point: second_point,
            second_action: second_action.map(str::to_string),
        }
    }

    #[test]
    fn a_fresh_edit_never_differs_from_its_config() {
        for config in [
            config(None, None),
            config(Some(0xD0), Some("KEY_LEFTSHIFT")),
            config(None, Some("KEY_LEFTCTRL")),
            config(Some(0xD0), None),
        ] {
            assert!(!KeyEdit::new(&config).differs_from(&config), "{config:?}");
        }
    }

    #[test]
    fn a_change_made_elsewhere_is_noticed() {
        let plain = config(None, None);
        let edit = KeyEdit::new(&plain);
        let mut deeper = plain.clone();
        deeper.actuation_point = 0x40;
        assert!(edit.differs_from(&deeper));
        let mut shallower = plain.clone();
        shallower.release_point = 0x20;
        assert!(edit.differs_from(&shallower));

        let dual_step = config(Some(0xD0), Some("KEY_LEFTSHIFT"));
        assert!(edit.differs_from(&dual_step));
        let dual_edit = KeyEdit::new(&dual_step);
        assert!(dual_edit.differs_from(&config(Some(0xE0), Some("KEY_LEFTSHIFT"))));
        assert!(dual_edit.differs_from(&config(Some(0xD0), Some("KEY_LEFTALT"))));
        assert!(dual_edit.differs_from(&plain));
    }

    #[test]
    fn moving_the_actuation_point_drags_the_others_along() {
        let mut edit = KeyEdit::new(&config(Some(0xD0), Some("KEY_LEFTSHIFT")));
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
        let mut edit = KeyEdit::new(&config(None, None));
        edit.set_actuation(255);
        edit.set_second_step(true);
        assert_eq!((edit.actuation, edit.second_point), (254, 255));

        assert_eq!(
            actuation_request(7, 255, 255, Some((0x10, Some("KEY_A".into())))),
            Request::SetActuation {
                index: 7,
                actuation_point: 254,
                release_point: 253,
                second_actuation_point: Some(255),
                second_action: Some("KEY_A".into()),
            }
        );
    }
}
