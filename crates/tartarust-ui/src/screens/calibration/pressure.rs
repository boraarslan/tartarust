use gpui::prelude::*;
use gpui::{App, Div, Rgba, Window, div, linear_color_stop, linear_gradient, relative};
use tartarust_ipc::config::AnalogKey;

use crate::elements::{InstrumentStyle, column, field_label, mono_note};
use crate::keypad::Pressures;
use crate::model::KeyId;
use crate::theme::{palette, scaled};

/// How much of the remaining distance a fill covers per frame.
const GLIDE_FRACTION: f32 = 0.35;

/// The pressures on screen, which glide towards the real ones. These arrive at another pace than
/// the display draws, so showing them directly would stutter.
#[derive(Default)]
pub struct PressureAnimation {
    /// Like in the pressure report. Empty while there is none.
    levels: Vec<f32>,
}

impl PressureAnimation {
    /// Returns whether anything is still moving.
    pub fn advance(&mut self, pressures: &[u8]) -> bool {
        self.levels.truncate(pressures.len());
        let mut moving = false;
        for (index, &pressure) in pressures.iter().enumerate() {
            let target = f32::from(pressure);
            let Some(level) = self.levels.get_mut(index) else {
                self.levels.push(target);
                continue;
            };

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
        let level = self.levels.get(usize::from(index));
        level.map_or(0, |level| level.round() as u8)
    }

    pub fn for_keypad<'app>(
        &self,
        analog_keys: impl Iterator<Item = (u8, &'app AnalogKey)>,
    ) -> Pressures {
        let mut pressures = Pressures::default();
        if self.levels.is_empty() {
            return pressures;
        }
        for (index, settings) in analog_keys {
            if let Some(key_id) = KeyId::from_analog_name(&settings.key_name) {
                pressures.set(key_id, self.level(index));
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
    use super::*;

    #[test]
    fn a_level_glides_to_its_target_and_stops() {
        let mut animation = PressureAnimation::default();
        assert!(!animation.advance(&[0]));
        assert!(animation.advance(&[200]));
        assert_eq!(animation.level(0), 70);

        let frames = (0..100).take_while(|_| animation.advance(&[200])).count();
        assert!(frames < 20, "still moving after {frames} frames");
        assert_eq!(animation.level(0), 200);
    }

    #[test]
    fn losing_the_daemon_clears_every_level() {
        let mut animation = PressureAnimation::default();
        animation.advance(&[200]);
        animation.advance(&[]);
        assert_eq!(animation.level(0), 0);
    }
}
