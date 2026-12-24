//! The devices as pictures. A picture has a body, which is an SVG file, and an outline for every control.
//! What changes is drawn above the body.

mod lamp;
mod overlay;
mod part;
mod picture;
mod rendering;

use std::sync::LazyLock;

use gpui::Rgba;
use kurbo::{Rect, Vec2};
use tartarust_ipc::{ControlId, NagaControl};

pub use lamp::{Lamp, Mask, Ring};
pub use overlay::{INK, Overlay, hex};
pub use part::{Part, PartId};
pub use picture::{DevicePicture, Level, PartPointer, PointerHandler, PointerPhase};

use crate::model::ThumbAxisMode;

/// The side plates that the Naga V3 Pro comes with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plate {
    Twelve,
    Six,
    Two,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drawing {
    TartarusTop,
    TartarusThumb(ThumbAxisMode),
    NagaTop(Plate),
    NagaBottom(Plate),
    NagaSide(Plate),
    DockTop,
}

/// How much further than its view box a picture goes on each side, for shadows and glows.
const BLEED: f64 = 60.;

pub struct Sheet {
    /// What the layout counts with.
    pub view_box: Rect,
    /// What lies under the lights, if anything does.
    below: Option<&'static str>,
    body: &'static str,
    /// The later ones lie above the earlier ones.
    pub parts: Vec<Part>,
}

macro_rules! device_file {
    ($name:literal) => {
        include_str!(concat!("../../assets/devices/", $name))
    };
}

/// One [`Sheet`] per drawing: the corner and the size of its view box, its body and its parts.
macro_rules! sheets {
    ($($sheet:ident = ($left:literal, $top:literal, $width:literal, $height:literal), $below:expr, $body:literal, $parts:expr;)*) => {
        $(static $sheet: LazyLock<Sheet> = LazyLock::new(|| Sheet {
            view_box: Rect::new($left, $top, $left + $width, $top + $height),
            below: $below,
            body: device_file!($body),
            parts: part::parse_all($parts),
        });)*
    };
}

sheets! {
    TARTARUS_TOP = (0., -8., 1094., 1470.), Some(device_file!("tartarus-top-below.svg")), "tartarus-top.svg", device_file!("tartarus-top.parts");
    TARTARUS_THUMB_4 = (0., 30., 620., 830.), None, "tartarus-thumb.svg", device_file!("tartarus-thumb-4.parts");
    TARTARUS_THUMB_8 = (0., 30., 620., 830.), None, "tartarus-thumb.svg", device_file!("tartarus-thumb-8.parts");
    NAGA_TOP_12 = (212., 26., 604., 946.), None, "naga-top-12.svg", device_file!("naga-top-12.parts");
    NAGA_TOP_6 = (212., 26., 604., 946.), None, "naga-top-6.svg", device_file!("naga-top-6.parts");
    NAGA_TOP_2 = (212., 26., 604., 946.), None, "naga-top-2.svg", device_file!("naga-top-2.parts");
    NAGA_SIDE_12 = (14., 20., 1900., 700.), None, "naga-side-12.svg", device_file!("naga-side-12.parts");
    NAGA_SIDE_6 = (14., 20., 1900., 700.), None, "naga-side-6.svg", device_file!("naga-side-6.parts");
    NAGA_SIDE_2 = (14., 20., 1900., 700.), None, "naga-side-2.svg", device_file!("naga-side-2.parts");
    NAGA_BOTTOM_12 = (62., 34., 846., 1318.), None, "naga-bottom-12.svg", device_file!("naga-bottom.parts");
    NAGA_BOTTOM_6 = (62., 34., 846., 1318.), None, "naga-bottom-6.svg", device_file!("naga-bottom.parts");
    NAGA_BOTTOM_2 = (62., 34., 846., 1318.), None, "naga-bottom-2.svg", device_file!("naga-bottom.parts");
    DOCK_TOP = (0., 0., 690., 800.), None, "dock-top.svg", "";
}

impl Sheet {
    fn image_box(&self) -> Rect {
        self.view_box.inflate(BLEED, BLEED)
    }
}

impl Drawing {
    pub fn sheet(self) -> &'static Sheet {
        match self {
            Drawing::TartarusTop => &TARTARUS_TOP,
            Drawing::TartarusThumb(ThumbAxisMode::Four) => &TARTARUS_THUMB_4,
            Drawing::TartarusThumb(ThumbAxisMode::Eight) => &TARTARUS_THUMB_8,
            Drawing::NagaTop(Plate::Twelve) => &NAGA_TOP_12,
            Drawing::NagaTop(Plate::Six) => &NAGA_TOP_6,
            Drawing::NagaTop(Plate::Two) => &NAGA_TOP_2,
            Drawing::NagaSide(Plate::Twelve) => &NAGA_SIDE_12,
            Drawing::NagaSide(Plate::Six) => &NAGA_SIDE_6,
            Drawing::NagaSide(Plate::Two) => &NAGA_SIDE_2,
            Drawing::NagaBottom(Plate::Twelve) => &NAGA_BOTTOM_12,
            Drawing::NagaBottom(Plate::Six) => &NAGA_BOTTOM_6,
            Drawing::NagaBottom(Plate::Two) => &NAGA_BOTTOM_2,
            Drawing::DockTop => &DOCK_TOP,
        }
    }

    pub fn part(self, part_id: PartId) -> Option<&'static Part> {
        self.sheet().parts.iter().find(|part| part.id == part_id)
    }

    /// The numbers on the keys of the mouse's side plate.
    pub fn printed_numbers(self, ink: Rgba) -> Overlay {
        let mut overlay = Overlay::default();
        for part in &self.sheet().parts {
            if let PartId::Control(ControlId::Naga(
                NagaControl::TwelvePlate(key) | NagaControl::SixPlate(key),
            )) = part.id
                && part.number_size > 0.
            {
                let number = key.number().to_string();
                overlay.text(part, Vec2::ZERO, part.number_size, 600, ink, &number);
            }
        }
        overlay
    }

    /// Width divided by height.
    pub fn aspect_ratio(self) -> f32 {
        let view_box = self.sheet().view_box;
        (view_box.width() / view_box.height()) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    use kurbo::Point;
    use tartarust_ipc::{RemappedDevice, ThumbDirection};

    const PLATES: [Plate; 3] = [Plate::Twelve, Plate::Six, Plate::Two];

    fn all() -> Vec<Drawing> {
        let thumb = [ThumbAxisMode::Four, ThumbAxisMode::Eight].map(Drawing::TartarusThumb);
        let naga = PLATES.into_iter().flat_map(|plate| {
            [
                Drawing::NagaTop(plate),
                Drawing::NagaBottom(plate),
                Drawing::NagaSide(plate),
            ]
        });
        [Drawing::TartarusTop, Drawing::DockTop]
            .into_iter()
            .chain(thumb)
            .chain(naga)
            .collect()
    }

    fn controls(drawings: impl IntoIterator<Item = Drawing>) -> Vec<ControlId> {
        let parts = drawings
            .into_iter()
            .flat_map(|drawing| &drawing.sheet().parts);
        parts
            .filter_map(|part| match part.id {
                PartId::Control(control) => Some(control),
                PartId::Wheel | PartId::AxisMode => None,
            })
            .collect()
    }

    #[test]
    fn every_control_can_be_clicked_somewhere() {
        for device in [RemappedDevice::Tartarus, RemappedDevice::Naga] {
            let drawn: BTreeSet<ControlId> = controls(all())
                .into_iter()
                .filter(|control| control.device() == device)
                .collect();
            assert_eq!(drawn, ControlId::all_of(device).collect());
        }
    }

    #[test]
    fn no_control_is_twice_in_a_drawing() {
        for drawing in all() {
            let drawn = controls([drawing]);
            let unique: BTreeSet<ControlId> = drawn.iter().copied().collect();
            assert_eq!(drawn.len(), unique.len(), "{drawing:?}");
        }
    }

    #[test]
    fn four_way_mode_has_no_diagonals() {
        let thumb = |mode| {
            let drawn = controls([Drawing::TartarusThumb(mode)]);
            drawn
                .into_iter()
                .filter(|control| matches!(control, ControlId::Thumb(_)))
                .count()
        };
        assert_eq!(thumb(ThumbAxisMode::Four), 4);
        assert_eq!(thumb(ThumbAxisMode::Eight), 8);
    }

    /// Their boxes overlap, so only the outlines tell them apart.
    #[test]
    fn a_click_hits_what_the_eye_sees() {
        let hit = |drawing: Drawing, x, y| part::at(&drawing.sheet().parts, Point::new(x, y));
        let control = |name: &str| Some(PartId::Control(name.parse().unwrap()));

        for part in &Drawing::TartarusTop.sheet().parts {
            let center = part.center;
            assert_eq!(
                hit(Drawing::TartarusTop, center.x, center.y),
                Some(part.id),
                "the middle of {:?}",
                part.id
            );
        }
        // Inside the box of key 1, but between it and key 2.
        assert_eq!(hit(Drawing::TartarusTop, 204., 135.), None);

        let eight = Drawing::TartarusThumb(ThumbAxisMode::Eight);
        let (x, y) = (285., 420.);
        let direction = |direction| Some(PartId::Control(ControlId::Thumb(direction)));
        for (across, down, expected) in [
            (0., -100., direction(ThumbDirection::Up)),
            (71., -71., direction(ThumbDirection::UpRight)),
            (100., 0., direction(ThumbDirection::Right)),
            (0., 100., direction(ThumbDirection::Down)),
            (-71., 71., direction(ThumbDirection::DownLeft)),
            (0., 0., Some(PartId::AxisMode)),
            (0., 160., None),
        ] {
            assert_eq!(hit(eight, x + across, y + down), expected);
        }
        let four = Drawing::TartarusThumb(ThumbAxisMode::Four);
        assert_eq!(hit(four, x + 80., y - 60.), control("thumb-right"));

        let side = Drawing::NagaSide(Plate::Twelve);
        for number in 1..=12 {
            let name = format!("plate12-{number:02}");
            let part = side.part(control(&name).unwrap()).unwrap();
            assert_eq!(hit(side, part.center.x, part.center.y), control(&name));
        }
        let ring_finger = PartId::Control(ControlId::Naga(NagaControl::RingFinger));
        assert_eq!(
            hit(Drawing::NagaTop(Plate::Six), 780., 500.),
            Some(ring_finger)
        );
    }
}
