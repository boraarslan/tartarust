use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{App, Div, Rgba, Window, div, linear_color_stop, linear_gradient, relative};
use tartarust_ipc::AnalogState;

use crate::elements::{InstrumentStyle, column, field_label, mono_note};
use crate::keypad::Pressures;
use crate::model::KeyId;
use crate::theme::{palette, scaled};

/// How much of the remaining distance a fill covers per frame.
const GLIDE_FRACTION: f32 = 0.35;

/// The pressures on screen, which glide towards the polled ones. The poll is much slower
/// than the display, so showing its values directly would stutter.
#[derive(Default)]
pub struct PressureAnimation {
    /// By analog byte index.
    levels: HashMap<u8, f32>,
}

impl PressureAnimation {
    /// Returns whether anything is still moving.
    pub fn advance(&mut self, analog: Option<&AnalogState>) -> bool {
        let Some(analog) = analog else {
            self.levels.clear();
            return false;
        };
        self.levels
            .retain(|index, _| analog.keys.iter().any(|config| config.index == *index));

        let mut moving = false;
        for config in &analog.keys {
            let index = usize::from(config.index);
            let polled = analog.pressures.get(index).copied().unwrap_or(0);
            let target = f32::from(polled);
            let level = self.levels.entry(config.index).or_insert(target);
            let distance = target - *level;
            if distance.abs() < 1.0 {
                *level = target;
            } else {
                *level += distance * GLIDE_FRACTION;
                moving = true;
            }
        }
        moving
    }

    pub fn level(&self, index: u8) -> u8 {
        self.levels
            .get(&index)
            .map_or(0, |level| level.round() as u8)
    }

    pub fn for_keypad(&self, analog: Option<&AnalogState>) -> Pressures {
        let mut pressures = Pressures::default();
        for config in analog.iter().flat_map(|analog| &analog.keys) {
            if let Some(key_id) = KeyId::from_analog_name(&config.key_name) {
                pressures.set(key_id, self.level(config.index));
            }
        }
        pressures
    }
}

#[derive(IntoElement)]
pub struct PressureMeter {
    pub label: &'static str,
    pub pressure: u8,
    pub marks: Vec<(u8, Rgba)>,
}

impl RenderOnce for PressureMeter {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let fraction = |pressure: u8| relative(f32::from(pressure) / 255.0);
        let segment = || div().absolute().top_0().bottom_0();
        let fill = segment()
            .left_0()
            .w(fraction(self.pressure))
            .bg(linear_gradient(
                90.,
                linear_color_stop(palette::live_deep(), 0.),
                linear_color_stop(palette::live(), 1.),
            ));
        let marks = self.marks.iter().map(|&(pressure, color)| -> Div {
            segment().left(fraction(pressure)).w(scaled(2.)).bg(color)
        });
        let percentage = u16::from(self.pressure) * 100 / 255;

        column()
            .gap(scaled(6.))
            .child(field_label(self.label))
            .child(
                div()
                    .relative()
                    .h(scaled(22.))
                    .control_corners()
                    .bg(palette::panel_1())
                    .outlined(palette::line())
                    .overflow_hidden()
                    .child(fill)
                    .children(marks),
            )
            .child(mono_note(format!("{} / 255 · {percentage}%", self.pressure)).text_right())
    }
}

#[cfg(test)]
mod tests {
    use tartarust_ipc::{AnalogKeyConfig, DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT};

    use super::*;

    fn analog_state(pressure: u8) -> AnalogState {
        AnalogState {
            analog_active: true,
            pressures: vec![pressure],
            keys: vec![AnalogKeyConfig {
                index: 0,
                key_name: "KEY_1".into(),
                actuation_point: DEFAULT_ACTUATION_POINT,
                release_point: DEFAULT_RELEASE_POINT,
                second_actuation_point: None,
                second_action: None,
            }],
        }
    }

    #[test]
    fn a_level_glides_to_its_target_and_stops() {
        let mut animation = PressureAnimation::default();
        assert!(!animation.advance(Some(&analog_state(0))));
        assert!(animation.advance(Some(&analog_state(200))));
        assert_eq!(animation.level(0), 70);

        let frames = (0..100)
            .take_while(|_| animation.advance(Some(&analog_state(200))))
            .count();
        assert!(frames < 20, "still moving after {frames} frames");
        assert_eq!(animation.level(0), 200);
    }

    #[test]
    fn losing_the_daemon_clears_every_level() {
        let mut animation = PressureAnimation::default();
        animation.advance(Some(&analog_state(200)));
        animation.advance(None);
        assert_eq!(animation.level(0), 0);
    }
}
