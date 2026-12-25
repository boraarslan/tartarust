//! What is held, and what that types.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Instant;

use evdev::{InputEvent, KeyCode, KeyEvent};

use tartarust_ipc::config::{Config, SecondStep};
use tartarust_ipc::model::{BindAction, DeviceAction, Macro, NagaProfile, Profile, ThumbAxisMode};
use tartarust_ipc::names::{MacroName, ProfileName};
use tartarust_protocol::control::{ControlId, NagaControl, RemappedDevice, ThumbDirection};

use crate::controls::{ControlEvent, HoldKey, LinkKind, Stage, own_key};
use crate::macros::{MacroEvent, Playback, Progress};
use crate::thumb_pad::{DirectionChange, ThumbPad};

/// Events that the desktop sees as one. uinput appends the closing `SYN_REPORT`.
pub type Frame = Vec<InputEvent>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCommand {
    /// Of the device whose control was pressed.
    SwitchProfile(RemappedDevice, ProfileName),
    LaunchProgram(Vec<String>),
    ChangeMouse(DeviceAction),
    /// What the scroll mode button does by itself.
    ChangeScrollModeLikeButton,
}

/// What a special button does without a bind. As soon as one of its layers has one, it only sends a key
/// to the driver, which then has to do this for the other layer. The mouse has no commands for what the
/// other buttons do.
fn usual_work(control: ControlId) -> Option<KeyCommand> {
    match control {
        ControlId::Naga(NagaControl::DpiUp) => {
            Some(KeyCommand::ChangeMouse(DeviceAction::DpiStageUp))
        }
        ControlId::Naga(NagaControl::DpiDown) => {
            Some(KeyCommand::ChangeMouse(DeviceAction::DpiStageDown))
        }
        ControlId::Naga(NagaControl::ScrollMode) => Some(KeyCommand::ChangeScrollModeLikeButton),
        _ => None,
    }
}

#[derive(Debug, Default)]
pub struct KeyOutcome {
    /// A bind is one frame, and so is every step of a macro. libinput compares mouse
    /// buttons only at the end of a frame, so a click within one would be lost.
    pub frames: Vec<Frame>,
    pub commands: Vec<KeyCommand>,
}

/// What the controls do now.
#[derive(Clone, Copy)]
pub struct Keymap<'config> {
    keypad: &'config Profile,
    naga: &'config NagaProfile,
    macros: &'config BTreeMap<MacroName, Macro>,
}

impl<'config> Keymap<'config> {
    /// With the active profile of each device.
    pub fn new(
        config: &'config Config,
        keypad_profile: &ProfileName,
        naga_profile: &ProfileName,
    ) -> Self {
        Keymap {
            keypad: &config.tartarus.profiles[keypad_profile],
            naga: &config.naga.profiles[naga_profile],
            macros: &config.macros,
        }
    }

    fn bind(&self, control: ControlId, is_hypershift_held: bool) -> Option<&'config BindAction> {
        let (base, hypershift) = match control.device() {
            RemappedDevice::Tartarus => (&self.keypad.base, &self.keypad.hypershift),
            RemappedDevice::Naga => (&self.naga.base, &self.naga.hypershift),
        };
        hypershift
            .get(&control)
            .filter(|_| is_hypershift_held)
            .or_else(|| base.get(&control))
    }

    fn second_step(&self, control: ControlId) -> Option<SecondStep> {
        match control {
            ControlId::Grid(key) => self.keypad.actuation_of(key).second_step,
            _ => None,
        }
    }
}

/// What a key that is down has started.
#[derive(Default)]
struct Hold {
    outputs: Vec<KeyCode>,
    /// For when the key goes down further.
    second_step: Option<KeyCode>,
}

#[derive(Default)]
pub struct KeyMachine {
    /// A set, so that releasing one of two Hypershift keys leaves the layer active.
    hypershift_held_by: HashSet<HoldKey>,
    /// A press resolves its bind once and the release replays these outputs, so a profile
    /// or layer change in between cannot strand a key.
    held: HashMap<HoldKey, Hold>,
    /// An output held by several controls or macros goes up with the last one.
    output_counts: HashMap<KeyCode, u32>,
    playbacks: Vec<Playback>,
    thumb_pad: ThumbPad,
}

impl KeyMachine {
    pub fn is_hypershift_held(&self) -> bool {
        !self.hypershift_held_by.is_empty()
    }

    /// `now` is an argument so that tests can play macros without waiting.
    pub fn on_control(&mut self, event: ControlEvent, now: Instant, keymap: Keymap) -> KeyOutcome {
        let mut outcome = KeyOutcome::default();
        match (event.key.control, event.is_down) {
            (ControlId::Thumb(direction), is_down) => {
                let diagonals = self.bound_diagonals(keymap);
                let changes = self
                    .thumb_pad
                    .on_switch(direction, is_down, now, &diagonals);
                self.follow_thumb_pad(changes, now, keymap, &mut outcome);
            }
            (_, true) => self.on_press(event.key, now, keymap, &mut outcome),
            (_, false) => self.on_release(event.key, &mut outcome),
        }
        outcome
    }

    /// When a macro step or a decision about the thumb pad is due. [`KeyMachine::run_due`] has to
    /// be called then.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.playbacks
            .iter()
            .map(|playback| playback.due)
            .chain(self.thumb_pad.next_deadline())
            .min()
    }

    pub fn run_due(&mut self, now: Instant, keymap: Keymap) -> KeyOutcome {
        let mut outcome = KeyOutcome::default();
        for playback in std::mem::take(&mut self.playbacks) {
            self.play(playback, now, &mut outcome.frames);
        }

        let diagonals = self.bound_diagonals(keymap);
        let changes = self.thumb_pad.run_due(now, &diagonals);
        self.follow_thumb_pad(changes, now, keymap, &mut outcome);
        outcome
    }

    /// Everything that the link holds goes up, its macros included. The other links keep theirs.
    pub fn release_link(&mut self, link: LinkKind) -> Frame {
        if link == LinkKind::Keypad {
            self.thumb_pad = ThumbPad::default();
        }
        self.hypershift_held_by.retain(|key| key.link != link);

        let macro_keys = self
            .playbacks
            .extract_if(.., |playback| playback.started_by.link == link)
            .flat_map(Playback::into_held_keys);
        let held_keys = self
            .held
            .extract_if(|key, _| key.link == link)
            .flat_map(|(_, hold)| hold.outputs.into_iter().rev());
        let outputs: Vec<KeyCode> = macro_keys.chain(held_keys).collect();

        let mut frame = Frame::new();
        for code in outputs {
            self.release_output(code, &mut frame);
        }
        frame
    }

    fn bound_diagonals(&self, keymap: Keymap) -> Vec<ThumbDirection> {
        if keymap.keypad.thumb_axis_mode == ThumbAxisMode::Four {
            return Vec::new();
        }
        let is_bound = |direction: &ThumbDirection| {
            let control = ControlId::Thumb(*direction);
            let bind = keymap.bind(control, self.is_hypershift_held());
            !matches!(bind, None | Some(BindAction::Passthrough))
        };
        let mut diagonals = ThumbDirection::DIAGONALS.to_vec();
        diagonals.retain(is_bound);
        diagonals
    }

    fn follow_thumb_pad(
        &mut self,
        changes: Vec<DirectionChange>,
        now: Instant,
        keymap: Keymap,
        outcome: &mut KeyOutcome,
    ) {
        let key = |direction| HoldKey::keypad(ControlId::Thumb(direction));
        for change in changes {
            match change {
                DirectionChange::Press(direction) => {
                    self.on_press(key(direction), now, keymap, outcome);
                }
                DirectionChange::Release(direction) => self.on_release(key(direction), outcome),
            }
        }
    }

    /// Plays the due steps and keeps the macro if it is not over.
    fn play(&mut self, mut playback: Playback, now: Instant, frames: &mut Vec<Frame>) {
        loop {
            let mut frame = Frame::new();
            match playback.advance(now) {
                Progress::Event(MacroEvent::Press(code)) => self.press_output(code, &mut frame),
                Progress::Event(MacroEvent::Release(code)) => self.release_output(code, &mut frame),
                Progress::Waiting => return self.playbacks.push(playback),
                Progress::Over => return self.end(playback, frames),
            }
            push_frame(frames, frame);
        }
    }

    fn end(&mut self, playback: Playback, frames: &mut Vec<Frame>) {
        let mut frame = Frame::new();
        for code in playback.into_held_keys() {
            self.release_output(code, &mut frame);
        }
        push_frame(frames, frame);
    }

    fn on_press(&mut self, key: HoldKey, now: Instant, keymap: Keymap, outcome: &mut KeyOutcome) {
        if self.held.contains_key(&key) {
            return;
        }

        let mut hold = Hold::default();
        if key.stage == Stage::Second {
            let first = HoldKey {
                stage: Stage::First,
                ..key
            };
            let first = self.held.get(&first);
            hold.outputs
                .extend(first.and_then(|first| first.second_step));
            return self.hold(key, hold, outcome);
        }
        let bind = keymap.bind(key.control, self.is_hypershift_held());
        if bind != Some(&BindAction::Disable) {
            let second_step = keymap.second_step(key.control);
            hold.second_step = second_step.map(|step| step.key.code());
        }

        // Before any bind is looked up, so that it also works after a profile switch.
        let stopped: Vec<Playback> = self
            .playbacks
            .extract_if(.., |playback| playback.started_by == key)
            .collect();
        if !stopped.is_empty() {
            for playback in stopped {
                self.end(playback, &mut outcome.frames);
            }
            return self.hold(key, hold, outcome);
        }

        match bind {
            Some(BindAction::Hypershift) => {
                self.hypershift_held_by.insert(key);
            }
            Some(BindAction::Key { keys }) => {
                hold.outputs.extend(keys.iter().map(|key| key.code()));
            }
            Some(BindAction::MouseButton { button }) => hold.outputs.push(button.code()),
            Some(BindAction::Macro { name }) => match keymap.macros.get(name) {
                Some(definition) => {
                    let playback = Playback::new(&definition.steps, key, now);
                    self.play(playback, now, &mut outcome.frames);
                }
                None => tracing::warn!(%name, "bind references undefined macro"),
            },
            Some(BindAction::SwitchProfile { name }) => {
                outcome.commands.push(KeyCommand::SwitchProfile(
                    key.control.device(),
                    name.clone(),
                ));
            }
            Some(BindAction::LaunchProgram { command }) => {
                outcome
                    .commands
                    .push(KeyCommand::LaunchProgram(command.clone()));
            }
            Some(BindAction::Device(action)) => {
                outcome.commands.push(KeyCommand::ChangeMouse(*action));
            }
            Some(BindAction::Disable) => {}
            Some(BindAction::Passthrough) | None => {
                hold.outputs.extend(own_key(key.control));
                outcome.commands.extend(usual_work(key.control));
            }
        }
        self.hold(key, hold, outcome);
    }

    fn hold(&mut self, key: HoldKey, hold: Hold, outcome: &mut KeyOutcome) {
        let mut frame = Frame::new();
        for code in &hold.outputs {
            self.press_output(*code, &mut frame);
        }
        push_frame(&mut outcome.frames, frame);
        self.held.insert(key, hold);
    }

    fn on_release(&mut self, key: HoldKey, outcome: &mut KeyOutcome) {
        self.hypershift_held_by.remove(&key);

        let mut frame = Frame::new();
        let hold = self.held.remove(&key).unwrap_or_default();
        for code in hold.outputs.into_iter().rev() {
            self.release_output(code, &mut frame);
        }
        push_frame(&mut outcome.frames, frame);
    }

    fn press_output(&mut self, code: KeyCode, frame: &mut Frame) {
        let count = self.output_counts.entry(code).or_insert(0);
        if *count == 0 {
            frame.push(*KeyEvent::new(code, 1));
        }
        *count += 1;
    }

    fn release_output(&mut self, code: KeyCode, frame: &mut Frame) {
        if let Some(count) = self.output_counts.get_mut(&code) {
            *count -= 1;
            if *count == 0 {
                frame.push(*KeyEvent::new(code, 0));
                self.output_counts.remove(&code);
            }
        }
    }
}

fn push_frame(frames: &mut Vec<Frame>, frame: Frame) {
    if !frame.is_empty() {
        frames.push(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tartarust_ipc::MouseLink;
    use tartarust_protocol::control::GridKey;

    fn event(key: HoldKey, is_down: bool) -> ControlEvent {
        ControlEvent { key, is_down }
    }

    fn typed(frame: &Frame) -> Vec<(u16, i32)> {
        frame
            .iter()
            .map(|event| (event.code(), event.value()))
            .collect()
    }

    /// Both links press the same control, which types KEY_1.
    #[test]
    fn links_share_no_holds() {
        let config = Config::default_single();
        let keymap = Keymap::new(&config, &"default".into(), &"default".into());
        let mut keys = KeyMachine::default();
        let now = Instant::now();
        let on_keypad = HoldKey::keypad(ControlId::Grid(GridKey::at(0).unwrap()));
        let on_mouse = HoldKey {
            link: LinkKind::Mouse(MouseLink::Cable),
            ..on_keypad
        };

        let first = keys.on_control(event(on_keypad, true), now, keymap);
        assert_eq!(typed(&first.frames.concat()), [(KeyCode::KEY_1.0, 1)]);
        let second = keys.on_control(event(on_mouse, true), now, keymap);
        assert!(second.frames.is_empty(), "the key is down already");

        assert!(keys.release_link(LinkKind::Keypad).is_empty());
        let released = keys.on_control(event(on_mouse, false), now, keymap);
        assert_eq!(typed(&released.frames.concat()), [(KeyCode::KEY_1.0, 0)]);
    }
}
