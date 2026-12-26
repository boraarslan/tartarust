//! Requests over a real socket, handled by the daemon's own threads.

mod support;

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use tartarust_daemon::engine::Engine;
use tartarust_daemon::input::{self, DeviceNode};
use tartarust_daemon::ipc_server::EngineMessage;
use tartarust_daemon::mouse_link::{LinkEvent, LinkParts, MouseLinkThread};
use tartarust_daemon::state::ConfigFile;
use tartarust_hid::fake::{
    Condition, DPI, FakeKeypad, FakeMouseLink, POLLING_RATE, SCROLL_MODE, SLEEP_AFTER,
};
use tartarust_hid::{MouseControl, Transport};
use tartarust_ipc::client::Client;
use tartarust_ipc::config::Config;
use tartarust_ipc::{
    BindAction, ControlId, DeviceAction, Edit, Effect, GreetingReply, Layer, LiveLightTarget,
    MAX_LINE_BYTES, MouseLink, NagaControl, NagaPresence, PROTOCOL_VERSION, Pairing, Problem,
    ProfileChange, Refusal, RemappedDevice, Request, ServerMessage, Settings, StoreFailure,
    StoredSetting,
};
use tartarust_protocol::{RazerReport, device, lighting};

use support::{
    TestDaemon, ask, build_keyboard, has_keypad, node_path, press, release, source_node, state,
    tap, uinput_available, wait_until,
};

fn start(test_name: &str) -> TestDaemon {
    let keypad = FakeKeypad::new(Duration::ZERO);
    let daemon = TestDaemon::start(test_name, Config::default_single(), keypad);
    wait_until("the keypad", || has_keypad(&daemon.socket));
    daemon
}

fn disable_thumb_button() -> Request {
    Request::Edit(Edit::SetBind {
        profile: "default".into(),
        layer: Layer::Base,
        control: ControlId::ThumbButton,
        action: Some(BindAction::Disable),
    })
}

fn set_brightness(brightness: u8) -> Request {
    Request::Edit(Edit::SetBrightness {
        profile: "default".into(),
        brightness,
    })
}

/// Opening a named pipe for writing blocks until someone reads it, like a disk that does
/// not answer. A save writes to this path first.
fn block_saves(config_path: &Path) {
    let status = Command::new("mkfifo")
        .arg(config_path.with_extension("toml.tmp"))
        .status()
        .expect("mkfifo");
    assert!(status.success());
}

/// Sends `line` as the first one and returns all that comes back until the daemon hangs up.
fn answer_to_first_line(socket: &Path, line: &str) -> String {
    let mut stream = UnixStream::connect(socket).expect("connect");
    writeln!(stream, "{line}").expect("send");
    let mut answer = String::new();
    stream.read_to_string(&mut answer).expect("read to the end");
    answer
}

#[test]
fn unsaved_edits_survive_the_end_of_the_daemon() {
    let daemon = start("unsaved-edits");
    let sleep = StoredSetting::SleepAfter { seconds: 120 };
    ask(&daemon.socket, &disable_thumb_button()).unwrap();
    ask(&daemon.socket, &Request::SetStored(sleep)).unwrap();
    daemon.finish();
    let before = state(&daemon.socket);

    let restore = || {
        let (file, saved) = ConfigFile::open(daemon.config_path());
        let (edits, problem) = file.restore_edits();
        assert_eq!(problem, None);
        Some(Engine::with_edits(edits?, saved.unwrap()).state())
    };
    let after = restore().expect("there are edits");
    assert!(!after.unsaved.is_empty());
    assert_eq!(after.settings, before.settings);
    assert_eq!(after.naga.waiting, before.naga.waiting);

    ask(&daemon.socket, &Request::Discard).unwrap();
    daemon.finish();
    assert_eq!(restore(), None);
}

#[test]
fn a_config_changed_by_hand_is_told_and_not_overwritten_at_once() {
    let daemon = start("changed-by-hand");
    ask(&daemon.socket, &disable_thumb_button()).unwrap();
    let is_told = || {
        let problems = state(&daemon.socket).problems;
        problems.contains(&Problem::ConfigEditedByHand)
    };
    let by_hand = "# mine\nversion = 2\n";
    std::fs::write(daemon.config_path(), by_hand).unwrap();
    wait_until("the message", is_told);

    let refusal = ask(&daemon.socket, &Request::Save).unwrap_err();
    assert!(matches!(refusal, Refusal::SaveFailed { .. }));
    let kept = std::fs::read_to_string(daemon.config_path()).unwrap();
    assert_eq!(kept, by_hand);
    ask(&daemon.socket, &Request::Save).unwrap();
    assert!(!is_told());
    assert!(state(&daemon.socket).unsaved.is_empty());
}

#[test]
fn only_clients_with_the_same_protocol_get_in() {
    let daemon = start("greeting");
    let strangers = [
        r#"{"kind":"get_status"}"#.to_string(),
        format!(r#"{{"kind":"hello","protocol":{}}}"#, PROTOCOL_VERSION + 1),
        "not even JSON".to_string(),
    ];
    for line in strangers {
        let answer = answer_to_first_line(&daemon.socket, &line);
        assert!(
            matches!(
                serde_json::from_str(&answer),
                Ok(GreetingReply::VersionMismatch {
                    protocol: PROTOCOL_VERSION,
                    ..
                })
            ),
            "{line}: {answer}"
        );
    }

    let client = Client::connect(&daemon.socket).unwrap();
    assert_eq!(client.daemon_build, tartarust_ipc::BUILD_VERSION);
}

#[test]
fn a_bad_request_is_refused_and_an_endless_one_ends_the_connection() {
    let daemon = start("refusals");
    let mut stream = UnixStream::connect(&daemon.socket).unwrap();
    writeln!(
        stream,
        r#"{{"kind":"hello","protocol":{PROTOCOL_VERSION}}}"#
    )
    .unwrap();
    writeln!(stream, "{{ this is not json").unwrap();
    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
    lines.next().unwrap().unwrap();
    let answer = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert!(matches!(
        answer,
        ServerMessage::Refused {
            refusal: Refusal::Malformed { .. }
        }
    ));

    // The daemon may hang up before it has read everything.
    let _ = stream.write_all(&vec![b'x'; 2 * MAX_LINE_BYTES]);
    assert!(lines.next().is_none_or(|line| line.is_err()));
    assert!(has_keypad(&daemon.socket));
}

#[test]
fn a_subscriber_hears_of_every_change_before_the_reply() {
    let daemon = start("subscribe");
    let mut subscriber = Client::connect(&daemon.socket).unwrap();
    let first = subscriber.request(&Request::Subscribe).unwrap().unwrap();
    let [ServerMessage::State(state)] = &first[..] else {
        panic!("expected the state, got {first:?}");
    };
    assert!(state.unsaved.is_empty());

    let own_change = subscriber.request(&set_brightness(7)).unwrap().unwrap();
    let [ServerMessage::State(state)] = &own_change[..] else {
        panic!("expected the new state, got {own_change:?}");
    };
    assert!(!state.unsaved.is_empty());

    let edit = Edit::Profile {
        device: RemappedDevice::Tartarus,
        change: ProfileChange::Create {
            name: "other".into(),
        },
    };
    ask(&daemon.socket, &Request::Edit(edit)).unwrap();
    let ServerMessage::State(state) = subscriber.reader.read().unwrap() else {
        panic!("expected the change of the other client");
    };
    let Settings::Loaded(config) = &state.settings else {
        panic!("the settings are fine");
    };
    assert!(config.tartarus.profiles.contains_key("other"));

    daemon.engine_sender.send(EngineMessage::Detached).unwrap();
    assert!(matches!(
        subscriber.reader.read().unwrap(),
        ServerMessage::State(state) if state.keypad == Default::default()
    ));
}

#[test]
fn a_client_that_does_not_read_gets_the_newest_state_later() {
    let daemon = start("slow-client");
    let mut sleeper = Client::connect(&daemon.socket).unwrap();
    sleeper.request(&Request::Subscribe).unwrap().unwrap();

    let started_at = Instant::now();
    let mut editor = Client::connect(&daemon.socket).unwrap();
    for step in 0..2000 {
        editor
            .request(&set_brightness((step % 200) as u8))
            .unwrap()
            .unwrap();
    }
    editor.request(&set_brightness(201)).unwrap().unwrap();
    assert!(started_at.elapsed() < Duration::from_secs(5));

    let mut received = 0;
    loop {
        received += 1;
        let ServerMessage::State(state) = sleeper.reader.read().unwrap() else {
            panic!("expected only states");
        };
        let Settings::Loaded(config) = state.settings else {
            panic!("the settings are fine");
        };
        if config.tartarus.profiles["default"].lighting.brightness == 201 {
            break;
        }
    }
    assert!(received < 1000, "{received} of 2001 states were sent");
}

#[test]
fn pressures_come_while_they_are_wanted() {
    let daemon = start("pressures");
    let mut client = Client::connect(&daemon.socket).unwrap();
    let watch = |enabled| Request::WatchPressure { enabled };
    client.request(&watch(true)).unwrap().unwrap();

    let started_at = Instant::now();
    for pressure in 1..=100 {
        daemon.pressures.send_replace([pressure; _]);
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut received = 0;
    loop {
        received += 1;
        let ServerMessage::Pressure { pressures } = client.reader.read().unwrap() else {
            panic!("expected only pressures");
        };
        if pressures == [100; 23] {
            break;
        }
    }
    let most = started_at.elapsed().as_millis() / 16 + 2;
    assert!(received <= most, "{received} messages instead of {most}");

    client.request(&watch(false)).unwrap().unwrap();
    daemon.pressures.send_replace([1; _]);
    assert!(client.request(&watch(false)).unwrap().unwrap().is_empty());
}

#[test]
fn a_save_is_on_disk_when_it_is_answered() {
    let daemon = start("save");
    ask(&daemon.socket, &disable_thumb_button()).unwrap();
    assert!(!support::state(&daemon.socket).unsaved.is_empty());

    ask(&daemon.socket, &Request::Save).unwrap();
    let (_, saved) = ConfigFile::open(daemon.config_path());
    let profile = &saved.expect("saved config").tartarus.profiles["default"];
    assert_eq!(profile.base[&ControlId::ThumbButton], BindAction::Disable);
    assert!(support::state(&daemon.socket).unsaved.is_empty());
}

#[test]
fn a_failed_save_says_why_and_stays_unsaved() {
    let daemon = start("failed-save");
    std::fs::create_dir(daemon.config_path()).expect("a directory where the file belongs");
    ask(&daemon.socket, &disable_thumb_button()).unwrap();

    let refusal = ask(&daemon.socket, &Request::Save).unwrap_err();
    assert!(
        matches!(&refusal, Refusal::SaveFailed { detail } if detail.contains("config.toml")),
        "{refusal}"
    );
    assert!(!support::state(&daemon.socket).unsaved.is_empty());
}

#[test]
fn everything_else_goes_on_while_a_save_and_the_device_hang() {
    let daemon = start("hanging");
    block_saves(&daemon.config_path());
    daemon.keypad.set_condition(Condition::Stalled);

    let socket = daemon.socket.clone();
    let save = std::thread::spawn(move || ask(&socket, &Request::Save));
    ask(&daemon.socket, &set_brightness(7)).unwrap();
    assert!(!support::state(&daemon.socket).unsaved.is_empty());
    daemon.key_delay(evdev::KeyCode::KEY_X);
    assert!(!save.is_finished());

    // Reading the pipe lets the save go on. It fails, because a pipe cannot be synced.
    let pipe = daemon.config_path().with_extension("toml.tmp");
    std::fs::read(pipe).expect("read what the save wrote");
    assert!(matches!(
        save.join().unwrap(),
        Err(Refusal::SaveFailed { .. })
    ));
    daemon.keypad.set_condition(Condition::Answering);
}

#[test]
fn discard_brings_the_saved_light_back() {
    let daemon = start("discard");
    let light_ends_with = |reports: [_; 2]| daemon.keypad.writes().ends_with(&reports);
    let saved_light = [lighting::effect_spectrum(), device::set_brightness(255)];
    wait_until("the light at start", || {
        light_ends_with(saved_light.clone())
    });

    let effect = Edit::SetEffect {
        profile: "default".into(),
        effect: Effect::None,
    };
    ask(&daemon.socket, &Request::Edit(effect)).unwrap();
    ask(&daemon.socket, &set_brightness(7)).unwrap();
    wait_until("the edited light", || {
        light_ends_with([lighting::effect_none(), device::set_brightness(7)])
    });

    ask(&daemon.socket, &Request::Discard).unwrap();
    wait_until("the saved light", || light_ends_with(saved_light.clone()));
}

#[test]
fn a_client_sets_the_light_of_the_dock_and_takes_it_back() {
    let daemon = start("dock");
    assert_eq!(
        ask(&daemon.socket, &Request::PairMouse),
        Err(Refusal::NoDock)
    );

    let fake = FakeMouseLink::without_mouse();
    let (notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(fake.clone())),
        notices: reader,
        find_keys: Box::new(|| anyhow::bail!("there is no keyboard")),
        grab: input::grab,
    };
    let link = MouseLinkThread::spawn(MouseLink::Dock, parts, daemon.engine_sender.clone());
    let dock_state = || state(&daemon.socket).dock;
    wait_until("the dock", || {
        dock_state().is_some_and(|dock| dock.slots.len() == 2)
    });

    let effect = Some(Effect::None);
    let edit = Request::Edit(Edit::SetLiveEffect {
        target: LiveLightTarget::Dock,
        effect,
    });
    ask(&daemon.socket, &edit).unwrap();
    assert!(!state(&daemon.socket).unsaved.is_empty());
    wait_until("no light", || fake.dock_light() == (0, 0xFF));
    ask(&daemon.socket, &Request::Discard).unwrap();
    wait_until("the light from before", || fake.dock_light() == (3, 0xFF));
    assert!(fake.has_stored_settings());

    ask(&daemon.socket, &Request::PairMouse).unwrap();
    assert_eq!(dock_state().unwrap().pairing, Pairing::Searching);
    let mouse = "00e8".parse().unwrap();
    assert_eq!(
        ask(&daemon.socket, &Request::UnpairMouse { mouse }),
        Err(Refusal::NoSuchMouse { mouse })
    );
    drop((notices, link));
}

#[test]
fn a_key_of_the_keypad_changes_the_wheel_of_the_mouse() {
    let daemon = start("wheel-key");
    let fake = FakeMouseLink::new();
    let (_notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(fake.clone())),
        notices: reader,
        find_keys: Box::new(|| anyhow::bail!("there is no keyboard")),
        grab: input::grab,
    };
    let _link = MouseLinkThread::spawn(MouseLink::Dock, parts, daemon.engine_sender.clone());
    wait_until("the mouse", || {
        matches!(
            state(&daemon.socket).naga.presence,
            NagaPresence::Online { .. }
        )
    });

    let bind = Edit::SetBind {
        profile: "default".into(),
        layer: Layer::Base,
        control: ControlId::ThumbButton,
        action: Some(BindAction::Device(DeviceAction::NextScrollMode)),
    };
    ask(&daemon.socket, &Request::Edit(bind)).unwrap();
    let is_scroll_mode =
        |write: &RazerReport| (write.command_class, write.command_id) == SCROLL_MODE;
    for is_down in [true, false] {
        daemon.send_key(evdev::KeyCode::KEY_LEFTALT, is_down, Instant::now());
    }
    wait_until("the new mode", || {
        fake.writes()
            .iter()
            .filter(|write| is_scroll_mode(write))
            .count()
            == 1
    });
}

#[test]
fn a_mouse_without_its_buttons_keeps_everything_else() {
    static GRABS: AtomicU32 = AtomicU32::new(0);
    fn grab_at_the_third_try(node: &mut DeviceNode) -> anyhow::Result<()> {
        anyhow::ensure!(
            GRABS.fetch_add(1, Ordering::SeqCst) >= 2,
            "another program has it"
        );
        input::grab_unchecked(node)
    }

    if !uinput_available() {
        return;
    }
    let daemon = start("no-buttons");
    let dpi_up = ControlId::Naga(NagaControl::DpiUp);
    let edits = [
        Edit::SetBind {
            profile: "default".into(),
            layer: Layer::Base,
            control: dpi_up,
            action: Some(BindAction::Disable),
        },
        Edit::SetLiveEffect {
            target: LiveLightTarget::Naga {
                profile: "default".into(),
            },
            effect: Some(Effect::None),
        },
    ];
    for edit in edits {
        ask(&daemon.socket, &Request::Edit(edit)).unwrap();
    }

    let mut side_plate = build_keyboard("tartarust-test-taken-plate");
    let plate_path = node_path(&mut side_plate);
    let fake = FakeMouseLink::new();
    let (_notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(fake.clone())),
        notices: reader,
        find_keys: Box::new(move || Ok(source_node(&plate_path, None))),
        grab: grab_at_the_third_try,
    };
    let link = MouseLinkThread::spawn(MouseLink::Dock, parts, daemon.engine_sender.clone());
    let has_problem = || {
        let problems = state(&daemon.socket).problems;
        let mut problems = problems.iter();
        problems.any(|problem| matches!(problem, Problem::MouseButtonsUnusable { .. }))
    };
    wait_until("the light", || fake.mouse_light().0 == 0);
    wait_until("the message", has_problem);
    let presence = state(&daemon.socket).naga.presence;
    assert!(matches!(presence, NagaPresence::Online { .. }));
    assert!(
        fake.changed_buttons().is_empty(),
        "their keys would reach the desktop"
    );

    link.on_devices_changed();
    wait_until("the bound button", || !fake.changed_buttons().is_empty());
    assert!(!has_problem());
    // The new thread knows the plate, so this is a named button and types its key.
    press(&mut side_plate, evdev::KeyCode::KEY_1);
    assert_eq!(daemon.next_key(), (evdev::KeyCode::KEY_1, 1));
    release(&mut side_plate, evdev::KeyCode::KEY_1);
    assert_eq!(daemon.next_key(), (evdev::KeyCode::KEY_1, 0));
}

/// The engine drops a key for the mouse while it does not know that the mouse is awake.
#[test]
fn a_bound_button_works_from_the_moment_it_is_written() {
    if !uinput_available() {
        return;
    }
    let daemon = start("wake-order");
    let bind = Edit::SetBind {
        profile: "default".into(),
        layer: Layer::Base,
        control: ControlId::Naga(NagaControl::DpiUp),
        action: Some(BindAction::Device(DeviceAction::NextScrollMode)),
    };
    ask(&daemon.socket, &Request::Edit(bind)).unwrap();
    let mut side_plate = build_keyboard("tartarust-test-wake-plate");
    let plate_path = node_path(&mut side_plate);
    let fake = FakeMouseLink::new();
    let (mut notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(fake.clone())),
        notices: reader,
        find_keys: Box::new(move || Ok(source_node(&plate_path, None))),
        grab: input::grab_unchecked,
    };
    let _link = MouseLinkThread::spawn(MouseLink::Dock, parts, daemon.engine_sender.clone());
    let count_modes = || {
        let writes = fake.writes();
        let modes = writes.iter();
        let modes = modes.filter(|write| (write.command_class, write.command_id) == SCROLL_MODE);
        modes.count()
    };
    for round in 1..=10 {
        wait_until("the bound button", || !fake.changed_buttons().is_empty());
        tap(&mut side_plate, evdev::KeyCode::KEY_F13);
        wait_until("another mode", || count_modes() == round);
        fake.fall_asleep();
        notices.write_all(&[5, 9, 2, 1]).unwrap();
        wait_until("sleep", || {
            state(&daemon.socket).naga.presence == NagaPresence::Asleep
        });
        fake.wake();
        notices.write_all(&[5, 9, 3, 1]).unwrap();
    }
}

/// Returns the link and the other end of its notices, as soon as the mouse is online there.
fn plug_mouse(
    daemon: &TestDaemon,
    link: MouseLink,
    fake: &FakeMouseLink,
) -> (MouseLinkThread, UnixStream) {
    let (notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(fake.clone())),
        notices: reader,
        find_keys: Box::new(|| anyhow::bail!("there is no keyboard")),
        grab: input::grab,
    };
    let thread = MouseLinkThread::spawn(link, parts, daemon.engine_sender.clone());
    wait_until("the mouse", || is_online(daemon, link));
    (thread, notices)
}

fn is_online(daemon: &TestDaemon, link: MouseLink) -> bool {
    state(&daemon.socket).naga.presence == NagaPresence::Online { link }
}

/// Ends the link as the supervisor does it.
fn unplug_mouse(daemon: &TestDaemon, link: MouseLink, thread: MouseLinkThread) {
    drop(thread);
    let gone = EngineMessage::MouseLink(link, LinkEvent::Detached);
    daemon.engine_sender.send(gone).unwrap();
}

#[test]
fn a_picked_dpi_goes_along_to_another_link() {
    let daemon = start("dpi-links");
    let send = |request: &Request| ask(&daemon.socket, request).unwrap();
    let live = |fake: &FakeMouseLink| {
        let live = fake.live(DPI);
        u16::from_be_bytes([live[0], live[1]])
    };
    let on_dock = FakeMouseLink::new();
    let (_dock, mut notices) = plug_mouse(&daemon, MouseLink::Dock, &on_dock);
    let stages = StoredSetting::DpiStages {
        active: 1,
        stages: vec![800, 1600],
    };
    send(&Request::SetStored(stages));
    send(&Request::Save);
    send(&Request::SelectDpiStage { stage: 2 });
    wait_until("the picked stage", || live(&on_dock) == 1600);

    on_dock.fall_asleep();
    notices.write_all(&[5, 9, 2, 1]).unwrap();
    let on_cable = on_dock.moved_to_cable();
    let (cable, _notices) = plug_mouse(&daemon, MouseLink::Cable, &on_cable);
    wait_until("the same on the cable", || live(&on_cable) == 1600);
    send(&Request::SelectDpiStage { stage: 1 });
    wait_until("the other stage", || live(&on_cable) == 800);

    unplug_mouse(&daemon, MouseLink::Cable, cable);
    on_dock.wake();
    notices.write_all(&[5, 9, 3, 1]).unwrap();
    wait_until("the dock again", || is_online(&daemon, MouseLink::Dock));
    wait_until("the last pick", || live(&on_dock) == 800);
    assert!(state(&daemon.socket).unsaved.is_empty());
}

#[test]
fn a_save_over_the_cable_leaves_a_fast_polling_rate_for_the_dock() {
    let daemon = start("two-links");
    let socket = &daemon.socket;
    let send = |request: &Request| ask(socket, request).map(drop);

    let on_dock = FakeMouseLink::new();
    let (_dock, mut notices) = plug_mouse(&daemon, MouseLink::Dock, &on_dock);
    let rate = StoredSetting::PollingRate { hertz: 4000 };
    let sleep = StoredSetting::SleepAfter { seconds: 600 };
    send(&Request::SetStored(rate.clone())).unwrap();
    send(&Request::SetStored(sleep)).unwrap();

    on_dock.fall_asleep();
    notices.write_all(&[5, 9, 2, 1]).unwrap();
    let on_cable = FakeMouseLink::on_cable();
    let (cable, _notices) = plug_mouse(&daemon, MouseLink::Cable, &on_cable);
    send(&Request::Save).unwrap();
    assert_eq!(on_cable.changed_stored(), [SLEEP_AFTER]);
    let waiting = state(socket).naga.waiting;
    assert_eq!(waiting.len(), 1);
    assert_eq!((&waiting[0].setting, waiting[0].failure), (&rate, None));

    unplug_mouse(&daemon, MouseLink::Cable, cable);
    on_dock.wake();
    notices.write_all(&[5, 9, 3, 1]).unwrap();
    wait_until("the dock again", || is_online(&daemon, MouseLink::Dock));
    assert!(on_dock.has_stored_settings(), "that is no save");
    send(&Request::Save).unwrap();
    assert_eq!(on_dock.changed_stored(), [POLLING_RATE]);
    assert!(state(socket).unsaved.is_empty());
}

#[test]
fn a_save_stores_the_light_in_the_mouse() {
    let daemon = start("stored-light");
    let socket = &daemon.socket;
    let send = |request: &Request| ask(socket, request).map(drop);
    let fake = FakeMouseLink::new();
    let (_dock, mut notices) = plug_mouse(&daemon, MouseLink::Dock, &fake);
    let pick = |effect| {
        send(&Request::Edit(Edit::SetLiveEffect {
            target: LiveLightTarget::Naga {
                profile: "default".into(),
            },
            effect: Some(effect),
        }))
    };
    let spectrum = fake.stored_mouse_light();
    pick(Effect::None).unwrap();
    wait_until("the live light", || fake.mouse_light().0 == 0);
    assert!(fake.has_stored_settings(), "that is no save");
    send(&Request::Save).unwrap();
    assert_eq!(fake.stored_mouse_light(), (0, spectrum.1));
    assert!(state(socket).unsaved.is_empty());

    pick(Effect::default()).unwrap();
    fake.fall_asleep();
    notices.write_all(&[5, 9, 2, 1]).unwrap();
    wait_until("sleep", || !is_online(&daemon, MouseLink::Dock));
    assert_eq!(send(&Request::Save), Err(Refusal::SettingsWait));
    assert!(!state(socket).unsaved.is_empty());

    fake.wake();
    notices.write_all(&[5, 9, 3, 1]).unwrap();
    wait_until("the wake", || is_online(&daemon, MouseLink::Dock));
    assert_eq!(fake.stored_mouse_light().0, 0, "a wake is no save");
    send(&Request::Save).unwrap();
    assert_eq!(fake.stored_mouse_light(), spectrum);
    assert!(state(socket).unsaved.is_empty());
}

/// Save writes the config file even then.
#[test]
fn a_save_for_a_sleeping_mouse_waits_for_the_next_one() {
    let daemon = start("sleeping-mouse");
    let socket = &daemon.socket;
    let fake = FakeMouseLink::new();
    let (mut notices, reader) = UnixStream::pair().unwrap();
    let parts = LinkParts {
        control: MouseControl::over(Transport::over(fake.clone())),
        notices: reader,
        find_keys: Box::new(|| anyhow::bail!("there is no keyboard")),
        grab: input::grab,
    };
    let _link = MouseLinkThread::spawn(MouseLink::Dock, parts, daemon.engine_sender.clone());
    let is_online = || matches!(state(socket).naga.presence, NagaPresence::Online { .. });
    wait_until("the mouse", is_online);
    let send = |request: &Request| ask(socket, request).map(drop);

    send(&Request::SelectDpiStage { stage: 1 }).unwrap();
    assert!(state(socket).unsaved.is_empty(), "that is not a setting");

    let sleep = StoredSetting::SleepAfter { seconds: 600 };
    send(&Request::SetStored(sleep.clone())).unwrap();
    send(&set_brightness(7)).unwrap();
    assert!(
        fake.has_stored_settings(),
        "nothing is written before a save"
    );

    fake.fall_asleep();
    notices.write_all(&[5, 9, 2, 1]).unwrap();
    wait_until("sleep", || !is_online());
    assert_eq!(send(&Request::Save), Err(Refusal::SettingsWait));
    let (_, saved) = ConfigFile::open(daemon.config_path());
    let lighting = &saved.unwrap().tartarus.profiles["default"].lighting;
    assert_eq!(lighting.brightness, 7);
    let waiting = state(socket).naga.waiting;
    assert_eq!(waiting[0].setting, sleep);
    assert_eq!(waiting[0].failure, Some(StoreFailure::NotOnline));

    fake.wake();
    notices.write_all(&[5, 9, 3, 1]).unwrap();
    wait_until("the wake", is_online);
    assert!(fake.has_stored_settings(), "a wake is no save");
    send(&Request::Save).unwrap();
    assert_eq!(fake.stored(SLEEP_AFTER), [0x02, 0x58]);
    assert!(state(socket).unsaved.is_empty());
}
