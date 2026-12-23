//! How the lights look on the drawings.

use std::fmt::Write;

use gpui::{Hsla, Rgba, hsla, rgb};
use kurbo::Vec2;
use tartarust_ipc::ControlId;

use super::color_picker::PRESETS;
use super::effect_kind::DARK;
use crate::drawing::{Drawing, Overlay, PartId, Plate, hex};
use crate::model::{Effect, Rgb, WaveDirection, control_name};
use crate::theme::palette;

/// Where the lights of the keypad are in a custom frame.
const WHEEL: usize = 19;
const SPACE: usize = 20;
const UNLIT_NUMBER: u32 = 0x55585E;

const KEY_WELL: &str = "M70.1 154.9Q69.0 146.0 73.5 141.0L73.5 141.0Q78.0 136.0 86.9 135.0L187.1 124.0Q196.0 123.0 197.6 114.1L198.4 109.9Q200.0 101.0 208.9 99.8L324.1 84.2Q333.0 83.0 342.0 82.1L469.0 69.9Q478.0 69.0 487.0 68.4L624.0 58.6Q633.0 58.0 642.0 57.7L769.0 53.3Q778.0 53.0 781.0 57.0L781.0 57.0Q784.0 61.0 784.0 70.0L784.0 453.0Q784.0 462.0 775.0 462.7L670.0 470.3Q661.0 471.0 660.7 480.0L657.3 594.0Q657.0 603.0 648.0 603.7L470.0 618.3Q461.0 619.0 452.0 619.7L276.0 633.3Q267.0 634.0 266.2 643.0L264.8 657.0Q264.0 666.0 255.1 667.1L154.9 678.9Q146.0 680.0 141.0 676.5L141.0 676.5Q136.0 673.0 134.9 664.1Z";
const WHEEL_LAMPS: &str = "M697 640C693 600 693 570 698 534L705 526C701 570 701 610 705 650ZM751 640C755 600 755 570 750 534L743 526C747 570 747 610 743 650Z";
const LOGO: [&str; 3] = [
    "M168 325C200 340 212 366 234 372C258 326 294 344 262 392C264 446 332 446 350 372C368 300 380 230 430 232C492 234 486 292 512 312C548 338 552 372 546 402",
    "M780 155C745 160 722 172 712 198C720 238 698 242 680 216C648 182 610 200 614 242C624 302 736 340 734 410C730 472 668 470 630 454C592 482 556 470 534 452",
    "M618 775C620 740 634 712 630 690C580 690 568 660 612 644C662 628 654 584 604 587C550 590 450 634 410 590C374 545 400 510 430 490C428 440 452 420 482 404",
];
const DOCK_EDGE: &str = "M150 250C150 140 250 80 345 80S540 140 540 250L532 520C532 640 450 716 345 716S158 640 158 520Z";
const RAINBOW: &str = r##"<linearGradient id="rainbow" x1="0" y1="0" x2="1" y2="1"><stop stop-color="#ff3b3b"/><stop offset=".25" stop-color="#ffb02e"/><stop offset=".45" stop-color="#3bff5a"/><stop offset=".7" stop-color="#2ed3ff"/><stop offset="1" stop-color="#d63bff"/></linearGradient>"##;

/// An effect with a brightness from 0 to 1.
pub struct Light<'effect> {
    pub effect: &'effect Effect,
    pub brightness: f32,
}

impl Light<'_> {
    fn is_off(&self) -> bool {
        *self.effect == Effect::None || self.brightness <= 0.
    }

    /// `None` for effects that go through all colours.
    fn color(&self, index: usize) -> Option<Rgb> {
        match self.effect {
            Effect::Static { color } | Effect::Reactive { color, .. } => Some(*color),
            Effect::Breathing { colors } | Effect::Starlight { colors, .. } => {
                Some(match &colors[..] {
                    // Random ones.
                    [] => PRESETS[index % PRESETS.len()],
                    colors => colors[index % colors.len()],
                })
            }
            Effect::Custom { frame } => frame.get(index).copied(),
            Effect::None | Effect::Spectrum | Effect::Wave { .. } => None,
        }
    }

    /// Of `hues`, which lie from left to right.
    fn hue(&self, hues: &[f32], index: usize, lightness: f32) -> Rgba {
        let index = match self.effect {
            Effect::Wave {
                direction: WaveDirection::Left,
            } => hues.len() - 1 - index,
            _ => index,
        };
        let color: Hsla = hsla(hues[index] / 360., 0.95, lightness, 1.);
        color.into()
    }

    /// `None` if this light of the keypad is off.
    fn key_color(&self, index: usize) -> Option<Rgba> {
        if self.is_off() {
            return None;
        }
        match self.effect {
            Effect::Spectrum | Effect::Wave { .. } => {
                let column = if index < WHEEL { index % 5 } else { 4 };
                let lightness = 0.22 + 0.36 * self.brightness;
                Some(self.hue(&[2., 45., 110., 192., 284.], column, lightness))
            }
            _ => {
                let color = self.color(index).filter(|color| *color != DARK);
                color.map(|color| dimmed(color, 0.3 + 0.7 * self.brightness))
            }
        }
    }

    /// Of the wheel, the logo and the side plate, in this order.
    fn mouse_color(&self, index: usize) -> Rgba {
        match self.color(index) {
            Some(color) => dimmed(color, 0.25 + 0.75 * self.brightness),
            None => self.hue(&[15., 130., 210.], index, 0.22 + 0.35 * self.brightness),
        }
    }
}

fn dimmed(color: Rgb, factor: f32) -> Rgba {
    let color = palette::from_device_color(color);
    Rgba {
        r: color.r * factor,
        g: color.g * factor,
        b: color.b * factor,
        a: 1.,
    }
}

/// `region` is what the filter works on: left, top, width and height. A large one takes long.
fn blur(id: &str, deviation: f32, region: [u32; 4]) -> String {
    let [left, top, width, height] = region;
    format!(
        r#"<filter id="{id}" filterUnits="userSpaceOnUse" x="{left}" y="{top}" width="{width}" height="{height}"><feGaussianBlur stdDeviation="{deviation}"/></filter>"#
    )
}

/// The place of a control in a custom frame. The other controls have no light.
pub fn frame_index(part: PartId) -> Option<usize> {
    match part {
        PartId::Control(ControlId::Grid(key)) if key.index() < WHEEL => Some(key.index()),
        PartId::Control(ControlId::Grid(_)) => Some(SPACE),
        PartId::Wheel => Some(WHEEL),
        PartId::Control(_) | PartId::AxisMode => None,
    }
}

/// What shines out below the keys, and what is lit on them.
pub fn keypad(light: &Light) -> (Overlay, Overlay) {
    let mut glows = String::new();
    let mut space_glow = String::new();
    let mut overlay = Overlay::default();
    for part in &Drawing::TartarusTop.sheet().parts {
        let Some(index) = frame_index(part.id) else {
            continue;
        };
        let color = light.key_color(index);
        if let PartId::Control(control) = part.id {
            let ink = color.unwrap_or(rgb(UNLIT_NUMBER));
            overlay.text(
                part,
                Vec2::new(0., -20.),
                30.,
                600,
                ink,
                &control_name(control),
            );
        }
        let Some(color) = color.map(hex) else {
            continue;
        };

        let outline = part.outline.to_svg();
        let brightness = light.brightness;
        let _ = match index {
            WHEEL => {
                overlay.draw(&format!(r#"<path d="{WHEEL_LAMPS}" fill="{color}"/>"#));
                Ok(())
            }
            SPACE => write!(
                space_glow,
                r#"<path d="{outline}" fill="{color}" stroke="{color}" stroke-width="22" opacity="{}"/>"#,
                0.8 * brightness
            ),
            _ => write!(
                glows,
                r#"<path d="{outline}" fill="{color}" stroke="{color}" stroke-width="14" opacity="{}"/>"#,
                0.35 + 0.65 * brightness
            ),
        };
    }

    let mut lights = Overlay::default();
    if !light.is_off() {
        lights.draw(&format!(
            r##"<defs>{}{}<clipPath id="well"><path d="{KEY_WELL}"/></clipPath></defs><g clip-path="url(#well)"><g filter="url(#near)">{glows}</g></g><g filter="url(#far)">{space_glow}</g>"##,
            blur("near", 7., [50, 30, 760, 670]),
            blur("far", 9., [780, 800, 360, 360]),
        ));
    }
    (lights, overlay)
}

/// The light on a drawing of the mouse.
pub fn mouse(drawing: Drawing, light: &Light) -> Overlay {
    let numbers = match light.is_off() {
        true => palette::ink(),
        false => light.mouse_color(2),
    };
    let mut overlay = drawing.printed_numbers(numbers);
    if !light.is_off() {
        let (wheel, logo) = (hex(light.mouse_color(0)), hex(light.mouse_color(1)));
        let glow = 0.9 * light.brightness;
        match drawing {
            Drawing::NagaTop(_) => {
                let strips_glow = blur("glow", 7., [430, 140, 115, 230]);
                let logo_glow = blur("logo-glow", 7., [100, 80, 760, 780]);
                overlay.draw(&format!("<defs>{strips_glow}{logo_glow}</defs>"));
                const STRIPS: &str = "M455 168h6v161h-6zM512 168h6v172h-6z";
                overlay.draw(&format!(
                    r##"<path d="{STRIPS}" fill="{wheel}" opacity="{glow}" filter="url(#glow)"/><path d="{STRIPS}" fill="{wheel}"/>"##
                ));
                let lines = LOGO.map(|line| format!(r#"<path d="{line}"/>"#)).concat();
                overlay.draw(&format!(
                    r##"<g transform="translate(400 670) scale(.2)" fill="none" stroke-linecap="round" stroke-linejoin="round"><g stroke="{logo}" stroke-width="46" opacity="{glow}" filter="url(#logo-glow)">{lines}</g><g stroke="{logo}" stroke-width="42">{lines}</g><g stroke="#2c2d30" stroke-width="22">{lines}</g></g>"##
                ));
            }
            Drawing::NagaSide(_) => {
                // Only what looks out above the hump.
                const ABOVE_HUMP: &str = "M25 440C60 412 90 396 120 380C190 342 250 312 320 280C400 242 470 202 540 170C640 126 760 84 880 56V-60H25Z";
                const RING: &str = "M340 274A150 150 0 0 1 560 209";
                let glow_filter = blur("glow", 7., [290, 140, 320, 180]);
                overlay.draw(&format!(
                    r##"<defs>{glow_filter}</defs><clipPath id="hump"><path d="{ABOVE_HUMP}"/></clipPath><g clip-path="url(#hump)" fill="none" stroke="{wheel}"><path d="{RING}" stroke-width="14" opacity="{glow}" filter="url(#glow)"/><path d="{RING}" stroke-width="9"/></g>"##
                ));
            }
            _ => {}
        }
    }

    overlay
}

/// The ring of light around the base, which lies below the dock.
pub fn dock(light: &Light) -> Overlay {
    let mut lights = Overlay::default();
    if light.is_off() {
        return lights;
    }
    let paint = light.color(0).map_or("url(#rainbow)".into(), |color| {
        hex(palette::from_device_color(color))
    });
    let brightness = light.brightness;
    lights.draw(&format!(
        r##"<defs>{RAINBOW}{}</defs><path d="{DOCK_EDGE}" fill="{paint}" opacity="{}" filter="url(#far)"/><path d="{DOCK_EDGE}" fill="none" stroke="{paint}" stroke-width="12" opacity="{brightness}"/>"##,
        blur("far", 26., [60, 0, 570, 800]),
        0.85 * brightness,
    ));
    lights
}

pub const MOUSE_DRAWINGS: [Drawing; 2] = [
    Drawing::NagaTop(Plate::Twelve),
    Drawing::NagaSide(Plate::Twelve),
];

#[cfg(test)]
mod tests {
    use super::*;

    const GREEN: Rgb = Rgb::new(0, 255, 0);

    fn light(effect: &Effect, brightness: f32) -> Light<'_> {
        Light { effect, brightness }
    }

    #[test]
    fn a_dark_light_shows_nothing() {
        let green = Effect::Static { color: GREEN };
        for (effect, brightness) in [(&Effect::None, 1.), (&green, 0.)] {
            let light = light(effect, brightness);
            assert!((0..=SPACE).all(|index| light.key_color(index).is_none()));
            assert!(keypad(&light).0.is_empty());
            assert!(dock(&light).is_empty());
        }
    }

    #[test]
    fn a_custom_frame_lights_only_its_own_keys() {
        let mut frame = vec![DARK; 21];
        frame[3] = GREEN;
        frame[SPACE] = GREEN;
        let effect = Effect::Custom { frame };
        let light = light(&effect, 1.);
        let lit: Vec<usize> = (0..=SPACE)
            .filter(|index| light.key_color(*index).is_some())
            .collect();
        assert_eq!(lit, [3, SPACE]);
        assert_eq!(light.key_color(3).map(hex), Some("#00ff00".into()));
    }

    #[test]
    fn a_wave_to_the_left_mirrors_the_one_to_the_right() {
        let wave = |direction| Effect::Wave { direction };
        let (left, right) = (wave(WaveDirection::Left), wave(WaveDirection::Right));
        for column in 0..5 {
            let mirrored = light(&left, 1.).key_color(4 - column);
            assert_eq!(light(&right, 1.).key_color(column), mirrored);
        }
    }

    #[test]
    fn a_brightness_never_makes_a_lit_key_black() {
        let effect = Effect::Static { color: GREEN };
        let color = light(&effect, 0.01).key_color(0).unwrap();
        assert!(color.g > 0.3);
    }
}
