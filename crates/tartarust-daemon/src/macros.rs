use std::time::{Duration, Instant};

use evdev::KeyCode;

use tartarust_ipc::model::MacroStep;

use crate::controls::{HoldKey, parse_key};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroEvent {
    Press(KeyCode),
    Release(KeyCode),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Progress {
    Event(MacroEvent),
    Waiting,
    Over,
}

enum Step {
    Event(MacroEvent),
    Wait(Duration),
}

/// A macro that is being played. It has its own copy of the steps, so editing or deleting
/// the macro does not disturb it.
pub struct Playback {
    /// Pressing this key again stops the macro.
    pub started_by: HoldKey,
    /// When the next step is due. Counted from the step before and not from the time it
    /// ran, so that small delays do not add up.
    pub due: Instant,
    remaining_steps: std::vec::IntoIter<Step>,
    held_keys: Vec<KeyCode>,
}

impl Playback {
    pub fn new(steps: &[MacroStep], started_by: HoldKey, now: Instant) -> Self {
        let steps: Vec<Step> = steps.iter().filter_map(parse_step).collect();
        Playback {
            started_by,
            due: now,
            remaining_steps: steps.into_iter(),
            held_keys: Vec::new(),
        }
    }

    /// A macro releases only what it pressed itself.
    pub fn advance(&mut self, now: Instant) -> Progress {
        while self.due <= now {
            let Some(step) = self.remaining_steps.next() else {
                return Progress::Over;
            };
            match step {
                Step::Wait(duration) => self.due += duration,
                Step::Event(MacroEvent::Press(code)) => {
                    if !self.held_keys.contains(&code) {
                        self.held_keys.push(code);
                        return Progress::Event(MacroEvent::Press(code));
                    }
                }
                Step::Event(MacroEvent::Release(code)) => {
                    if let Some(position) = self.held_keys.iter().position(|held| *held == code) {
                        self.held_keys.remove(position);
                        return Progress::Event(MacroEvent::Release(code));
                    }
                }
            }
        }
        Progress::Waiting
    }

    /// The keys that a finished or stopped macro still holds, the last one first.
    pub fn into_held_keys(self) -> impl Iterator<Item = KeyCode> {
        self.held_keys.into_iter().rev()
    }
}

/// A name in a hand-written config is only checked here.
fn parse_step(step: &MacroStep) -> Option<Step> {
    let (key_name, event): (_, fn(KeyCode) -> MacroEvent) = match step {
        MacroStep::Press { key_name } => (key_name, MacroEvent::Press),
        MacroStep::Release { key_name } => (key_name, MacroEvent::Release),
        MacroStep::Delay { milliseconds } => {
            return Some(Step::Wait(Duration::from_millis(*milliseconds)));
        }
    };

    let code = parse_key(key_name);
    if code.is_none() {
        tracing::warn!(%key_name, "macro step references unknown key name; skipping");
    }
    code.map(|code| Step::Event(event(code)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_protocol::control::ControlId;

    fn thumb_button() -> HoldKey {
        HoldKey::keypad(ControlId::ThumbButton)
    }

    fn press(key_name: &str) -> MacroStep {
        MacroStep::Press {
            key_name: key_name.into(),
        }
    }

    fn release(key_name: &str) -> MacroStep {
        MacroStep::Release {
            key_name: key_name.into(),
        }
    }

    fn delay(milliseconds: u64) -> MacroStep {
        MacroStep::Delay { milliseconds }
    }

    /// Returns the due events and what the macro answers after them.
    fn play(playback: &mut Playback, now: Instant) -> (Vec<MacroEvent>, Progress) {
        let mut events = Vec::new();
        loop {
            match playback.advance(now) {
                Progress::Event(event) => events.push(event),
                end => return (events, end),
            }
        }
    }

    #[test]
    fn steps_become_due_after_their_delays() {
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let steps = [
            press("KEY_H"),
            delay(50),
            release("KEY_H"),
            delay(30),
            press("KEY_I"),
        ];
        let mut playback = Playback::new(&steps, thumb_button(), start);

        assert_eq!(
            play(&mut playback, start),
            (vec![MacroEvent::Press(KeyCode::KEY_H)], Progress::Waiting)
        );
        assert_eq!(playback.due, at(50));
        assert_eq!(play(&mut playback, at(49)), (vec![], Progress::Waiting));

        assert_eq!(
            play(&mut playback, at(57)),
            (vec![MacroEvent::Release(KeyCode::KEY_H)], Progress::Waiting)
        );
        assert_eq!(
            playback.due,
            at(80),
            "a late step does not move the next one"
        );
        assert_eq!(
            play(&mut playback, at(80)),
            (vec![MacroEvent::Press(KeyCode::KEY_I)], Progress::Over)
        );
        assert_eq!(
            playback.into_held_keys().collect::<Vec<_>>(),
            [KeyCode::KEY_I]
        );
    }

    #[test]
    fn a_trailing_delay_belongs_to_the_macro() {
        let start = Instant::now();
        let mut playback = Playback::new(&[press("KEY_A"), delay(40)], thumb_button(), start);
        assert_eq!(play(&mut playback, start).1, Progress::Waiting);
        assert_eq!(playback.due, start + Duration::from_millis(40));
        assert_eq!(
            play(&mut playback, start + Duration::from_millis(40)).1,
            Progress::Over
        );
    }

    #[test]
    fn a_macro_releases_only_what_it_pressed() {
        let start = Instant::now();
        let steps = [
            release("KEY_A"),
            press("KEY_A"),
            press("KEY_A"),
            release("KEY_A"),
        ];
        let mut playback = Playback::new(&steps, thumb_button(), start);
        assert_eq!(
            play(&mut playback, start).0,
            [
                MacroEvent::Press(KeyCode::KEY_A),
                MacroEvent::Release(KeyCode::KEY_A)
            ]
        );
    }

    #[test]
    fn unknown_key_names_are_skipped() {
        let start = Instant::now();
        let steps = [press("KEY_NOPE"), press("KEY_A")];
        let mut playback = Playback::new(&steps, thumb_button(), start);
        assert_eq!(
            play(&mut playback, start).0,
            [MacroEvent::Press(KeyCode::KEY_A)]
        );
    }
}
