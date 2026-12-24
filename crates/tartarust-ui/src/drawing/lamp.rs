//! Lights that change their colour with every frame. Rendering a glow takes milliseconds, so each one is
//! a mask that is rendered once, and after that only tinted.

use gpui::{Rgba, SharedString};
use kurbo::{BezPath, Point, Rect, Vec2};

use super::Overlay;

pub struct Mask {
    /// GPUI keeps the rendered mask under this name.
    pub(super) name: SharedString,
    /// In the units of the drawing.
    pub(super) bounds: Rect,
    pub(super) svg: String,
}

impl Mask {
    /// No other mask may have the name. Only the opacity of the content counts.
    pub fn new(name: String, bounds: Rect, content: &Overlay) -> Self {
        Mask {
            name: name.into(),
            bounds,
            svg: content.to_svg(bounds),
        }
    }
}

#[derive(Clone, Copy)]
pub struct Lamp {
    pub mask: &'static Mask,
    pub color: Rgba,
    /// Shines out from under the body.
    pub is_below: bool,
}

/// Light with a colour for every direction, under the body of a drawing that lies on a bench.
#[derive(Clone)]
pub struct Ring {
    /// Hides what is not light, in the colour of the bench.
    pub cover: &'static Mask,
    pub center: Point,
    /// The cover has to be larger.
    pub radius: f64,
    /// Clockwise from the right.
    pub colors: Vec<Rgba>,
}

impl Ring {
    /// Each one reaches under the next, or the bench would shine through between them.
    pub(super) fn wedges(&self) -> impl Iterator<Item = (BezPath, Rgba)> {
        let step = std::f64::consts::TAU / self.colors.len() as f64;
        self.colors.iter().enumerate().map(move |(index, color)| {
            let corner = |steps: f64| {
                let angle = step * (index as f64 + steps);
                self.center + Vec2::from_angle(angle) * self.radius
            };
            let mut wedge = BezPath::new();
            wedge.move_to(self.center);
            for steps in [0., 1., 1.5] {
                wedge.line_to(corner(steps));
            }
            wedge.close_path();
            (wedge, *color)
        })
    }
}
