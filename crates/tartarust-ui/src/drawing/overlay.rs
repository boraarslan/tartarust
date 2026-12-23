use std::fmt::Write;

use gpui::{Rgba, rgb};
use kurbo::{Point, Rect, Vec2};

use super::Part;
use crate::model::{Legend, LegendTone};
use crate::theme::{mono_font, palette};

/// Of what a control does by itself, and of printed numbers.
pub const INK: u32 = 0x8D9098;
/// How far below the middle of a capital letter its baseline is, in font sizes.
const BASELINE: f64 = 0.35;

/// Text and shapes above the body, as SVG in the units of the drawing.
#[derive(Default)]
pub struct Overlay {
    content: String,
}

impl Overlay {
    /// Any SVG elements.
    pub fn draw(&mut self, elements: &str) {
        self.content.push_str(elements);
    }

    /// `offset` is from the middle of the part and tilted with it.
    pub fn text(
        &mut self,
        part: &Part,
        offset: Vec2,
        size: f64,
        weight: u16,
        color: Rgba,
        content: &str,
    ) {
        let Point { x, y } = part.center;
        let _ = write!(
            self.content,
            r#"<text transform="translate({x} {y}) rotate({})" x="{}" y="{}" font-size="{size}" font-weight="{weight}" fill="{}">{}</text>"#,
            part.angle_degrees,
            offset.x,
            offset.y + BASELINE * size,
            hex(color),
            escaped(content),
        );
    }

    /// In one or two lines of at most `columns` characters.
    pub fn legend(
        &mut self,
        part: &Part,
        offset: Vec2,
        size: f64,
        columns: usize,
        legend: &Legend,
    ) {
        let lines = split_legend(&legend.text, columns);
        let size = match &lines[..] {
            [_, _, ..] => size * 0.74,
            [line] if line.chars().count() > 5 => size * 0.8,
            _ => size,
        };
        let (color, weight) = match legend.tone {
            LegendTone::Set => (palette::ink(), 600),
            LegendTone::Hypershift => (palette::amber(), 600),
            LegendTone::Default => (rgb(INK), 500),
            LegendTone::Off => (palette::mute(), 500),
        };

        let first = -(lines.len() as f64 - 1.) / 2.;
        for (index, line) in lines.iter().enumerate() {
            let below = (first + index as f64) * size * 1.12;
            let offset = offset + Vec2::new(0., below);
            self.text(part, offset, size, weight, color, line);
            if legend.tone == LegendTone::Off {
                let half = line.chars().count() as f64 * size * 0.3;
                let _ = write!(
                    self.content,
                    r#"<path transform="translate({} {}) rotate({})" d="M{} {y}H{}" stroke="{}" stroke-width="1.8"/>"#,
                    part.center.x,
                    part.center.y,
                    part.angle_degrees,
                    offset.x - half,
                    offset.x + half,
                    hex(color),
                    y = offset.y,
                );
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    pub(super) fn to_svg(&self, image_box: Rect) -> String {
        let (width, height) = (image_box.width(), image_box.height());
        format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {width} {height}" width="{width}" height="{height}" font-family="{}" text-anchor="middle">{}</svg>"#,
            image_box.x0,
            image_box.y0,
            escaped(&mono_font()),
            self.content
        )
    }
}

pub fn hex(color: Rgba) -> String {
    let channel = |value: f32| (value * 255.).round() as u8;
    format!(
        "#{:02x}{:02x}{:02x}",
        channel(color.r),
        channel(color.g),
        channel(color.b)
    )
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;")
}

/// Breaks after a plus sign or at a space. What does not fit into two lines ends with an ellipsis.
fn split_legend(text: &str, columns: usize) -> Vec<String> {
    let length = |text: &str| text.chars().count();
    if text == "Hypershift" && columns < length(text) {
        return vec!["Hyper".into()];
    }
    if length(text) < columns {
        return vec![text.into()];
    }

    let mut lines: Vec<String> = Vec::new();
    let words = text.split(' ').flat_map(|word| word.split_inclusive('+'));
    for word in words {
        match lines.last_mut() {
            Some(line) if length(line) + length(word) < columns => {
                if !line.ends_with('+') {
                    line.push(' ');
                }
                line.push_str(word);
            }
            _ => lines.push(word.into()),
        }
    }
    if lines.len() > 2 {
        let rest = lines.split_off(1).concat();
        lines.push(rest);
    }

    let shortened = lines.into_iter().map(|line| match length(&line) > columns {
        true => line.chars().take(columns - 1).chain(['…']).collect(),
        false => line,
    });
    shortened.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_legend_has_at_most_two_lines() {
        let split = |text, columns| split_legend(text, columns);
        assert_eq!(split("Q", 8), ["Q"]);
        assert_eq!(split("Ctrl+C", 8), ["Ctrl+C"]);
        assert_eq!(split("Ctrl+Shift+C", 8), ["Ctrl+", "Shift+C"]);
        assert_eq!(split("Paste line", 8), ["Paste", "line"]);
        assert_eq!(split("Hypershift", 8), ["Hyper"]);
        assert_eq!(split("Hypershift", 13), ["Hypershift"]);
        assert_eq!(split("Extraordinary", 8), ["Extraor…"]);
        assert_eq!(split("Ctrl+Alt+Shift+Delete", 8), ["Ctrl+", "Alt+Shi…"]);
        assert_eq!(split("+", 8), ["+"]);
    }

    #[test]
    fn text_from_the_user_cannot_become_markup() {
        let mut overlay = Overlay::default();
        let part = &super::super::Drawing::TartarusTop.sheet().parts[0];
        let text = r#"</text><rect a="b"/>&"#;
        overlay.text(part, Vec2::ZERO, 20., 500, palette::ink(), text);
        let svg = overlay.to_svg(Rect::new(0., 0., 10., 10.));
        assert!(svg.contains("&lt;/text>&lt;rect a=&quot;b&quot;/>&amp;</text>"));
    }
}
