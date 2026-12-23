use std::time::{Duration, Instant};

use tartarust_ipc::GridKey;

/// How much of the remaining distance a fill covers in one frame at 60 Hz.
const GLIDE_FRACTION: f32 = 0.35;
const GLIDE_FRAME: Duration = Duration::from_micros(16_667);

/// The pressures on screen, which glide towards the real ones. These arrive at another pace than
/// the display draws, so showing them directly would stutter.
#[derive(Default)]
pub struct PressureAnimation {
    /// Like in the pressure report. Empty while there is none.
    levels: Vec<f32>,
    /// While something moves.
    last_frame: Option<Instant>,
}

impl PressureAnimation {
    /// Returns whether anything is still moving. Moves as fast on every display.
    pub fn advance(&mut self, pressures: &[u8], now: Instant) -> bool {
        let elapsed = match self.last_frame {
            Some(last_frame) => now.duration_since(last_frame),
            None => GLIDE_FRAME,
        };
        let frames = elapsed.as_secs_f32() / GLIDE_FRAME.as_secs_f32();
        let fraction = 1.0 - (1.0 - GLIDE_FRACTION).powf(frames);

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
                *level += distance * fraction;
                moving = true;
            }
        }
        self.last_frame = moving.then_some(now);
        moving
    }

    pub fn level(&self, key: GridKey) -> u8 {
        let level = self.levels.get(key.index());
        level.map_or(0, |level| level.round() as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: usize = 0;

    fn level(animation: &PressureAnimation) -> u8 {
        animation.level(GridKey::at(KEY).unwrap())
    }

    /// The level after `duration` at this frame rate.
    fn level_after(duration: Duration, frames_per_second: u32) -> u8 {
        let start = Instant::now();
        let mut animation = PressureAnimation::default();
        animation.advance(&[0], start);
        animation.advance(&[200], start);
        let frame = Duration::from_secs(1) / frames_per_second;
        let frames = (duration.as_secs_f32() / frame.as_secs_f32()).round() as u32;
        for number in 1..=frames {
            animation.advance(&[200], start + frame * number);
        }
        level(&animation)
    }

    #[test]
    fn a_level_glides_to_its_target_and_stops() {
        assert_eq!(level_after(Duration::ZERO, 60), 70);
        assert_eq!(level_after(Duration::from_millis(400), 60), 200);

        let start = Instant::now();
        let mut animation = PressureAnimation::default();
        assert!(!animation.advance(&[0], start));
        assert!(animation.advance(&[200], start));
        // Close enough now, so the next frame is the last one.
        animation.advance(&[200], start + Duration::from_secs(1));
        assert!(!animation.advance(&[200], start + Duration::from_secs(2)));
        assert_eq!(level(&animation), 200);
    }

    #[test]
    fn it_glides_as_fast_on_a_faster_display() {
        let after = |frames_per_second| level_after(Duration::from_millis(50), frames_per_second);
        assert!(
            after(60).abs_diff(after(240)) <= 1,
            "{} {}",
            after(60),
            after(240)
        );
    }

    #[test]
    fn losing_the_daemon_clears_every_level() {
        let mut animation = PressureAnimation::default();
        animation.advance(&[200], Instant::now());
        animation.advance(&[], Instant::now());
        assert_eq!(level(&animation), 0);
    }
}
