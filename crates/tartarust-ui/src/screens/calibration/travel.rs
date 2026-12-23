//! Pressure bytes shown as key travel.
//!
//! The device reports a raw byte and its real curve is unknown, so the depth is a linear
//! approximation over the switch's 4 mm stroke. The byte stays authoritative: a depth
//! between two bytes snaps to the nearer one.

use std::ops::RangeInclusive;

const FULL_TRAVEL_MILLIMETRES: f32 = 4.0;

pub fn to_millimetres(pressure: u8) -> f32 {
    f32::from(pressure) / 255.0 * FULL_TRAVEL_MILLIMETRES
}

/// Saturates at both ends of the stroke.
fn from_millimetres(depth: f32) -> u8 {
    (depth / FULL_TRAVEL_MILLIMETRES * 255.0).round() as u8
}

pub fn depth_text(pressure: u8) -> String {
    format!("{:.2}", to_millimetres(pressure))
}

pub fn range_text(range: &RangeInclusive<u8>) -> String {
    format!(
        "{}–{} mm",
        depth_text(*range.start()),
        depth_text(*range.end())
    )
}

/// `None` unless the text is a depth inside the range.
///
/// Compared in millimetres, because the conversion to a byte saturates: a typed 40 would
/// count as full travel while the user is still typing.
pub fn parse_exact(text: &str, range: &RangeInclusive<u8>) -> Option<u8> {
    let depth: f32 = text.trim().parse().ok()?;
    let accepted = to_millimetres(*range.start())..=to_millimetres(*range.end());
    accepted.contains(&depth).then(|| from_millimetres(depth))
}

/// The nearest value inside the range. `None` if the text is not a number.
pub fn parse_clamped(text: &str, range: &RangeInclusive<u8>) -> Option<u8> {
    let depth: f32 = text.trim().parse().ok()?;
    Some(from_millimetres(depth).clamp(*range.start(), *range.end()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depths_span_the_stroke() {
        assert_eq!(depth_text(0), "0.00");
        assert_eq!(depth_text(0x60), "1.51");
        assert_eq!(depth_text(148), "2.32");
        assert_eq!(depth_text(255), "4.00");
        assert_eq!(range_text(&(0..=254)), "0.00–3.98 mm");
    }

    #[test]
    fn every_byte_survives_the_round_trip() {
        for pressure in 0..=255u8 {
            assert_eq!(from_millimetres(to_millimetres(pressure)), pressure);
        }
    }

    #[test]
    fn depths_outside_the_stroke_saturate() {
        assert_eq!(from_millimetres(-1.0), 0);
        assert_eq!(from_millimetres(99.0), 255);
        assert_eq!(from_millimetres(to_millimetres(100) + 0.004), 100);
    }

    #[test]
    fn only_a_committed_depth_is_clamped() {
        let range = 1..=255;
        assert_eq!(parse_exact("40", &range), None);
        assert_eq!(parse_clamped("40", &range), Some(255));
        assert_eq!(parse_exact("2.32", &range), Some(148));
        assert_eq!(parse_clamped("0", &range), Some(1));
        for unfinished in ["", "-", "abc"] {
            assert_eq!(parse_exact(unfinished, &range), None);
            assert_eq!(parse_clamped(unfinished, &range), None);
        }
    }
}
