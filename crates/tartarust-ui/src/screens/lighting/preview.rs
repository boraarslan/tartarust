//! How the lights look on the drawings, and how they move.

use std::sync::LazyLock;

use gpui::{Hsla, Rgba, hsla, rgb, white};
use kurbo::{Point, Rect, Shape, Vec2};
use tartarust_ipc::ControlId;

use super::color_picker::PRESETS;
use super::effect_kind::DARK;
use crate::drawing::{Drawing, Lamp, Mask, Overlay, Part, PartId, Plate, Ring};
use crate::model::{Effect, Rgb, WaveDirection, control_name};
use crate::theme::palette;

/// Where the lights of the keypad are in a custom frame.
const WHEEL: usize = 19;
const SPACE: usize = 20;
const KEYPAD_LIGHTS: usize = 21;
const UNLIT_NUMBER: u32 = 0x55585E;

/// How long the effects take for one round at the normal speed, judged by eye.
pub const BREATH_SECONDS: f32 = 5.;
const SPECTRUM_SECONDS: f32 = 12.;
const WAVE_SECONDS: f32 = 3.;
/// How much of all colours a wave shows from one end of a device to the other.
const WAVE_SPAN: f32 = 0.8;
/// The preview presses keys by itself for the reactive effect.
const KEY_SECONDS: f32 = 0.35;
const CLICK_SECONDS: f32 = 1.5;
/// For each step of the duration.
const FADE_SECONDS: f32 = 0.5;
const TWINKLE_SECONDS: f32 = 0.9;
/// So many directions have a colour of their own in the ring of the dock.
const RING_COLORS: usize = 48;

const KEY_WELL: &str = "M70.1 154.9Q69.0 146.0 73.5 141.0L73.5 141.0Q78.0 136.0 86.9 135.0L187.1 124.0Q196.0 123.0 197.6 114.1L198.4 109.9Q200.0 101.0 208.9 99.8L324.1 84.2Q333.0 83.0 342.0 82.1L469.0 69.9Q478.0 69.0 487.0 68.4L624.0 58.6Q633.0 58.0 642.0 57.7L769.0 53.3Q778.0 53.0 781.0 57.0L781.0 57.0Q784.0 61.0 784.0 70.0L784.0 453.0Q784.0 462.0 775.0 462.7L670.0 470.3Q661.0 471.0 660.7 480.0L657.3 594.0Q657.0 603.0 648.0 603.7L470.0 618.3Q461.0 619.0 452.0 619.7L276.0 633.3Q267.0 634.0 266.2 643.0L264.8 657.0Q264.0 666.0 255.1 667.1L154.9 678.9Q146.0 680.0 141.0 676.5L141.0 676.5Q136.0 673.0 134.9 664.1Z";
const WHEEL_LAMPS: &str = "M697 640C693 600 693 570 698 534L705 526C701 570 701 610 705 650ZM751 640C755 600 755 570 750 534L743 526C747 570 747 610 743 650Z";
const WHEEL_STRIPS: &str = "M455 168h6v161h-6zM512 168h6v172h-6z";
const LOGO: &str = "M168 325C200 340 212 366 234 372C258 326 294 344 262 392C264 446 332 446 350 372C368 300 380 230 430 232C492 234 486 292 512 312C548 338 552 372 546 402M780 155C745 160 722 172 712 198C720 238 698 242 680 216C648 182 610 200 614 242C624 302 736 340 734 410C730 472 668 470 630 454C592 482 556 470 534 452M618 775C620 740 634 712 630 690C580 690 568 660 612 644C662 628 654 584 604 587C550 590 450 634 410 590C374 545 400 510 430 490C428 440 452 420 482 404";
/// The part of the wheel that looks out above the hump of the mouse, seen from the side.
const WHEEL_RING: &str = "M340 274A150 150 0 0 1 560 209";
const ABOVE_HUMP: &str = "M25 440C60 412 90 396 120 380C190 342 250 312 320 280C400 242 470 202 540 170C640 126 760 84 880 56V-60H25Z";
const DOCK_EDGE: &str = "M150 250C150 140 250 80 345 80S540 140 540 250L532 520C532 640 450 716 345 716S158 640 158 520Z";

/// An effect at one moment.
pub struct Light<'effect> {
    pub effect: &'effect Effect,
    /// From 0 to 1.
    pub brightness: f32,
    pub seconds: f32,
}

/// One light among those of a device.
#[derive(Clone, Copy)]
struct Place {
    index: usize,
    count: usize,
    /// From 0 to 1 along the way of a wave.
    across: f32,
}

/// What a light shows.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Glow {
    color: Rgba,
    /// From 0 to 1.
    intensity: f32,
}

impl Light<'_> {
    fn is_dark(&self) -> bool {
        *self.effect == Effect::None || self.brightness <= 0.
    }

    /// Whether the next frame looks different.
    pub fn is_moving(&self) -> bool {
        let moves = !matches!(
            self.effect,
            Effect::None | Effect::Static { .. } | Effect::Custom { .. }
        );
        moves && !self.is_dark()
    }

    fn glow(&self, place: Place) -> Glow {
        let steady = |color: Rgb| Glow {
            color: palette::from_device_color(color),
            intensity: 1.,
        };
        match self.effect {
            Effect::None => Glow {
                intensity: 0.,
                ..steady(DARK)
            },
            Effect::Static { color } => steady(*color),
            Effect::Custom { frame } => {
                let color = frame.get(place.index).copied().unwrap_or(DARK);
                let intensity = if color == DARK { 0. } else { 1. };
                Glow {
                    intensity,
                    ..steady(color)
                }
            }
            Effect::Breathing { colors, speed } => {
                let breaths = self.seconds * speed.factor() / BREATH_SECONDS;
                let color = nth_color(colors, breaths as usize);
                Glow {
                    intensity: 0.5 - 0.5 * (breaths * std::f32::consts::TAU).cos(),
                    ..steady(color)
                }
            }
            Effect::Spectrum { speed } => Glow {
                color: of_all_colors(self.seconds * speed.factor() / SPECTRUM_SECONDS),
                intensity: 1.,
            },
            Effect::Wave { direction, speed } => {
                let along = match direction {
                    WaveDirection::Right => place.across,
                    WaveDirection::Left => 1. - place.across,
                };
                let rounds = self.seconds * speed.factor() / WAVE_SECONDS;
                Glow {
                    color: of_all_colors(along * WAVE_SPAN - rounds),
                    intensity: 1.,
                }
            }
            Effect::Reactive { speed, color } => {
                let pause = if place.count > 1 {
                    KEY_SECONDS
                } else {
                    CLICK_SECONDS
                };
                let fade = f32::from(*speed) * FADE_SECONDS;
                let newest = (self.seconds / pause) as usize;
                let oldest = newest.saturating_sub((fade / pause) as usize + 1);
                let mut presses = (oldest..=newest).rev();
                let press = presses.find(|press| scattered(*press) % place.count == place.index);
                let age = press.map(|press| self.seconds - press as f32 * pause);
                Glow {
                    intensity: age.map_or(0., |age| (1. - age / fade).max(0.)),
                    ..steady(*color)
                }
            }
            Effect::Starlight { speed, colors } => {
                let duration = f32::from(*speed) * TWINKLE_SECONDS;
                let delay = (scattered(place.index) % 100) as f32 / 100.;
                let twinkles = self.seconds / duration + delay;
                let chance = scattered(place.index * KEYPAD_LIGHTS + twinkles as usize);
                let intensity = match chance % 3 {
                    0 => (twinkles.fract() * std::f32::consts::PI).sin(),
                    _ => 0.,
                };
                Glow {
                    intensity,
                    ..steady(nth_color(colors, chance / 3))
                }
            }
        }
    }

    /// The colour that the brightness makes of it.
    fn shown(&self, place: Place) -> Glow {
        let glow = self.glow(place);
        let factor = 0.3 + 0.7 * self.brightness;
        let intensity = if self.is_dark() { 0. } else { glow.intensity };
        Glow {
            color: Rgba {
                r: glow.color.r * factor,
                g: glow.color.g * factor,
                b: glow.color.b * factor,
                a: 1.,
            },
            intensity,
        }
    }
}

/// No colours mean random ones.
fn nth_color(colors: &[Rgb], number: usize) -> Rgb {
    match colors {
        [] => PRESETS[scattered(number) % PRESETS.len()],
        colors => colors[number % colors.len()],
    }
}

/// `turns` counts how often all colours have passed.
fn of_all_colors(turns: f32) -> Rgba {
    let color: Hsla = hsla(turns.rem_euclid(1.), 0.95, 0.55, 1.);
    color.into()
}

/// The same number for the same input, but without any order that the eye could see.
fn scattered(number: usize) -> usize {
    let mixed = (number as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    ((mixed ^ (mixed >> 29)) >> 17) as usize & 0xFFFF
}

fn mixed(from: Rgba, to: Rgba, share: f32) -> Rgba {
    let mix = |from: f32, to: f32| from + (to - from) * share;
    Rgba {
        r: mix(from.r, to.r),
        g: mix(from.g, to.g),
        b: mix(from.b, to.b),
        a: 1.,
    }
}

fn with_opacity(color: Rgba, opacity: f32) -> Rgba {
    Rgba {
        a: opacity,
        ..color
    }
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

fn blur(deviation: f64, bounds: Rect) -> String {
    let (left, top, width, height) = (bounds.x0, bounds.y0, bounds.width(), bounds.height());
    format!(
        r#"<filter id="blur" filterUnits="userSpaceOnUse" x="{left}" y="{top}" width="{width}" height="{height}"><feGaussianBlur stdDeviation="{deviation}"/></filter>"#
    )
}

struct KeyMasks {
    index: usize,
    /// What shines out from under the key. The wheel has lamps beside it instead.
    glow: Option<Mask>,
    /// Its number, or the lamps of the wheel.
    face: Mask,
}

impl KeyMasks {
    fn new(part: &Part) -> Option<Self> {
        let index = frame_index(part.id)?;
        let outline = part.outline.bounding_box();
        let mut face = Overlay::default();
        match part.id {
            PartId::Control(control) => {
                let above = Vec2::new(0., -20.);
                let name = control_name(control);
                face.text(part, above, 30., 600, white().into(), &name);
            }
            _ => face.draw(&format!(r#"<path d="{WHEEL_LAMPS}"/>"#)),
        }

        // How far the light reaches: half of the stroke, and three times the blur.
        let (stroke, deviation) = if index == SPACE { (22., 9.) } else { (14., 7.) };
        let bounds = outline.inflate(stroke / 2. + 3. * deviation, stroke / 2. + 3. * deviation);
        let shape = part.outline.to_svg();
        let clip = match index {
            // It does not lie in the well with the others.
            SPACE => "",
            _ => r#" clip-path="url(#well)""#,
        };
        let mut glow = Overlay::default();
        glow.draw(&format!(
            r##"<defs>{}<clipPath id="well"><path d="{KEY_WELL}"/></clipPath></defs><g{clip}><path d="{shape}" stroke="#000" stroke-width="{stroke}" filter="url(#blur)"/></g>"##,
            blur(deviation, bounds)
        ));
        let face_bounds = match index {
            WHEEL => WHEEL_LAMPS_BOUNDS,
            _ => outline,
        };
        Some(KeyMasks {
            index,
            glow: (index != WHEEL).then(|| Mask::new(format!("glow-{index}"), bounds, &glow)),
            face: Mask::new(format!("face-{index}"), face_bounds, &face),
        })
    }
}

const WHEEL_LAMPS_BOUNDS: Rect = Rect::new(690., 520., 758., 656.);

/// The lights of the keypad.
pub fn keypad(light: &Light) -> Vec<Lamp> {
    static KEYS: LazyLock<Vec<KeyMasks>> = LazyLock::new(|| {
        let parts = &Drawing::TartarusTop.sheet().parts;
        parts.iter().filter_map(KeyMasks::new).collect()
    });

    let mut lamps = Vec::new();
    for key in KEYS.iter() {
        let column = if key.index < WHEEL { key.index % 5 } else { 4 };
        let Glow { color, intensity } = light.shown(Place {
            index: key.index,
            count: KEYPAD_LIGHTS,
            across: column as f32 / 4.,
        });
        if let Some(glow) = &key.glow
            && intensity > 0.
        {
            let strength = match key.index {
                SPACE => 0.8 * light.brightness,
                _ => 0.35 + 0.65 * light.brightness,
            };
            lamps.push(Lamp {
                mask: glow,
                color: with_opacity(color, strength * intensity),
                is_below: true,
            });
        }
        let color = match key.index {
            WHEEL => with_opacity(color, intensity),
            _ => mixed(rgb(UNLIT_NUMBER), color, intensity),
        };
        lamps.push(Lamp {
            mask: &key.face,
            color,
            is_below: false,
        });
    }
    lamps
}

/// The lights that a drawing of the mouse shows.
struct MouseMasks {
    wheel: Mask,
    logo: Option<Mask>,
    /// On the keys of the side plate.
    numbers: Mask,
}

impl MouseMasks {
    fn new(drawing: Drawing) -> Self {
        let mask = |name: &str, bounds: Rect, content: String| {
            let mut overlay = Overlay::default();
            overlay.draw(&content);
            Mask::new(format!("{name}-{drawing:?}"), bounds, &overlay)
        };
        let numbers = drawing.printed_numbers(white().into());
        let numbers = Mask::new(
            format!("numbers-{drawing:?}"),
            drawing.sheet().view_box,
            &numbers,
        );
        if let Drawing::NagaSide(_) = drawing {
            let bounds = Rect::new(290., 140., 610., 320.);
            let wheel = format!(
                r##"<defs>{}<clipPath id="hump"><path d="{ABOVE_HUMP}"/></clipPath></defs><g clip-path="url(#hump)" fill="none" stroke="#000"><path d="{WHEEL_RING}" stroke-width="14" opacity=".9" filter="url(#blur)"/><path d="{WHEEL_RING}" stroke-width="9"/></g>"##,
                blur(7., bounds)
            );
            return MouseMasks {
                wheel: mask("wheel", bounds, wheel),
                logo: None,
                numbers,
            };
        }

        let strips = Rect::new(430., 140., 545., 370.);
        let wheel = format!(
            r##"<defs>{}</defs><path d="{WHEEL_STRIPS}" opacity=".9" filter="url(#blur)"/><path d="{WHEEL_STRIPS}"/>"##,
            blur(7., strips)
        );
        // Its lines are lit at their edges, and dark inside.
        let logo = format!(
            r##"<defs>{}<mask id="edges" maskUnits="userSpaceOnUse" x="0" y="0" width="1000" height="1000"><path d="M0 0H1000V1000H0Z" fill="#fff"/><path d="{LOGO}" stroke="#000" stroke-width="22"/></mask></defs><g transform="translate(400 670) scale(.2)" fill="none" stroke-linecap="round" stroke-linejoin="round"><g mask="url(#edges)" stroke="#000"><path d="{LOGO}" stroke-width="46" opacity=".9" filter="url(#blur)"/><path d="{LOGO}" stroke-width="42"/></g></g>"##,
            blur(7., Rect::new(80., 60., 880., 880.))
        );
        MouseMasks {
            wheel: mask("wheel", strips, wheel),
            logo: Some(mask("logo", Rect::new(414., 680., 578., 848.), logo)),
            numbers,
        }
    }
}

pub const MOUSE_DRAWINGS: [Drawing; 2] = [
    Drawing::NagaTop(Plate::Twelve),
    Drawing::NagaSide(Plate::Twelve),
];

/// The lights of the mouse on one of [`MOUSE_DRAWINGS`].
pub fn mouse(drawing: Drawing, light: &Light) -> Vec<Lamp> {
    static MASKS: LazyLock<[MouseMasks; 2]> = LazyLock::new(|| MOUSE_DRAWINGS.map(MouseMasks::new));
    let masks = &MASKS[usize::from(drawing != MOUSE_DRAWINGS[0])];

    // A click lights up the whole mouse.
    let zone = |zone: u8| {
        light.shown(Place {
            index: 0,
            count: 1,
            across: f32::from(zone) / 2.,
        })
    };
    let lit = |mask, glow: Glow| Lamp {
        mask,
        color: with_opacity(glow.color, glow.intensity),
        is_below: false,
    };
    let numbers = zone(2);
    let numbers = Lamp {
        mask: &masks.numbers,
        color: mixed(palette::ink(), numbers.color, numbers.intensity),
        is_below: false,
    };
    let logo = masks.logo.as_ref().map(|logo| lit(logo, zone(1)));
    [lit(&masks.wheel, zone(0)), numbers]
        .into_iter()
        .chain(logo)
        .collect()
}

/// The ring of light around the base, which lies below the dock.
pub fn dock(light: &Light) -> Ring {
    static COVER: LazyLock<Mask> = LazyLock::new(|| {
        let bounds = Drawing::DockTop.sheet().view_box.inflate(60., 60.);
        let (left, top, width, height) = (bounds.x0, bounds.y0, bounds.width(), bounds.height());
        let all = format!(r#"x="{left}" y="{top}" width="{width}" height="{height}""#);
        let mut cover = Overlay::default();
        cover.draw(&format!(
            r##"<defs>{}<mask id="hole" maskUnits="userSpaceOnUse" {all}><rect {all} fill="#fff"/><path d="{DOCK_EDGE}" opacity=".85" filter="url(#blur)"/><path d="{DOCK_EDGE}" fill="none" stroke="#000" stroke-width="12"/></mask></defs><rect {all} mask="url(#hole)"/>"##,
            blur(26., bounds)
        ));
        Mask::new("dock-cover".into(), bounds, &cover)
    });

    let bench = palette::panel_0();
    let colors = (0..RING_COLORS).map(|index| {
        // A wave runs around once, so that its end meets its start.
        let around = index as f32 / RING_COLORS as f32;
        let glow = light.shown(Place {
            index: 0,
            count: 1,
            across: around / WAVE_SPAN,
        });
        mixed(bench, glow.color, glow.intensity * light.brightness.sqrt())
    });
    Ring {
        cover: &COVER,
        center: Point::new(345., 400.),
        radius: 400.,
        colors: colors.collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::EffectSpeed;

    const GREEN: Rgb = Rgb::new(0, 255, 0);
    const RED: Rgb = Rgb::new(255, 0, 0);

    fn light(effect: &Effect, seconds: f32) -> Light<'_> {
        Light {
            effect,
            brightness: 1.,
            seconds,
        }
    }

    fn key(index: usize) -> Place {
        Place {
            index,
            count: KEYPAD_LIGHTS,
            across: (index % 5) as f32 / 4.,
        }
    }

    fn speed(speed: u8) -> EffectSpeed {
        speed.try_into().unwrap()
    }

    /// How many keys are lit at each of a hundred moments.
    fn lit_keys(effect: &Effect) -> Vec<usize> {
        let at = |seconds| {
            let light = light(effect, seconds);
            let is_lit = |index: &usize| light.shown(key(*index)).intensity > 0.05;
            (0..KEYPAD_LIGHTS).filter(is_lit).count()
        };
        (0..100).map(|moment| at(moment as f32 / 7.)).collect()
    }

    #[test]
    fn a_dark_light_shows_nothing() {
        let green = Effect::Static { color: GREEN };
        for (effect, brightness) in [(&Effect::None, 1.), (&green, 0.)] {
            let light = Light {
                brightness,
                ..light(effect, 1.)
            };
            assert!((0..KEYPAD_LIGHTS).all(|index| light.shown(key(index)).intensity == 0.));
            assert!(keypad(&light).iter().all(|lamp| !lamp.is_below));
            let ring = dock(&light);
            assert!(ring.colors.iter().all(|color| *color == palette::panel_0()));
            assert!(!light.is_moving());
        }
    }

    #[test]
    fn a_custom_frame_lights_only_its_own_keys() {
        let mut frame = vec![DARK; KEYPAD_LIGHTS];
        frame[3] = GREEN;
        frame[SPACE] = GREEN;
        let effect = Effect::Custom { frame };
        let light = light(&effect, 1.);
        let lit = |index: &usize| light.shown(key(*index)).intensity > 0.;
        let lit: Vec<usize> = (0..KEYPAD_LIGHTS).filter(lit).collect();
        assert_eq!(lit, [3, SPACE]);
        assert_eq!(
            keypad(&light).iter().filter(|lamp| lamp.is_below).count(),
            2
        );
        assert!(!light.is_moving());
    }

    #[test]
    fn a_wave_moves_in_its_direction() {
        let wave = |direction| Effect::Wave {
            direction,
            speed: EffectSpeed::default(),
        };
        let (left, right) = (wave(WaveDirection::Left), wave(WaveDirection::Right));
        let color = |effect, column, seconds| light(effect, seconds).glow(key(column)).color;
        for column in 0..5 {
            assert_eq!(color(&left, 4 - column, 1.), color(&right, column, 1.));
        }
        // What a column shows now, the one to its right shows a moment later.
        let later = WAVE_SPAN / 4. * WAVE_SECONDS;
        let (now, then) = (color(&right, 1, 0.), color(&right, 2, later));
        assert!((now.r - then.r).abs() + (now.g - then.g).abs() < 0.01);
    }

    #[test]
    fn a_higher_speed_is_the_same_effect_in_less_time() {
        let effects: [fn(EffectSpeed) -> Effect; 3] = [
            |speed| Effect::Spectrum { speed },
            |speed| Effect::Wave {
                direction: WaveDirection::Left,
                speed,
            },
            |speed| Effect::Breathing {
                colors: vec![GREEN, RED],
                speed,
            },
        ];
        for effect in effects {
            let (normal, fast) = (effect(speed(5)), effect(speed(7)));
            assert_eq!(
                light(&fast, 1.).glow(key(2)),
                light(&normal, 2.).glow(key(2))
            );
            assert!(light(&fast, 1.).is_moving());
        }
    }

    #[test]
    fn a_breath_goes_from_dark_to_full_and_changes_the_color() {
        let effect = Effect::Breathing {
            colors: vec![GREEN, RED],
            speed: EffectSpeed::default(),
        };
        let at = |breaths: f32| light(&effect, breaths * BREATH_SECONDS).glow(key(0));
        assert!(at(0.).intensity < 0.01);
        assert!(at(0.5).intensity > 0.99);
        assert_eq!(at(0.5).color, palette::from_device_color(GREEN));
        assert_eq!(at(1.5).color, palette::from_device_color(RED));
        assert_eq!(at(2.5).color, palette::from_device_color(GREEN));
    }

    #[test]
    fn reactive_and_starlight_light_a_few_keys_at_a_time() {
        let reactive = Effect::Reactive {
            speed: 2,
            color: GREEN,
        };
        let starlight = Effect::Starlight {
            speed: 2,
            colors: vec![],
        };
        for effect in [reactive, starlight] {
            let lit = lit_keys(&effect);
            assert!(
                lit.iter().all(|count| *count < KEYPAD_LIGHTS / 2 + 3),
                "{lit:?}"
            );
            assert!(
                lit.iter().filter(|count| **count > 0).count() > 90,
                "{lit:?}"
            );
        }
    }

    #[test]
    fn a_brightness_never_makes_a_lit_key_black() {
        let effect = Effect::Static { color: GREEN };
        let light = Light {
            brightness: 0.01,
            ..light(&effect, 0.)
        };
        assert!(light.shown(key(0)).color.g > 0.3);
    }
}
