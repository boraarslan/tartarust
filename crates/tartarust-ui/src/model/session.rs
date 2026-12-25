//! What the daemon last said and what it has not answered yet. Knows nothing of sockets, so the
//! rules can be tested without one.

use std::collections::VecDeque;

use async_channel::Sender;
use tartarust_ipc::{
    DaemonState, Edit, ProfileChange, Refusal, RemappedDevice, Request, ServerMessage, Settings,
    StoredSetting, UnsavedPart, WaitingSetting,
};

use super::AppState;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Live,
    /// The daemon runs, but it cannot read its config file.
    BrokenConfig {
        line: Option<usize>,
        reason: String,
    },
    Offline,
    OutdatedDaemon {
        /// Whether a restart brings its unsaved edits back.
        keeps_edits: bool,
    },
    OutdatedClient,
    /// For the screenshot harness. There is no daemon, and edits only change the sample.
    Sample,
}

/// Dropped without an answer when the connection ends.
pub type Reply = Sender<Result<(), Refusal>>;

struct Waiting {
    request: Request,
    reply: Option<Reply>,
}

#[derive(Default)]
pub struct Session {
    pub(super) daemon: Option<DaemonState>,
    /// The daemon answers one before it gets the next, so the first can be on its way already.
    waiting: VecDeque<Waiting>,
    sent_request: Option<u64>,
    request_count: u64,
    is_connected: bool,
    pressure_watcher: Option<Sender<Vec<u8>>>,
}

impl AppState {
    pub fn is_editable(&self) -> bool {
        matches!(self.link, Link::Live | Link::Sample)
    }

    /// Whether there is something to show. Until then `config` is a stand-in.
    pub fn has_settings(&self) -> bool {
        self.session
            .daemon
            .as_ref()
            .is_some_and(|daemon| matches!(daemon.settings, Settings::Loaded(_)))
    }

    pub fn on_connected(&mut self, daemon_build: String) {
        self.daemon_build = Some(daemon_build);
        self.start_failure = None;
        self.session.is_connected = true;
        self.enqueue(Request::Subscribe, None);
        if self.session.pressure_watcher.is_some() {
            self.enqueue(Request::WatchPressure { enabled: true }, None);
        }
    }

    /// Shows the last known state. Edits that were not answered are dropped, because nobody can
    /// tell whether they still fit what the daemon comes back with.
    pub fn on_disconnected(&mut self, link: Link) {
        self.link = link;
        self.refusal = None;
        self.session.is_connected = false;
        self.session.waiting.clear();
        self.session.sent_request = None;
        self.refresh();
    }

    /// Returns whether the request will be sent. An edit shows at once.
    pub fn submit(&mut self, request: Request, reply: Option<Reply>) -> bool {
        if !self.is_editable() {
            return false;
        }
        if let Request::Edit(edit) = &request {
            if let Err(refusal) = self.config.clone().apply(edit.clone()) {
                self.report(Err(refusal), reply);
                return false;
            }
            match edit {
                Edit::Profile {
                    device,
                    change: ProfileChange::Rename { name, new_name },
                } => {
                    let view = self.view_mut(*device);
                    if *name == view.opened_profile {
                        view.opened_profile = new_name.clone();
                    }
                }
                Edit::RenameMacro { name, new_name }
                    if self.open_macro().is_some_and(|(open, _)| open == name) =>
                {
                    self.selected_macro = Some(new_name.clone());
                }
                _ => {}
            }
        }

        match self.link {
            Link::Sample => self.change_sample(request),
            _ => self.enqueue(request, reply),
        }
        self.refresh();
        true
    }

    /// Sends the pressures to `watcher` until its other end is dropped.
    pub fn watch_pressure(&mut self, watcher: Sender<Vec<u8>>) {
        self.session.pressure_watcher = Some(watcher);
        if self.session.is_connected {
            self.enqueue(Request::WatchPressure { enabled: true }, None);
        }
    }

    /// The request to send now, with a number for [`Self::is_unanswered`].
    pub fn next_request(&mut self) -> Option<(u64, Request)> {
        if self.session.sent_request.is_some() {
            return None;
        }
        let request = self.session.waiting.front()?.request.clone();
        self.session.request_count += 1;
        self.session.sent_request = Some(self.session.request_count);
        Some((self.session.request_count, request))
    }

    pub fn is_unanswered(&self, request_number: u64) -> bool {
        self.session.sent_request == Some(request_number)
    }

    pub fn receive(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::State(state) => {
                self.link = match &state.settings {
                    Settings::Loaded(_) => Link::Live,
                    Settings::Invalid { line, reason } => Link::BrokenConfig {
                        line: *line,
                        reason: reason.clone(),
                    },
                };
                if !self.has_settings() {
                    self.keypad_view.opened_profile = state.active_profile.clone();
                    self.naga_view.opened_profile = state.naga.active_profile.clone();
                }
                self.session.daemon = Some(*state);
            }
            ServerMessage::Done => self.finish_request(Ok(())),
            ServerMessage::Refused { refusal } => self.finish_request(Err(refusal)),
            ServerMessage::Pressure { pressures } => return self.forward_pressures(pressures),
            ServerMessage::KeyDelays(_) => {}
        }
        self.refresh();
    }

    fn finish_request(&mut self, outcome: Result<(), Refusal>) {
        self.session.sent_request = None;
        if let Some(answered) = self.session.waiting.pop_front() {
            self.report(outcome, answered.reply);
        }
    }

    /// Whoever waits for the outcome also shows it.
    fn report(&mut self, outcome: Result<(), Refusal>, reply: Option<Reply>) {
        match reply {
            Some(reply) => {
                let _ = reply.try_send(outcome);
            }
            None => self.refusal = outcome.err(),
        }
    }

    fn forward_pressures(&mut self, pressures: Vec<u8>) {
        let watcher = self.session.pressure_watcher.as_ref();
        if watcher.is_some_and(|watcher| watcher.try_send(pressures).is_err()) {
            self.session.pressure_watcher = None;
            self.enqueue(Request::WatchPressure { enabled: false }, None);
        }
    }

    /// A slider sends more steps than the daemon has to see, so a step replaces the one before if
    /// that still waits. Only the last one, or an edit could overtake a save.
    fn enqueue(&mut self, request: Request, reply: Option<Reply>) {
        let unsent_from = usize::from(self.session.sent_request.is_some());
        let has_unsent = self.session.waiting.len() > unsent_from;
        match self.session.waiting.back_mut() {
            Some(last)
                if has_unsent
                    && reply.is_none()
                    && last.reply.is_none()
                    && replaces(&request, &last.request) =>
            {
                last.request = request;
            }
            _ => self.session.waiting.push_back(Waiting { request, reply }),
        }
    }

    /// Shows the daemon's state together with the requests that it has not answered.
    fn refresh(&mut self) {
        let Some(daemon) = &self.session.daemon else {
            return;
        };
        self.keypad = daemon.keypad.clone();
        self.naga = daemon.naga.clone();
        self.dock = daemon.dock.clone();
        self.problems = daemon.problems.clone();
        self.focus = daemon.focus.clone();
        let Settings::Loaded(config) = &daemon.settings else {
            return;
        };

        self.config = config.as_ref().clone();
        self.keypad_view.active_profile = daemon.active_profile.clone();
        self.naga_view.active_profile = daemon.naga.active_profile.clone();
        self.unsaved = daemon.unsaved.clone();
        let waiting = self.session.waiting.iter();
        let requests: Vec<Request> = waiting.map(|waiting| waiting.request.clone()).collect();
        for request in requests {
            match request {
                Request::Edit(edit) => {
                    let before = self.config.clone();
                    // Refused if the daemon's state already contains it, which is fine.
                    let is_new = self.config.apply(edit.clone()).is_ok();
                    self.unsaved.extend(self.config.differences(&before));
                    if let Edit::Profile {
                        device,
                        change: ProfileChange::Rename { name, new_name },
                    } = edit
                        && is_new
                        && name == self.view(device).active_profile
                    {
                        self.view_mut(device).active_profile = new_name;
                    }
                }
                Request::SelectProfile { device, profile } => {
                    self.view_mut(device).active_profile = profile;
                }
                Request::SetStored(setting) => {
                    self.unsaved.insert(UnsavedPart::MouseSettings);
                    wait_for_save(&mut self.naga.waiting, setting);
                }
                _ => {}
            }
        }

        for device in [RemappedDevice::Tartarus, RemappedDevice::Naga] {
            let view = self.view(device);
            if !self.config.has_profile(device, &view.opened_profile) {
                let active_profile = view.active_profile.clone();
                self.view_mut(device).opened_profile = active_profile;
            }
        }
    }

    fn change_sample(&mut self, request: Request) {
        let Some(sample) = &mut self.session.daemon else {
            return;
        };
        match (request, &mut sample.settings) {
            (Request::Edit(edit), Settings::Loaded(config)) => {
                let before = config.clone();
                let _ = config.apply(edit);
                sample.unsaved.extend(config.differences(&before));
            }
            (Request::SelectProfile { device, profile }, _) => match device {
                RemappedDevice::Tartarus => sample.active_profile = profile,
                RemappedDevice::Naga => sample.naga.active_profile = profile,
            },
            (Request::SetStored(setting), _) => {
                wait_for_save(&mut sample.naga.waiting, setting);
                sample.unsaved.insert(UnsavedPart::MouseSettings);
            }
            (Request::Save | Request::Discard, _) => {
                sample.naga.waiting.clear();
                sample.unsaved.clear();
            }
            _ => {}
        }
    }
}

/// At most one setting of each kind waits.
fn wait_for_save(waiting: &mut Vec<WaitingSetting>, setting: StoredSetting) {
    waiting.retain(|other| other.setting.kind() != setting.kind());
    waiting.push(WaitingSetting {
        setting,
        failure: None,
    });
}

/// Whether `request` sets everything that `earlier` sets.
fn replaces(request: &Request, earlier: &Request) -> bool {
    let (edit, earlier) = match (request, earlier) {
        (Request::Edit(edit), Request::Edit(earlier)) => (edit, earlier),
        (Request::SetStored(setting), Request::SetStored(earlier)) => {
            return setting.kind() == earlier.kind();
        }
        _ => return false,
    };
    match (edit, earlier) {
        (
            Edit::SetEffect { profile, .. },
            Edit::SetEffect {
                profile: earlier, ..
            },
        )
        | (
            Edit::SetBrightness { profile, .. },
            Edit::SetBrightness {
                profile: earlier, ..
            },
        ) => profile == earlier,
        (
            Edit::SetLiveEffect { target, .. },
            Edit::SetLiveEffect {
                target: earlier, ..
            },
        )
        | (
            Edit::SetLiveBrightness { target, .. },
            Edit::SetLiveBrightness {
                target: earlier, ..
            },
        ) => target == earlier,
        (
            Edit::SetActuation { profile, keys },
            Edit::SetActuation {
                profile: earlier,
                keys: earlier_keys,
            },
        ) => profile == earlier && earlier_keys.keys().all(|key| keys.contains_key(key)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use tartarust_ipc::{
        Config, FocusState, GridKey, KeyActuation, KeypadState, NagaPresence, NagaState,
    };

    fn of_keypad(change: ProfileChange) -> Edit {
        Edit::Profile {
            device: RemappedDevice::Tartarus,
            change,
        }
    }

    fn daemon_state(profile_names: &[&str], active_profile: &str) -> DaemonState {
        let mut config = Config::default_single();
        for name in profile_names {
            let edit = of_keypad(ProfileChange::Create {
                name: (*name).into(),
            });
            config.apply(edit).unwrap();
        }
        DaemonState {
            settings: Settings::Loaded(Box::new(config)),
            unsaved: BTreeSet::new(),
            active_profile: active_profile.into(),
            focus: FocusState::default(),
            keypad: KeypadState::default(),
            naga: NagaState {
                active_profile: "default".into(),
                presence: NagaPresence::Absent,
                mouse: None,
                waiting: Vec::new(),
            },
            dock: None,
            problems: Vec::new(),
        }
    }

    /// Connected to a daemon with the profiles “default” and “game”.
    fn connected(active_profile: &str) -> AppState {
        let mut state = AppState::new();
        state.on_connected("0.3.0".into());
        assert_eq!(sent(&mut state), Some(Request::Subscribe));
        receive_state(&mut state, daemon_state(&["game"], active_profile));
        state.receive(ServerMessage::Done);
        state
    }

    fn receive_state(state: &mut AppState, daemon: DaemonState) {
        state.receive(ServerMessage::State(Box::new(daemon)));
    }

    fn sent(state: &mut AppState) -> Option<Request> {
        state.next_request().map(|(_, request)| request)
    }

    fn brightness(profile: &str, brightness: u8) -> Request {
        Request::Edit(Edit::SetBrightness {
            profile: profile.into(),
            brightness,
        })
    }

    fn shown_brightness(state: &AppState) -> u8 {
        state.profile().lighting.brightness
    }

    #[test]
    fn it_opens_the_active_profile_and_shows_nothing_before() {
        let mut state = AppState::new();
        assert!(!state.has_settings());
        assert!(!state.submit(brightness("default", 1), None));
        assert_eq!(sent(&mut state), None);

        let state = connected("game");
        assert_eq!(state.link, Link::Live);
        assert_eq!(state.view(RemappedDevice::Tartarus).opened_profile, "game");
    }

    #[test]
    fn an_edit_shows_at_once_and_stays_until_the_daemon_has_it() {
        let mut state = connected("default");
        assert!(state.submit(brightness("default", 7), None));
        assert_eq!(shown_brightness(&state), 7);
        assert_eq!(state.unsaved, BTreeSet::from([UnsavedPart::Keypad]));

        // Someone else's change arrives before the answer.
        receive_state(&mut state, daemon_state(&["game", "other"], "default"));
        assert_eq!(shown_brightness(&state), 7);
        assert!(state.config.tartarus.profiles.contains_key("other"));
    }

    #[test]
    fn a_refused_edit_disappears_and_says_why() {
        let mut state = connected("default");
        state.submit(brightness("default", 7), None);
        sent(&mut state);
        let refusal = Refusal::DaemonFailed;
        state.receive(ServerMessage::Refused {
            refusal: refusal.clone(),
        });
        assert_eq!(shown_brightness(&state), 255);
        assert_eq!(state.refusal, Some(refusal));

        // The next one that works takes the message away.
        state.submit(brightness("default", 8), None);
        sent(&mut state);
        state.receive(ServerMessage::Done);
        assert_eq!(state.refusal, None);

        let taken = Request::Edit(of_keypad(ProfileChange::Create {
            name: "game".into(),
        }));
        assert!(!state.submit(taken, None), "refused without the daemon");
        assert_eq!(sent(&mut state), None);
        assert!(matches!(state.refusal, Some(Refusal::ProfileExists { .. })));
    }

    #[test]
    fn a_disconnect_drops_the_waiting_edits_and_blocks_new_ones() {
        let mut state = connected("default");
        let (reply_sender, reply) = async_channel::bounded(1);
        state.submit(brightness("default", 7), None);
        state.submit(Request::Save, Some(reply_sender));
        let (request_number, _) = state.next_request().unwrap();

        state.on_disconnected(Link::Offline);
        assert!(!state.is_unanswered(request_number));
        assert!(reply.try_recv().is_err_and(|error| error.is_closed()));
        assert_eq!(shown_brightness(&state), 255, "the last known state");
        assert!(state.has_settings());
        assert!(!state.submit(brightness("default", 8), None));

        state.on_connected("0.3.0".into());
        assert_eq!(sent(&mut state), Some(Request::Subscribe));
        state.receive(ServerMessage::Done);
        assert_eq!(sent(&mut state), None);
    }

    #[test]
    fn a_switch_on_the_keypad_does_not_change_the_opened_profile() {
        let mut state = connected("default");
        receive_state(&mut state, daemon_state(&["game"], "game"));
        assert_eq!(state.view(RemappedDevice::Tartarus).active_profile, "game");
        assert_eq!(
            state.view(RemappedDevice::Tartarus).opened_profile,
            "default"
        );

        // Unless it is gone.
        let mut without_default = daemon_state(&["game"], "game");
        let Settings::Loaded(config) = &mut without_default.settings else {
            unreachable!()
        };
        config.tartarus.profiles.remove("default");
        receive_state(&mut state, without_default);
        assert_eq!(state.view(RemappedDevice::Tartarus).opened_profile, "game");
    }

    #[test]
    fn only_steps_of_one_setting_that_still_wait_are_merged() {
        let mut state = connected("default");
        for level in 1..=5 {
            state.submit(brightness("default", level), None);
            if level == 1 {
                assert_eq!(sent(&mut state), Some(brightness("default", 1)));
            }
        }
        state.submit(Request::Save, None);
        state.submit(brightness("default", 6), None);
        state.submit(brightness("game", 7), None);

        let expected = [
            brightness("default", 5),
            Request::Save,
            brightness("default", 6),
            brightness("game", 7),
        ];
        for request in expected {
            assert_eq!(sent(&mut state), None, "one after the other");
            state.receive(ServerMessage::Done);
            assert_eq!(sent(&mut state), Some(request));
        }
    }

    #[test]
    fn a_calibration_step_replaces_only_one_with_the_same_keys() {
        let step = |profile: &str, indices: &[usize]| {
            let key = |&index: &usize| (GridKey::at(index).unwrap(), KeyActuation::default());
            Request::Edit(Edit::SetActuation {
                profile: profile.into(),
                keys: indices.iter().map(key).collect(),
            })
        };
        assert!(replaces(&step("game", &[1, 2]), &step("game", &[1, 2])));
        assert!(!replaces(&step("game", &[1]), &step("game", &[1, 2])));
        assert!(!replaces(&step("other", &[1]), &step("game", &[1])));
    }

    #[test]
    fn renamed_things_stay_open() {
        let mut state = connected("default");
        let rename = Request::Edit(of_keypad(ProfileChange::Rename {
            name: "default".into(),
            new_name: "desk".into(),
        }));
        state.submit(rename, None);
        assert_eq!(state.view(RemappedDevice::Tartarus).opened_profile, "desk");
        assert_eq!(state.view(RemappedDevice::Tartarus).active_profile, "desk");
        assert!(state.config.tartarus.profiles.contains_key("desk"));
    }

    #[test]
    fn a_broken_config_shows_where_and_blocks_edits() {
        let mut state = AppState::new();
        state.on_connected("0.3.0".into());
        let mut daemon = daemon_state(&[], "default");
        daemon.settings = Settings::Invalid {
            line: Some(3),
            reason: "expected `=`".into(),
        };
        receive_state(&mut state, daemon);
        assert!(matches!(
            state.link,
            Link::BrokenConfig { line: Some(3), .. }
        ));
        assert!(!state.has_settings());
        assert!(!state.is_editable());
    }

    #[test]
    fn pressures_are_watched_again_after_a_reconnect_until_nobody_listens() {
        let mut state = connected("default");
        let (watcher, pressures) = async_channel::unbounded();
        state.watch_pressure(watcher);
        let watch = |enabled| Some(Request::WatchPressure { enabled });
        assert_eq!(sent(&mut state), watch(true));

        state.on_disconnected(Link::Offline);
        state.on_connected("0.3.0".into());
        sent(&mut state);
        state.receive(ServerMessage::Done);
        assert_eq!(sent(&mut state), watch(true));
        state.receive(ServerMessage::Done);
        let message = ServerMessage::Pressure { pressures: vec![9] };
        state.receive(message.clone());
        assert_eq!(pressures.try_recv(), Ok(vec![9]));

        drop(pressures);
        state.receive(message);
        assert_eq!(sent(&mut state), watch(false));
    }

    #[test]
    fn each_device_has_its_own_profiles() {
        let mut state = AppState::sample();
        let (keypad, naga) = (RemappedDevice::Tartarus, RemappedDevice::Naga);
        assert_eq!(state.view(keypad).opened_profile, "Shooter");
        assert_eq!(state.view(naga).opened_profile, "Default");

        let rename = Request::Edit(Edit::Profile {
            device: naga,
            change: ProfileChange::Rename {
                name: "Default".into(),
                new_name: "Desk".into(),
            },
        });
        assert!(state.submit(rename, None));
        assert_eq!(state.view(naga).opened_profile, "Desk");
        assert!(state.config.has_profile(keypad, &"Default".into()));
    }

    /// The Macros page shows the first macro until another one is picked.
    #[test]
    fn a_macro_that_is_only_shown_stays_open_when_it_is_renamed() {
        let mut state = connected("default");
        for name in ["Burst", "Combo"] {
            let edit = Edit::SetMacro {
                name: name.into(),
                steps: Vec::new(),
            };
            assert!(state.submit(Request::Edit(edit), None));
        }
        assert_eq!(state.selected_macro, None);
        let rename = Edit::RenameMacro {
            name: "Burst".into(),
            new_name: "Reload".into(),
        };
        assert!(state.submit(Request::Edit(rename), None));
        assert_eq!(state.open_macro().unwrap().0, "Reload");
    }

    #[test]
    fn settings_of_the_mouse_show_at_once_and_wait_for_the_save() {
        let mut state = connected("default");
        let sleep = |seconds| StoredSetting::SleepAfter { seconds };
        assert!(state.submit(Request::SetStored(sleep(600)), None));
        assert_eq!(state.unsaved, BTreeSet::from([UnsavedPart::MouseSettings]));
        assert_eq!(state.stored_settings(), [sleep(600)]);

        // The first one is on its way already, so only the later ones are merged.
        assert_eq!(sent(&mut state), Some(Request::SetStored(sleep(600))));
        for seconds in [660, 720, 780] {
            state.submit(Request::SetStored(sleep(seconds)), None);
        }
        assert_eq!(state.stored_settings(), [sleep(780)]);
        state.receive(ServerMessage::Done);
        assert_eq!(sent(&mut state), Some(Request::SetStored(sleep(780))));

        let mut state = AppState::sample();
        assert_eq!(state.stored_settings().len(), 8);
        state.submit(Request::SetStored(sleep(600)), None);
        let shown = state.stored_settings();
        assert_eq!(shown.len(), 8);
        assert!(shown.contains(&sleep(600)) && !shown.contains(&sleep(300)));
    }
}
