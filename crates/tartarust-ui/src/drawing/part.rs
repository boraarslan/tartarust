use std::str::FromStr;

use kurbo::{BezPath, Point, Shape};
use tartarust_ipc::ControlId;

/// What can be clicked on a drawing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PartId {
    Control(ControlId),
    /// Of the Tartarus. It cannot be bound.
    Wheel,
    /// Changes between four and eight directions.
    AxisMode,
}

impl FromStr for PartId {
    type Err = <ControlId as FromStr>::Err;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Ok(match name {
            "wheel" => PartId::Wheel,
            "hub" => PartId::AxisMode,
            _ => PartId::Control(name.parse()?),
        })
    }
}

/// All lengths are in the units of the drawing's view box.
#[derive(Debug)]
pub struct Part {
    pub id: PartId,
    /// Where its label belongs, and how far that is tilted.
    pub center: Point,
    pub angle_degrees: f64,
    /// Height of the number that is printed on it, or 0.
    pub number_size: f64,
    pub outline: BezPath,
}

/// One part per line: name, centre, angle, number size and the outline as SVG path data.
pub(super) fn parse_all(text: &str) -> Vec<Part> {
    text.lines()
        .map(|line| parse(line).unwrap_or_else(|| panic!("a broken part: {line}")))
        .collect()
}

fn parse(line: &str) -> Option<Part> {
    let mut fields = line.splitn(6, ' ');
    let id = fields.next()?.parse().ok()?;
    let mut number = || fields.next()?.parse::<f64>().ok();
    let center = Point::new(number()?, number()?);
    let angle_degrees = number()?;
    let number_size = number()?;
    let outline = BezPath::from_svg(fields.next()?).ok()?;
    Some(Part {
        id,
        center,
        angle_degrees,
        number_size,
        outline,
    })
}

/// The topmost part at `point`.
pub fn at(parts: &[Part], point: Point) -> Option<PartId> {
    let part = parts
        .iter()
        .rev()
        .find(|part| part.outline.contains(point))?;
    Some(part.id)
}
