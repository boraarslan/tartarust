//! Turns the pressure of the grid keys into presses and releases.

use std::collections::BTreeMap;

use tartarust_ipc::config::AnalogKey;
use tartarust_protocol::AnalogFrame;
use tartarust_protocol::control::{ControlId, GridKey};

use crate::controls::{ControlEvent, HoldKey, Stage};

pub struct ActuationUpdate {
    pub key: GridKey,
    pub settings: AnalogKey,
}

struct Step {
    actuation_point: u8,
    release_point: u8,
    is_down: bool,
}

impl Step {
    /// A release point of 0 would latch the key down, because no pressure is below it, and one at
    /// or above the actuation point breaks the hysteresis.
    fn new(actuation_point: u8, release_point: u8) -> Self {
        let actuation_point = actuation_point.max(1);
        Step {
            actuation_point,
            release_point: release_point.min(actuation_point - 1).max(1),
            is_down: false,
        }
    }

    /// Returns whether the step went down or up.
    fn follow(&mut self, pressure: u8) -> bool {
        let is_down = match self.is_down {
            true => pressure >= self.release_point,
            false => pressure >= self.actuation_point,
        };
        std::mem::replace(&mut self.is_down, is_down) != is_down
    }
}

struct KeyActuator {
    first: Step,
    second: Option<Step>,
}

impl KeyActuator {
    fn new(settings: &AnalogKey) -> Self {
        let first = Step::new(settings.actuation_point, settings.release_point);
        // The config has no release point for the second step, so it gets the distance of the first.
        let distance = first.actuation_point - first.release_point;
        let second_point = settings
            .second_actuation_point
            .filter(|_| settings.second_action.is_some());
        KeyActuator {
            second: second_point.map(|point| Step::new(point, point.saturating_sub(distance))),
            first,
        }
    }

    fn steps(&mut self) -> impl Iterator<Item = (Stage, &mut Step)> {
        let second = self.second.as_mut().map(|step| (Stage::Second, step));
        std::iter::once((Stage::First, &mut self.first)).chain(second)
    }
}

/// The keypad sends its pressure only when it changes, so what is held persists between reports.
#[derive(Default)]
pub struct Actuator {
    keys: BTreeMap<GridKey, KeyActuator>,
}

impl Actuator {
    /// A held key stays held. Returns the release of a second step that the update removes.
    pub fn update(&mut self, update: &ActuationUpdate) -> Option<ControlEvent> {
        let mut actuator = KeyActuator::new(&update.settings);
        let mut release = None;
        if let Some(previous) = self.keys.get(&update.key) {
            actuator.first.is_down = previous.first.is_down;
            let was_down = previous.second.as_ref().is_some_and(|step| step.is_down);
            match &mut actuator.second {
                Some(second) => second.is_down = was_down,
                None if was_down => release = Some(event(update.key, Stage::Second, false)),
                None => {}
            }
        }
        self.keys.insert(update.key, actuator);
        release
    }

    pub fn on_frame(&mut self, frame: &AnalogFrame) -> Vec<ControlEvent> {
        let mut events = Vec::new();
        for (key, actuator) in &mut self.keys {
            let pressure = frame.pressures[key.index()];
            for (stage, step) in actuator.steps() {
                if step.follow(pressure) {
                    events.push(event(*key, stage, step.is_down));
                }
            }
        }
        events
    }

    pub fn release_all(&mut self) -> Vec<ControlEvent> {
        self.on_frame(&AnalogFrame { pressures: [0; _] })
    }
}

fn event(key: GridKey, stage: Stage, is_down: bool) -> ControlEvent {
    let key = HoldKey {
        stage,
        ..HoldKey::keypad(ControlId::Grid(key))
    };
    ControlEvent { key, is_down }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::KeyCode;
    use tartarust_ipc::config::{DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT};
    use tartarust_protocol::ANALOG_KEY_COUNT;

    const DOWN: (usize, Stage, bool) = (5, Stage::First, true);
    const UP: (usize, Stage, bool) = (5, Stage::First, false);
    const SECOND_DOWN: (usize, Stage, bool) = (5, Stage::Second, true);
    const SECOND_UP: (usize, Stage, bool) = (5, Stage::Second, false);

    fn settings(actuation_point: u8, release_point: u8, second_point: Option<u8>) -> AnalogKey {
        AnalogKey {
            key_name: "KEY_TAB".into(),
            actuation_point,
            release_point,
            second_actuation_point: second_point,
            second_action: Some(KeyCode::KEY_LEFTSHIFT.into()),
        }
    }

    fn set(actuator: &mut Actuator, index: usize, settings: AnalogKey) -> Option<ControlEvent> {
        let key = GridKey::at(index).unwrap();
        actuator.update(&ActuationUpdate { key, settings })
    }

    /// Only the key at index 5.
    fn one_key(settings: AnalogKey) -> Actuator {
        let mut actuator = Actuator::default();
        set(&mut actuator, 5, settings);
        actuator
    }

    fn press(actuator: &mut Actuator, pressed: &[(usize, u8)]) -> Vec<(usize, Stage, bool)> {
        let mut pressures = [0; ANALOG_KEY_COUNT];
        for (index, pressure) in pressed {
            pressures[*index] = *pressure;
        }
        let events = actuator.on_frame(&AnalogFrame { pressures });
        events.into_iter().map(describe).collect()
    }

    fn describe(event: ControlEvent) -> (usize, Stage, bool) {
        let ControlId::Grid(key) = event.key.control else {
            panic!("only grid keys report pressure");
        };
        (key.index(), event.key.stage, event.is_down)
    }

    #[test]
    fn a_key_goes_down_and_up_once_without_chatter() {
        let point = DEFAULT_ACTUATION_POINT;
        let mut actuator = one_key(settings(point, DEFAULT_RELEASE_POINT, None));
        assert_eq!(press(&mut actuator, &[(5, point - 1)]), []);
        assert_eq!(press(&mut actuator, &[(5, point)]), [DOWN]);
        for pressure in [point - 1, point, 0xFF, DEFAULT_RELEASE_POINT] {
            assert_eq!(press(&mut actuator, &[(5, pressure)]), []);
        }
        assert_eq!(
            press(&mut actuator, &[(5, DEFAULT_RELEASE_POINT - 1)]),
            [UP]
        );
    }

    #[test]
    fn a_deep_press_adds_the_second_step() {
        let mut actuator = one_key(settings(0x60, 0x50, Some(0xC0)));
        assert_eq!(press(&mut actuator, &[(5, 0x60)]), [DOWN]);
        assert_eq!(press(&mut actuator, &[(5, 0xC0)]), [SECOND_DOWN]);
        // It has the same distance between its two points as the first step.
        assert_eq!(press(&mut actuator, &[(5, 0xB0)]), []);
        assert_eq!(press(&mut actuator, &[(5, 0xAF)]), [SECOND_UP]);
        assert_eq!(press(&mut actuator, &[(5, 0)]), [UP]);

        assert_eq!(press(&mut actuator, &[(5, 0xFF)]), [DOWN, SECOND_DOWN]);
        assert_eq!(press(&mut actuator, &[(5, 0)]), [UP, SECOND_UP]);
    }

    #[test]
    fn a_second_point_without_an_action_does_nothing() {
        let without_action = AnalogKey {
            second_action: None,
            ..settings(0x60, 0x50, Some(0xC0))
        };
        assert_eq!(press(&mut one_key(without_action), &[(5, 0xFF)]), [DOWN]);
    }

    #[test]
    fn keys_do_not_disturb_each_other_and_come_in_order() {
        let mut actuator = Actuator::default();
        for key in GridKey::all() {
            set(&mut actuator, key.index(), settings(0x60, 0x50, None));
        }
        let all: Vec<(usize, u8)> = (0..ANALOG_KEY_COUNT).map(|index| (index, 0xFF)).collect();
        let down: Vec<_> = (0..20).map(|index| (index, Stage::First, true)).collect();
        assert_eq!(press(&mut actuator, &all), down);
        assert_eq!(press(&mut actuator, &all[1..]), [(0, Stage::First, false)]);
        assert_eq!(actuator.release_all().len(), 19);
        assert!(actuator.release_all().is_empty());
    }

    #[test]
    fn points_that_make_no_sense_do_not_latch_a_key() {
        let mut inverted = one_key(settings(0x60, 0x80, None));
        assert_eq!(press(&mut inverted, &[(5, 0x60)]), [DOWN]);
        assert_eq!(press(&mut inverted, &[(5, 0)]), [UP]);

        let mut zero = one_key(settings(0, 0, Some(0)));
        assert_eq!(press(&mut zero, &[(5, 0)]), []);
        assert_eq!(press(&mut zero, &[(5, 0x40)]), [DOWN, SECOND_DOWN]);
        assert_eq!(press(&mut zero, &[(5, 0)]), [UP, SECOND_UP]);
    }

    #[test]
    fn an_update_keeps_what_is_held() {
        let mut actuator = one_key(settings(0x60, 0x50, Some(0xC0)));
        press(&mut actuator, &[(5, 0xFF)]);
        assert_eq!(
            set(&mut actuator, 5, settings(0x40, 0x30, Some(0xD0))),
            None
        );
        assert_eq!(press(&mut actuator, &[(5, 0xFE)]), []);

        let release = set(&mut actuator, 5, settings(0x40, 0x30, None));
        assert_eq!(release.map(describe), Some(SECOND_UP));
        assert_eq!(press(&mut actuator, &[(5, 0x35)]), []);
        assert_eq!(press(&mut actuator, &[(5, 0x2F)]), [UP]);
    }
}
