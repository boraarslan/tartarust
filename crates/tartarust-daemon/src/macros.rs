use std::time::Duration;

use evdev::{InputEvent, KeyEvent};

use tartarust_ipc::model::MacroStep;

#[derive(Debug, Clone, PartialEq)]
pub enum MacroAction {
    /// uinput appends the trailing `SYN_REPORT`.
    Emit(Vec<InputEvent>),
    Delay(Duration),
}

pub fn lower(steps: &[MacroStep]) -> Vec<MacroAction> {
    let mut actions = Vec::with_capacity(steps.len());
    for step in steps {
        match step {
            MacroStep::Press { key_name } => {
                if let Some(code) = parse(key_name) {
                    actions.push(MacroAction::Emit(vec![*KeyEvent::new(code, 1)]));
                }
            }
            MacroStep::Release { key_name } => {
                if let Some(code) = parse(key_name) {
                    actions.push(MacroAction::Emit(vec![*KeyEvent::new(code, 0)]));
                }
            }
            MacroStep::Delay { milliseconds } => {
                actions.push(MacroAction::Delay(Duration::from_millis(*milliseconds)));
            }
        }
    }
    actions
}

fn parse(name: &str) -> Option<evdev::KeyCode> {
    let code = crate::engine::parse_key(name);
    if code.is_none() {
        tracing::warn!(%name, "macro step references unknown key name; skipping");
    }
    code
}

#[cfg(test)]
mod tests {
    use super::*;
    use evdev::{EventType, KeyCode};

    #[test]
    fn press_release_lower_to_key_events() {
        let steps = vec![
            MacroStep::Press {
                key_name: "KEY_A".into(),
            },
            MacroStep::Release {
                key_name: "KEY_A".into(),
            },
        ];
        let actions = lower(&steps);
        assert_eq!(actions.len(), 2);
        if let MacroAction::Emit(events) = &actions[0] {
            assert_eq!(events[0].event_type(), EventType::KEY);
            assert_eq!(events[0].code(), KeyCode::KEY_A.0);
            assert_eq!(events[0].value(), 1);
        } else {
            panic!("expected emit");
        }
        if let MacroAction::Emit(events) = &actions[1] {
            assert_eq!(events[0].value(), 0);
        } else {
            panic!("expected emit");
        }
    }

    #[test]
    fn delays_preserved_and_summed() {
        let steps = vec![
            MacroStep::Press {
                key_name: "KEY_H".into(),
            },
            MacroStep::Delay { milliseconds: 50 },
            MacroStep::Release {
                key_name: "KEY_H".into(),
            },
            MacroStep::Delay { milliseconds: 30 },
        ];
        let actions = lower(&steps);
        assert_eq!(actions.len(), 4);
        let delays: Vec<_> = actions
            .iter()
            .filter_map(|action| match action {
                MacroAction::Delay(duration) => Some(*duration),
                MacroAction::Emit(_) => None,
            })
            .collect();
        assert_eq!(
            delays,
            vec![Duration::from_millis(50), Duration::from_millis(30)]
        );
    }

    #[test]
    fn unknown_key_name_skipped() {
        let steps = vec![
            MacroStep::Press {
                key_name: "KEY_NOPE".into(),
            },
            MacroStep::Press {
                key_name: "KEY_A".into(),
            },
        ];
        let actions = lower(&steps);
        assert_eq!(actions.len(), 1);
    }
}
