//! The thumb pad has four switches. In eight-way mode two of them pressed together are a diagonal with
//! a bind of its own.

use std::time::{Duration, Instant};

use evdev::KeyCode;

/// Binds name a diagonal by a key that the keypad itself never sends. Keep in step with
/// `KeyId::evdev_name` in tartarust-ui.
pub const DIAGONALS: [(KeyCode, [KeyCode; 2]); 4] = [
    (KeyCode::KEY_HOME, [KeyCode::KEY_UP, KeyCode::KEY_LEFT]),
    (KeyCode::KEY_PAGEUP, [KeyCode::KEY_UP, KeyCode::KEY_RIGHT]),
    (KeyCode::KEY_END, [KeyCode::KEY_DOWN, KeyCode::KEY_LEFT]),
    (
        KeyCode::KEY_PAGEDOWN,
        [KeyCode::KEY_DOWN, KeyCode::KEY_RIGHT],
    ),
];

/// The two switches of a diagonal go down up to 32 ms apart and up to 17 ms apart up again (recorded).
const SECOND_SWITCH_DELAY: Duration = Duration::from_millis(40);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionChange {
    Press(KeyCode),
    Release(KeyCode),
}

#[derive(Default)]
pub struct ThumbPad {
    switches_down: Vec<KeyCode>,
    /// The directions, diagonals included, whose bind is held.
    active: Vec<KeyCode>,
    /// Until then a single switch may still become a diagonal, or the rest of one may go up.
    undecided_until: Option<Instant>,
}

pub fn is_switch(code: KeyCode) -> bool {
    DIAGONALS
        .iter()
        .any(|(_, switches)| switches.contains(&code))
}

impl ThumbPad {
    pub fn next_deadline(&self) -> Option<Instant> {
        self.undecided_until
    }

    /// `diagonals` are the ones that have a bind. The others are just their two directions, and a
    /// direction without such a neighbour acts at once.
    pub fn on_switch(
        &mut self,
        code: KeyCode,
        is_down: bool,
        now: Instant,
        diagonals: &[KeyCode],
    ) -> Vec<DirectionChange> {
        if self.switches_down.contains(&code) == is_down {
            return Vec::new();
        }
        if is_down {
            self.switches_down.push(code);
        } else {
            self.switches_down.retain(|switch| *switch != code);
        }

        let was_undecided = self.undecided_until.take().is_some();
        if self.switches_down.is_empty() && was_undecided && self.active.is_empty() {
            // A tap that was over before the delay.
            return vec![DirectionChange::Press(code), DirectionChange::Release(code)];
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

    pub fn run_due(&mut self, now: Instant, diagonals: &[KeyCode]) -> Vec<DirectionChange> {
        if self.undecided_until.is_none_or(|deadline| deadline > now) {
            return Vec::new();
        }
        self.undecided_until = None;
        self.follow_switches(diagonals)
    }

    fn may_belong_to_a_diagonal(&self, switch: KeyCode, diagonals: &[KeyCode]) -> bool {
        DIAGONALS.iter().any(|(diagonal, switches)| {
            self.active.contains(diagonal)
                || (switches.contains(&switch) && diagonals.contains(diagonal))
        })
    }

    fn follow_switches(&mut self, diagonals: &[KeyCode]) -> Vec<DirectionChange> {
        let mut wanted = self.switches_down.clone();
        let pressed_diagonal = DIAGONALS.iter().find(|(diagonal, switches)| {
            diagonals.contains(diagonal) && switches.iter().all(|switch| wanted.contains(switch))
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

    const UP_RIGHT: KeyCode = KeyCode::KEY_PAGEUP;

    /// Feeds switches at given milliseconds and returns every change with its time.
    fn play(events: &[(u64, KeyCode, bool)], diagonals: &[KeyCode]) -> Vec<(u64, DirectionChange)> {
        let start = Instant::now();
        let mut pad = ThumbPad::default();
        let mut changes = Vec::new();
        let mut events = events.iter().peekable();

        for milliseconds in 0..1000 {
            let now = start + Duration::from_millis(milliseconds);
            let mut happened = pad.run_due(now, diagonals);
            while let Some((_, code, is_down)) = events.next_if(|event| event.0 == milliseconds) {
                happened.extend(pad.on_switch(*code, *is_down, now, diagonals));
            }
            changes.extend(happened.into_iter().map(|change| (milliseconds, change)));
        }
        assert_eq!(pad.next_deadline(), None);
        changes
    }

    #[test]
    fn two_switches_are_one_diagonal() {
        let events = [
            (0, KeyCode::KEY_UP, true),
            (32, KeyCode::KEY_RIGHT, true),
            (400, KeyCode::KEY_RIGHT, false),
            (417, KeyCode::KEY_UP, false),
        ];
        assert_eq!(
            play(&events, &[UP_RIGHT]),
            [(32, Press(UP_RIGHT)), (417, Release(UP_RIGHT))]
        );
    }

    #[test]
    fn without_a_bind_a_diagonal_is_its_two_directions_at_once() {
        let events = [
            (0, KeyCode::KEY_UP, true),
            (11, KeyCode::KEY_RIGHT, true),
            (400, KeyCode::KEY_RIGHT, false),
            (407, KeyCode::KEY_UP, false),
        ];
        let expected = [
            (0, Press(KeyCode::KEY_UP)),
            (11, Press(KeyCode::KEY_RIGHT)),
            (400, Release(KeyCode::KEY_RIGHT)),
            (407, Release(KeyCode::KEY_UP)),
        ];
        assert_eq!(play(&events, &[]), expected);
        assert_eq!(
            play(&events[..1], &[KeyCode::KEY_END]),
            [(0, Press(KeyCode::KEY_UP))],
            "a bound diagonal on the other side delays nothing"
        );
    }

    #[test]
    fn a_single_direction_next_to_a_bound_diagonal_waits_or_taps() {
        let hold = [(0, KeyCode::KEY_UP, true), (300, KeyCode::KEY_UP, false)];
        assert_eq!(
            play(&hold, &[UP_RIGHT]),
            [
                (40, Press(KeyCode::KEY_UP)),
                (300, Release(KeyCode::KEY_UP))
            ]
        );
        let tap = [(0, KeyCode::KEY_UP, true), (25, KeyCode::KEY_UP, false)];
        assert_eq!(
            play(&tap, &[UP_RIGHT]),
            [(25, Press(KeyCode::KEY_UP)), (25, Release(KeyCode::KEY_UP))]
        );
    }

    #[test]
    fn rolling_the_thumb_moves_from_one_direction_to_the_next() {
        let events = [
            (0, KeyCode::KEY_UP, true),
            (200, KeyCode::KEY_RIGHT, true),
            (400, KeyCode::KEY_UP, false),
            (600, KeyCode::KEY_RIGHT, false),
        ];
        assert_eq!(
            play(&events, &[UP_RIGHT]),
            [
                (40, Press(KeyCode::KEY_UP)),
                (200, Release(KeyCode::KEY_UP)),
                (200, Press(UP_RIGHT)),
                (440, Release(UP_RIGHT)),
                (440, Press(KeyCode::KEY_RIGHT)),
                (600, Release(KeyCode::KEY_RIGHT)),
            ]
        );
    }

    /// As when the diagonal switches to a profile that has no bind for it.
    #[test]
    fn a_diagonal_ends_as_one_even_if_its_bind_is_gone() {
        let start = Instant::now();
        let at = |milliseconds| start + Duration::from_millis(milliseconds);
        let mut pad = ThumbPad::default();
        pad.on_switch(KeyCode::KEY_UP, true, at(0), &[UP_RIGHT]);
        assert_eq!(
            pad.on_switch(KeyCode::KEY_RIGHT, true, at(5), &[UP_RIGHT]),
            [Press(UP_RIGHT)]
        );

        assert!(
            pad.on_switch(KeyCode::KEY_RIGHT, false, at(300), &[])
                .is_empty()
        );
        assert_eq!(
            pad.on_switch(KeyCode::KEY_UP, false, at(306), &[]),
            [Release(UP_RIGHT)]
        );
    }

    /// A recorded press: the second switch lost contact for 2 ms.
    #[test]
    fn a_bouncing_switch_does_not_repeat_the_diagonal() {
        let down_right = KeyCode::KEY_PAGEDOWN;
        let events = [
            (0, KeyCode::KEY_DOWN, true),
            (14, KeyCode::KEY_RIGHT, true),
            (26, KeyCode::KEY_RIGHT, false),
            (28, KeyCode::KEY_RIGHT, true),
            (400, KeyCode::KEY_RIGHT, false),
            (401, KeyCode::KEY_DOWN, false),
        ];
        assert_eq!(
            play(&events, &[down_right]),
            [(14, Press(down_right)), (401, Release(down_right))]
        );
    }
}
