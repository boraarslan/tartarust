//! The thumb pad has four switches. In eight-way mode two of them pressed together are a diagonal with
//! a bind of its own.

use std::time::{Duration, Instant};

use tartarust_protocol::control::ThumbDirection;

/// The two switches of a diagonal go down up to 32 ms apart and up to 17 ms apart up again (recorded).
const SECOND_SWITCH_DELAY: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionChange {
    Press(ThumbDirection),
    Release(ThumbDirection),
}

#[derive(Default)]
pub struct ThumbPad {
    switches_down: Vec<ThumbDirection>,
    /// The directions, diagonals included, whose bind is held.
    active: Vec<ThumbDirection>,
    /// Until then a single switch may still become a diagonal, or the rest of one may go up.
    undecided_until: Option<Instant>,
}

impl ThumbPad {
    pub fn next_deadline(&self) -> Option<Instant> {
        self.undecided_until
    }

    /// `diagonals` are the ones that have a bind. The others are just their two directions, and a
    /// direction without such a neighbour acts at once.
    pub fn on_switch(
        &mut self,
        switch: ThumbDirection,
        is_down: bool,
        now: Instant,
        diagonals: &[ThumbDirection],
    ) -> Vec<DirectionChange> {
        if self.switches_down.contains(&switch) == is_down {
            return Vec::new();
        }
        if is_down {
            self.switches_down.push(switch);
        } else {
            self.switches_down.retain(|down| *down != switch);
        }

        let was_undecided = self.undecided_until.take().is_some();
        if self.switches_down.is_empty() && was_undecided && self.active.is_empty() {
            // A tap that was over before the delay.
            return vec![
                DirectionChange::Press(switch),
                DirectionChange::Release(switch),
            ];
        }
        if let [switch] = self.switches_down[..]
            && !self.active.contains(&switch)
            && self.may_belong_to_a_diagonal(switch, diagonals)
        {
            self.undecided_until = Some(now + SECOND_SWITCH_DELAY);
            return Vec::new();
        }
        self.follow_switches(diagonals)
    }

    pub fn run_due(&mut self, now: Instant, diagonals: &[ThumbDirection]) -> Vec<DirectionChange> {
        if self.undecided_until.is_none_or(|deadline| deadline > now) {
            return Vec::new();
        }
        self.undecided_until = None;
        self.follow_switches(diagonals)
    }

    fn may_belong_to_a_diagonal(
        &self,
        switch: ThumbDirection,
        diagonals: &[ThumbDirection],
    ) -> bool {
        let belongs = |diagonal: &ThumbDirection| {
            let switches = diagonal.switches();
            switches.is_some_and(|switches| switches.contains(&switch))
        };
        let is_diagonal_held = self.active.iter().any(|held| held.switches().is_some());
        is_diagonal_held || diagonals.iter().any(belongs)
    }

    fn follow_switches(&mut self, diagonals: &[ThumbDirection]) -> Vec<DirectionChange> {
        let mut wanted = self.switches_down.clone();
        let pressed_diagonal = diagonals.iter().find_map(|diagonal| {
            let switches = diagonal.switches()?;
            let is_pressed = switches.iter().all(|switch| wanted.contains(switch));
            is_pressed.then_some((diagonal, switches))
        });
        if let Some((diagonal, switches)) = pressed_diagonal {
            wanted.retain(|direction| !switches.contains(direction));
            wanted.push(*diagonal);
        }

        let previous = std::mem::replace(&mut self.active, wanted.clone());
        let releases = previous
            .iter()
            .filter(|direction| !wanted.contains(direction))
            .map(|direction| DirectionChange::Release(*direction));
        let presses = wanted
            .iter()
            .filter(|direction| !previous.contains(direction))
            .map(|direction| DirectionChange::Press(*direction));
        releases.chain(presses).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::DirectionChange::{Press, Release};
    use super::*;

    const UP_RIGHT: ThumbDirection = ThumbDirection::UpRight;

    /// Feeds switches at given milliseconds and returns every change with its time.
    fn play(
        events: &[(u64, ThumbDirection, bool)],
        diagonals: &[ThumbDirection],
    ) -> Vec<(u64, DirectionChange)> {
        let start = Instant::now();
        let mut pad = ThumbPad::default();
        let mut changes = Vec::new();
        let mut events = events.iter().peekable();

        for milliseconds in 0..1000 {
            let now = start + Duration::from_millis(milliseconds);
            let mut happened = pad.run_due(now, diagonals);
            while let Some((_, switch, is_down)) = events.next_if(|event| event.0 == milliseconds) {
                happened.extend(pad.on_switch(*switch, *is_down, now, diagonals));
            }
            changes.extend(happened.into_iter().map(|change| (milliseconds, change)));
        }
        assert_eq!(pad.next_deadline(), None);
        changes
    }

    #[test]
    fn two_switches_are_one_diagonal() {
        let events = [
            (0, ThumbDirection::Up, true),
            (32, ThumbDirection::Right, true),
            (400, ThumbDirection::Right, false),
            (417, ThumbDirection::Up, false),
        ];
        assert_eq!(
            play(&events, &[UP_RIGHT]),
            [(32, Press(UP_RIGHT)), (417, Release(UP_RIGHT))]
        );
    }

    #[test]
    fn without_a_bind_a_diagonal_is_its_two_directions_at_once() {
        let events = [
            (0, ThumbDirection::Up, true),
            (11, ThumbDirection::Right, true),
            (400, ThumbDirection::Right, false),
            (407, ThumbDirection::Up, false),
        ];
        let expected = [
            (0, Press(ThumbDirection::Up)),
            (11, Press(ThumbDirection::Right)),
            (400, Release(ThumbDirection::Right)),
            (407, Release(ThumbDirection::Up)),
        ];
        assert_eq!(play(&events, &[]), expected);
        assert_eq!(
            play(&events[..1], &[ThumbDirection::DownLeft]),
            [(0, Press(ThumbDirection::Up))],
            "a bound diagonal on the other side delays nothing"
        );
    }

    #[test]
    fn a_single_direction_next_to_a_bound_diagonal_waits_or_taps() {
        let hold = [
            (0, ThumbDirection::Up, true),
            (300, ThumbDirection::Up, false),
        ];
        assert_eq!(
            play(&hold, &[UP_RIGHT]),
            [
                (40, Press(ThumbDirection::Up)),
                (300, Release(ThumbDirection::Up))
            ]
        );
        let tap = [
            (0, ThumbDirection::Up, true),
            (25, ThumbDirection::Up, false),
        ];
        assert_eq!(
            play(&tap, &[UP_RIGHT]),
            [
                (25, Press(ThumbDirection::Up)),
                (25, Release(ThumbDirection::Up))
            ]
        );
    }

    #[test]
    fn rolling_the_thumb_moves_from_one_direction_to_the_next() {
        let events = [
            (0, ThumbDirection::Up, true),
            (200, ThumbDirection::Right, true),
            (400, ThumbDirection::Up, false),
            (600, ThumbDirection::Right, false),
        ];
        assert_eq!(
            play(&events, &[UP_RIGHT]),
            [
                (40, Press(ThumbDirection::Up)),
                (200, Release(ThumbDirection::Up)),
                (200, Press(UP_RIGHT)),
                (440, Release(UP_RIGHT)),
                (440, Press(ThumbDirection::Right)),
                (600, Release(ThumbDirection::Right)),
            ]
        );
    }

    /// As when the diagonal switches to a profile that has no bind for it.
    #[test]
    fn a_diagonal_ends_as_one_even_if_its_bind_is_gone() {
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let mut pad = ThumbPad::default();
        pad.on_switch(ThumbDirection::Up, true, at(0), &[UP_RIGHT]);
        assert_eq!(
            pad.on_switch(ThumbDirection::Right, true, at(5), &[UP_RIGHT]),
            [Press(UP_RIGHT)]
        );

        assert!(
            pad.on_switch(ThumbDirection::Right, false, at(300), &[])
                .is_empty()
        );
        assert_eq!(
            pad.on_switch(ThumbDirection::Up, false, at(306), &[]),
            [Release(UP_RIGHT)]
        );
    }

    /// A recorded press: the second switch lost contact for 2 ms.
    #[test]
    fn a_bouncing_switch_does_not_repeat_the_diagonal() {
        let down_right = ThumbDirection::DownRight;
        let events = [
            (0, ThumbDirection::Down, true),
            (14, ThumbDirection::Right, true),
            (26, ThumbDirection::Right, false),
            (28, ThumbDirection::Right, true),
            (400, ThumbDirection::Right, false),
            (401, ThumbDirection::Down, false),
        ];
        assert_eq!(
            play(&events, &[down_right]),
            [(14, Press(down_right)), (401, Release(down_right))]
        );
    }
}
