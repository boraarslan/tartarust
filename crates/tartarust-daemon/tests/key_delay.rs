//! A key press must not wait for anything else the daemon does. These are the loads that
//! once delayed keys by hundreds of milliseconds.

mod support;

use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use evdev::KeyCode;

use tartarust_daemon::ipc_server::EngineMessage;
use tartarust_hid::fake::FakeKeypad;
use tartarust_ipc::config::Config;
use tartarust_ipc::{Actuation, BindAction, Edit, Macro, MacroStep, Request};
use tartarust_protocol::device;

use support::{TestDaemon, ask, state, wait_until};

/// What one USB command takes on the real keypad.
const COMMAND_DURATION: Duration = Duration::from_millis(16);
/// A press takes about 0.03 ms. Waiting for a single USB command would take 16 ms.
const MEDIAN_LIMIT: Duration = Duration::from_millis(1);

const DRAG_STEPS: u8 = 60;
const FRAME: Duration = Duration::from_micros(16_667);
/// Many more than the UI, which sends one request after another.
const CLIENTS: usize = 16;

/// Sends `requests` of every step while a slider moves: each on its own connection, followed
/// by a request for the state, without waiting for the one before.
fn median_delay_while_dragging(
    test_name: &str,
    requests: impl Fn(u8) -> Vec<Request>,
) -> (TestDaemon, Duration) {
    let mut config = Config::default_single();
    let profile = config.profiles.get_mut("default").unwrap();
    for code in KeyCode::KEY_1.0..KeyCode::KEY_F1.0 {
        profile
            .base
            .insert(format!("{:?}", KeyCode(code)), BindAction::Passthrough);
    }
    let daemon = TestDaemon::start(test_name, config, FakeKeypad::new(COMMAND_DURATION));

    let (request_sender, request_receiver) = mpsc::channel::<Request>();
    let request_queue = Mutex::new(request_receiver);
    let socket = &daemon.socket;
    let mut delays = std::thread::scope(|scope| {
        for _ in 0..CLIENTS {
            scope.spawn(|| {
                loop {
                    let next = request_queue.lock().unwrap().recv();
                    let Ok(request) = next else { return };
                    ask(socket, &request).unwrap();
                    state(socket);
                }
            });
        }

        let mut delays = Vec::new();
        for step in 0..DRAG_STEPS {
            for request in requests(step) {
                request_sender.send(request).unwrap();
            }
            delays.push(daemon.key_delay(KeyCode::KEY_X));
            std::thread::sleep(FRAME);
        }
        drop(request_sender);
        delays
    });

    delays.sort();
    let median = delays[delays.len() / 2];
    eprintln!(
        "{test_name}: median {median:?}, slowest {:?}",
        delays[delays.len() - 1]
    );
    (daemon, median)
}

#[test]
fn dragging_the_brightness_does_not_delay_keys() {
    let (daemon, median) = median_delay_while_dragging("drag-brightness", |step| {
        vec![Request::Edit(Edit::SetBrightness {
            profile: "default".into(),
            brightness: step,
        })]
    });
    assert!(median < MEDIAN_LIMIT, "median {median:?}");

    let last_value = device::set_brightness(DRAG_STEPS - 1);
    wait_until("the last value", || {
        daemon.keypad.writes().last() == Some(&last_value)
    });
}

#[test]
fn dragging_the_actuation_of_all_keys_does_not_delay_keys() {
    let (_, median) = median_delay_while_dragging("drag-actuation", |step| {
        let keys = (0..20)
            .map(|index| Actuation {
                index,
                actuation_point: 60 + step,
                release_point: 40,
                second_step: None,
            })
            .collect();
        vec![Request::Edit(Edit::SetActuation { keys })]
    });
    assert!(median < MEDIAN_LIMIT, "median {median:?}");
}

#[test]
fn saving_does_not_delay_keys() {
    let (_, median) = median_delay_while_dragging("saving", |_| vec![Request::Save]);
    assert!(median < MEDIAN_LIMIT, "median {median:?}");
}

#[test]
fn a_waiting_macro_does_not_delay_keys() {
    const MACRO_DELAY: Duration = Duration::from_millis(300);
    let mut config = Config::default_single();
    let steps = vec![
        MacroStep::Press {
            key_name: "KEY_F1".into(),
        },
        MacroStep::Delay {
            milliseconds: MACRO_DELAY.as_millis() as u64,
        },
        MacroStep::Release {
            key_name: "KEY_F1".into(),
        },
    ];
    let name = "wait".to_string();
    let profile = config.profiles.get_mut("default").unwrap();
    profile
        .base
        .insert("KEY_5".into(), BindAction::Macro { name: name.clone() });
    config.macros.insert(name.clone(), Macro { name, steps });
    let daemon = TestDaemon::start("macro", config, FakeKeypad::new(COMMAND_DURATION));

    let started_at = Instant::now();
    daemon
        .engine_sender
        .send(EngineMessage::Input {
            code: KeyCode::KEY_5,
            value: 1,
            read_at: started_at,
        })
        .unwrap();
    assert_eq!(daemon.next_key(), (KeyCode::KEY_F1, 1));

    let mut delays: Vec<Duration> = (0..15)
        .map(|_| {
            std::thread::sleep(Duration::from_millis(5));
            daemon.key_delay(KeyCode::KEY_X)
        })
        .collect();
    assert!(started_at.elapsed() < MACRO_DELAY, "the macro still waits");
    delays.sort();
    assert!(delays[7] < MEDIAN_LIMIT, "median {:?}", delays[7]);

    assert_eq!(daemon.next_key(), (KeyCode::KEY_F1, 0));
    assert!(started_at.elapsed() >= MACRO_DELAY);
}
