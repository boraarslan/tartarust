//! The supervisor with keypads that come, go and fail. Needs a writable `/dev/uinput`.

mod support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use evdev::KeyCode;
use tokio::sync::{Notify, watch};

use tartarust_daemon::input::{self, DeviceNode};
use tartarust_daemon::ipc_server::EngineMessage;
use tartarust_daemon::link::LinkParts;
use tartarust_daemon::supervisor::{Supervisor, create_virtual_keyboard};
use tartarust_hid::fake::{FakeKeypad, FakePressure};
use tartarust_hid::{AnalogReader, ControlNode, HidError, Transport};
use tartarust_ipc::Problem;
use tartarust_ipc::config::{Config, InputMode};
use tartarust_protocol::RazerReport;
use tartarust_protocol::device::DeviceMode;

use support::{
    Loopback, build_keyboard, node_path, press, release, source_node, tap, uinput_available,
    wait_until,
};

/// A control node whose next command can panic.
struct FragileNode {
    keypad: FakeKeypad,
    panics_next: Arc<AtomicBool>,
}

impl ControlNode for FragileNode {
    fn set_feature(&self, report: &RazerReport) -> Result<(), HidError> {
        assert!(
            !self.panics_next.swap(false, Ordering::SeqCst),
            "a panic for the test"
        );
        self.keypad.set_feature(report)
    }

    fn get_feature(&self) -> Result<RazerReport, HidError> {
        self.keypad.get_feature()
    }
}

/// What the supervisor finds when it looks for the keypad.
#[derive(Clone, Default)]
struct Plug {
    found: Arc<Mutex<Option<LinkParts<FragileNode>>>>,
    searches: Arc<Mutex<Vec<InputMode>>>,
    hotplug: Arc<Notify>,
    stop: Arc<Notify>,
    panics_next: Arc<AtomicBool>,
}

impl Plug {
    /// Runs a supervisor until `stop` is notified. The thread returns how long stopping took.
    fn supervise(&self, loopback: &Loopback, mode: InputMode) -> std::thread::JoinHandle<Duration> {
        let plug = self.clone();
        let engine_sender = loopback.engine_sender.clone();
        std::thread::spawn(move || {
            let find = |mode| {
                plug.searches.lock().unwrap().push(mode);
                Ok(plug.found.lock().unwrap().take())
            };
            let mut supervisor = Supervisor::new(find, mode, engine_sender);
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                tokio::select! {
                    never = supervisor.run(async || plug.hotplug.notified().await) => match never {},
                    () = plug.stop.notified() => {}
                }
                let stopped_at = Instant::now();
                supervisor.stop().await;
                stopped_at.elapsed()
            })
        })
    }

    fn insert(
        &self,
        loopback: &Loopback,
        nodes: Vec<DeviceNode>,
        reader: Option<AnalogReader>,
        grab: fn(&mut DeviceNode) -> Result<()>,
    ) {
        *self.found.lock().unwrap() = Some(LinkParts {
            transport: Transport::over(FragileNode {
                keypad: loopback.keypad.clone(),
                panics_next: self.panics_next.clone(),
            }),
            nodes,
            reader,
            pressures: watch::channel([0; _]).0,
            grab,
        });
        self.hotplug.notify_one();
    }
}

/// Taps until the engine answers, because nothing else tells when the keypad was taken over.
fn wait_for_keys(loopback: &mut Loopback, keyboard: &mut evdev::uinput::VirtualDevice) {
    let has_answered = (0..100).any(|_| {
        tap(keyboard, KeyCode::KEY_F1);
        loopback.read_keys(2, Duration::from_millis(40))
            == [(KeyCode::KEY_F1, 1), (KeyCode::KEY_F1, 0)]
    });
    assert!(has_answered, "the keypad was not taken over");
}

#[test]
fn a_replugged_keypad_works_again() {
    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(Config::default_single());
    let plug = Plug::default();
    let _supervisor = plug.supervise(&loopback, InputMode::Digital);

    for _ in 0..3 {
        let mut keyboard = build_keyboard("tartarust-test-replug");
        let node = source_node(&node_path(&mut keyboard), None);
        plug.insert(&loopback, vec![node], None, input::grab_unchecked);
        wait_for_keys(&mut loopback, &mut keyboard);

        press(&mut keyboard, KeyCode::KEY_A);
        loopback.expect_keys(&[(KeyCode::KEY_A, 1)], "held at the unplug");
        drop(keyboard);
        loopback.expect_keys(&[(KeyCode::KEY_A, 0)], "goes up with the unplug");
    }
}

#[test]
fn a_panic_in_either_thread_restarts_the_link() {
    static GRAB_PANICS: AtomicBool = AtomicBool::new(true);
    fn grab_that_panics_once(node: &mut DeviceNode) -> Result<()> {
        assert!(
            !GRAB_PANICS.swap(false, Ordering::SeqCst),
            "a panic for the test"
        );
        input::grab_unchecked(node)
    }

    if !uinput_available() {
        return;
    }
    let mut loopback = Loopback::start(Config::default_single());
    let plug = Plug::default();
    let _supervisor = plug.supervise(&loopback, InputMode::Analog);
    let mut keyboard = build_keyboard("tartarust-test-panic");
    let path = node_path(&mut keyboard);
    let (_pressure, reader) = FakePressure::pair();
    let node = source_node(&path, None);
    plug.insert(&loopback, vec![node], Some(reader), grab_that_panics_once);
    wait_until("the panic of the input thread", || {
        !GRAB_PANICS.load(Ordering::SeqCst)
    });

    let (_pressure, reader) = FakePressure::pair();
    let node = source_node(&path, None);
    plug.insert(&loopback, vec![node], Some(reader), grab_that_panics_once);
    wait_until("DRIVER mode", || {
        loopback.keypad.mode() == DeviceMode::Driver
    });
    wait_for_keys(&mut loopback, &mut keyboard);

    press(&mut keyboard, KeyCode::KEY_A);
    loopback.expect_keys(&[(KeyCode::KEY_A, 1)], "held during the panic");
    plug.panics_next.store(true, Ordering::SeqCst);
    loopback.change_lighting();
    loopback.expect_keys(&[(KeyCode::KEY_A, 0)], "goes up with the link");
    wait_until("NORMAL mode", || {
        loopback.keypad.mode() == DeviceMode::Normal
    });

    release(&mut keyboard, KeyCode::KEY_A);
    let node = source_node(&path, None);
    plug.insert(&loopback, vec![node], None, grab_that_panics_once);
    wait_for_keys(&mut loopback, &mut keyboard);
}

/// OpenRazer users report keypads that reconnect whenever DRIVER mode is set.
#[test]
fn a_keypad_that_disconnects_in_driver_mode_is_used_without_it() {
    let loopback = match uinput_available() {
        true => Loopback::start(Config::default_single()),
        false => return,
    };
    let plug = Plug::default();
    let _supervisor = plug.supervise(&loopback, InputMode::Analog);

    for attempt in 1..=3 {
        let (pressure, reader) = FakePressure::pair();
        plug.insert(&loopback, Vec::new(), Some(reader), input::grab_unchecked);
        wait_until("DRIVER mode", || {
            loopback.keypad.mode() == DeviceMode::Driver
        });
        drop(pressure);
        wait_until("the end of the link", || {
            loopback.keypad.mode() == DeviceMode::Normal
        });
        let searches = plug.searches.lock().unwrap();
        assert!(
            searches.iter().all(|mode| *mode == InputMode::Analog),
            "attempt {attempt}"
        );
    }

    plug.insert(&loopback, Vec::new(), None, input::grab_unchecked);
    wait_until("a search without pressure", || {
        plug.searches.lock().unwrap().last() == Some(&InputMode::Digital)
    });
}

#[test]
fn stopping_does_not_wait_for_a_held_key() {
    if !uinput_available() {
        return;
    }
    let loopback = Loopback::start(Config::default_single());
    let plug = Plug::default();
    let supervisor = plug.supervise(&loopback, InputMode::Digital);
    let mut keyboard = build_keyboard("tartarust-test-stop");
    let node = source_node(&node_path(&mut keyboard), None);
    press(&mut keyboard, KeyCode::KEY_F1);
    plug.insert(&loopback, vec![node], None, input::grab_unchecked);
    wait_until("the start of the link", || {
        plug.found.lock().unwrap().is_none()
    });

    plug.stop.notify_one();
    wait_until("the end of the supervisor", || supervisor.is_finished());
    let stop_duration = supervisor.join().unwrap();
    assert!(
        stop_duration < Duration::from_millis(500),
        "{stop_duration:?}"
    );
    release(&mut keyboard, KeyCode::KEY_F1);
}

#[tokio::test]
async fn the_virtual_keyboard_is_created_when_access_appears() {
    let mut attempts = 0;
    let create = || {
        attempts += 1;
        match attempts {
            3 => Ok("keyboard"),
            _ => Err(std::io::ErrorKind::PermissionDenied.into()),
        }
    };
    let (engine_sender, engine_receiver) = mpsc::channel();
    let keyboard = create_virtual_keyboard(create, async || {}, &engine_sender).await;
    assert_eq!(keyboard, "keyboard");
    assert!(matches!(
        engine_receiver.try_recv(),
        Ok(EngineMessage::Problem(Problem::NoVirtualKeyboard { .. }))
    ));
    assert!(engine_receiver.try_recv().is_err(), "reported once");
}
