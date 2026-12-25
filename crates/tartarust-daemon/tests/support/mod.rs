//! Shared by the tests that run the daemon's own threads. No test looks for a real keypad.
// Every test binary compiles this module and uses only a part of it.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use evdev::uinput::VirtualDevice;
use evdev::{AttributeSet, Device, EventType, InputEvent, KeyCode, KeyEvent};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::{oneshot, watch};

use tartarust_daemon::controls::{ControlEvent, HoldKey, keypad_control};
use tartarust_daemon::engine::Engine;
use tartarust_daemon::input::{self, DeviceNode};
use tartarust_daemon::ipc_server::{self, EngineMessage, Pressures, Sources};
use tartarust_daemon::link::{Link, LinkParts};
use tartarust_daemon::mouse_link::Wishes;
use tartarust_daemon::output;
use tartarust_daemon::pipeline::{self, EngineOutputs};
use tartarust_daemon::services::{self, ServiceRequest};
use tartarust_daemon::state::ConfigFile;
use tartarust_hid::fake::FakeKeypad;
use tartarust_hid::{AnalogReader, Transport};
use tartarust_ipc::client::Client;
use tartarust_ipc::config::Config;
use tartarust_ipc::{DaemonState, Edit, KeypadPresence, Refusal, Request, ServerMessage};
use tartarust_protocol::device;

/// Set in CI, where a missing uinput has to fail instead of skipping the tests.
const REQUIRE_UINPUT_VARIABLE: &str = "TARTARUST_REQUIRE_UINPUT";

/// A key that is not grabbed reaches the window that has the focus, on the desktop of whoever runs the
/// tests. The kernel has no name for this code, and libinput drops it.
pub const INERT_KEY: KeyCode = KeyCode(0x2F0);

const NODE_DEADLINE: Duration = Duration::from_secs(2);
const NODE_RETRY: Duration = Duration::from_millis(5);

pub fn uinput_available() -> bool {
    let probe =
        VirtualDevice::builder().and_then(|builder| builder.name("tartarust-uinput-probe").build());
    if let Err(error) = &probe {
        assert!(
            std::env::var_os(REQUIRE_UINPUT_VARIABLE).is_none(),
            "{REQUIRE_UINPUT_VARIABLE} is set, but /dev/uinput cannot be used: {error}"
        );
        eprintln!("SKIPPED: /dev/uinput cannot be used here: {error}");
    }
    probe.is_ok()
}

/// A keyboard whose USB id is 0000:0000.
pub fn build_keyboard(name: &str) -> VirtualDevice {
    let keys: AttributeSet<KeyCode> = (KeyCode::KEY_ESC.0..=KeyCode::KEY_DOWN.0)
        // What the special buttons of the mouse send.
        .chain(KeyCode::KEY_F13.0..=KeyCode::KEY_F20.0)
        .map(KeyCode)
        .chain([INERT_KEY])
        .collect();
    VirtualDevice::builder()
        .and_then(|builder| builder.name(name).with_keys(&keys))
        .and_then(|builder| builder.build())
        .expect("uinput keyboard")
}

pub fn node_path(device: &mut VirtualDevice) -> PathBuf {
    let deadline = Instant::now() + NODE_DEADLINE;
    while Instant::now() < deadline {
        if let Ok(nodes) = device.enumerate_dev_nodes_blocking()
            && let Some(event_node) = nodes.flatten().next()
        {
            return event_node;
        }
        std::thread::sleep(NODE_RETRY);
    }
    panic!("the event node of the virtual device never appeared in sysfs");
}

/// A new node belongs to root alone until udev has applied its rules.
pub fn open_with_retry(path: &Path) -> Device {
    let deadline = Instant::now() + NODE_DEADLINE;
    loop {
        match Device::open(path) {
            Ok(device) => return device,
            Err(error)
                if error.kind() == std::io::ErrorKind::PermissionDenied
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(NODE_RETRY);
            }
            Err(error) => panic!("opening {}: {error}", path.display()),
        }
    }
}

/// A source for the input thread, as if it were the keypad's interface `interface`.
pub fn source_node(path: &Path, interface: Option<u8>) -> DeviceNode {
    drop(open_with_retry(path));
    let mut node = input::open_node(path).expect("open source node");
    node.interface = interface;
    node
}

/// Threads of a test run until its process ends, so that a failed test does not wait for them.
fn start_link(parts: LinkParts<FakeKeypad>, engine_sender: &Sender<EngineMessage>) {
    std::mem::forget(Link::spawn(parts, engine_sender.clone()));
}

/// The engine between real uinput devices.
pub struct Loopback {
    pub keypad: FakeKeypad,
    pub engine_sender: Sender<EngineMessage>,
    sink: Device,
}

impl Loopback {
    pub fn start(config: Config) -> Self {
        let mut virtual_keyboard = output::build_virtual_device().expect("output device");
        // Grabbed before the first key, or remapped keys would reach the focused window.
        let mut sink = open_with_retry(&node_path(&mut virtual_keyboard));
        sink.grab().expect("grab the output device");
        sink.set_nonblocking(true)
            .expect("non-blocking output device");

        let (engine_sender, engine_receiver) = mpsc::channel();
        let engine = Engine::new(config);
        let keypad = FakeKeypad::new(Duration::ZERO);
        let outputs = EngineOutputs {
            write_frame: Some(Box::new(move |frame: &[InputEvent]| {
                virtual_keyboard.emit(frame)
            })),
            device: None,
            mouse_links: HashMap::new(),
            wishes: Wishes::default(),
            services: tokio::sync::mpsc::unbounded_channel().0,
            state: watch::channel(Arc::new(engine.state())).0,
        };
        pipeline::spawn_engine(engine, engine_receiver, outputs);
        Loopback {
            keypad,
            engine_sender,
            sink,
        }
    }

    /// Returns a keyboard whose keys go through the engine.
    pub fn attach_keyboard(&self) -> VirtualDevice {
        let mut keyboard = build_keyboard("tartarust-test-source");
        self.attach(vec![source_node(&node_path(&mut keyboard), None)], None);
        keyboard
    }

    /// Returns when the keypad was taken over.
    pub fn attach(&self, nodes: Vec<DeviceNode>, reader: Option<AnalogReader>) {
        self.wait_for_takeover(|| self.start_attaching(nodes, reader));
    }

    /// The keypad gets its light only after its keys were grabbed.
    pub fn wait_for_takeover(&self, attach: impl FnOnce()) {
        let earlier_writes = self.keypad.writes().len();
        attach();
        let brightness = device::set_brightness(0);
        wait_until("the light of the attached keypad", || {
            self.keypad.writes()[earlier_writes..].iter().any(|write| {
                (write.command_class, write.command_id)
                    == (brightness.command_class, brightness.command_id)
            })
        });
    }

    pub fn start_attaching(&self, nodes: Vec<DeviceNode>, reader: Option<AnalogReader>) {
        let parts = LinkParts {
            transport: Transport::over(self.keypad.clone()),
            nodes,
            reader,
            pressures: watch::channel([0; _]).0,
            grab: input::grab_unchecked,
        };
        start_link(parts, &self.engine_sender);
    }

    /// Makes the device thread send a command.
    pub fn change_lighting(&self) {
        let edit = Edit::SetBrightness {
            profile: "default".into(),
            brightness: 9,
        };
        let (reply_sender, _reply_receiver) = tokio::sync::oneshot::channel();
        let _ = self
            .engine_sender
            .send(EngineMessage::Edit(edit, reply_sender));
    }

    /// Waits until `expected_count` key events arrived or the time is up.
    pub fn read_keys(&mut self, expected_count: usize, timeout: Duration) -> Vec<(KeyCode, i32)> {
        let deadline = Instant::now() + timeout;
        let mut received = Vec::new();
        while received.len() < expected_count && Instant::now() < deadline {
            match self.sink.fetch_events() {
                Ok(events) => received.extend(
                    events
                        .filter(|event| event.event_type() == EventType::KEY)
                        .map(|event| (KeyCode(event.code()), event.value())),
                ),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("reading the output device: {error}"),
            }
        }
        received
    }

    pub fn expect_keys(&mut self, expected: &[(KeyCode, i32)], what: &str) {
        let received = self.read_keys(expected.len(), Duration::from_secs(3));
        assert_eq!(received, expected, "{what}");
    }

    pub fn expect_frames(&mut self, expected: &[Vec<(KeyCode, i32)>]) {
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut frames = vec![Vec::new()];
        while frames.len() <= expected.len() && Instant::now() < deadline {
            let Ok(events) = self.sink.fetch_events() else {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            };
            for event in events {
                if event.event_type() == EventType::SYNCHRONIZATION {
                    frames.push(Vec::new());
                } else if event.event_type() == EventType::KEY {
                    let key = (KeyCode(event.code()), event.value());
                    frames.last_mut().expect("one frame is open").push(key);
                }
            }
        }
        frames.pop();
        assert_eq!(frames, expected);
    }

    pub fn expect_silence(&mut self, what: &str) {
        let received = self.read_keys(1, Duration::from_millis(300));
        assert!(received.is_empty(), "{what}; got {received:?}");
    }
}

/// Refuses to type on the desktop.
pub fn press(keyboard: &mut VirtualDevice, code: KeyCode) {
    if code != INERT_KEY {
        let grab = open_with_retry(&node_path(keyboard)).grab();
        assert!(
            grab.is_err(),
            "{code:?} would reach the focused window, because nothing has grabbed the keyboard"
        );
    }
    keyboard.emit(&[*KeyEvent::new(code, 1)]).unwrap();
}

pub fn release(keyboard: &mut VirtualDevice, code: KeyCode) {
    keyboard.emit(&[*KeyEvent::new(code, 0)]).unwrap();
}

pub fn tap(keyboard: &mut VirtualDevice, code: KeyCode) {
    press(keyboard, code);
    release(keyboard, code);
}

/// The engine, the services, the IPC server and the device thread, connected as in the
/// real daemon. Only the keypad's input nodes and the virtual keyboard are missing.
pub struct TestDaemon {
    pub engine_sender: Sender<EngineMessage>,
    /// What would go to the virtual keyboard.
    pub frame_receiver: Receiver<Vec<InputEvent>>,
    pub keypad: FakeKeypad,
    pub pressures: watch::Sender<Pressures>,
    pub socket: PathBuf,
    services: UnboundedSender<ServiceRequest>,
    directory: PathBuf,
}

impl TestDaemon {
    pub fn start(test_name: &str, config: Config, keypad: FakeKeypad) -> Self {
        let directory =
            std::env::temp_dir().join(format!("tartarust-{}-{test_name}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("test directory");
        let (config_file, _) = ConfigFile::open(directory.join("config.toml"));
        let socket = directory.join("socket");

        let (engine_sender, engine_receiver) = mpsc::channel();
        let (frame_sender, frame_receiver) = mpsc::channel();
        let (service_sender, service_receiver) = tokio::sync::mpsc::unbounded_channel();
        let (pressures, pressure_receiver) = watch::channel([0; _]);
        let engine = Engine::new(config);
        let (state_sender, state) = watch::channel(Arc::new(engine.state()));
        let services = service_sender.clone();
        let outputs = EngineOutputs {
            write_frame: Some(Box::new(move |frame: &[InputEvent]| {
                let _ = frame_sender.send(frame.to_vec());
                Ok(())
            })),
            device: None,
            mouse_links: HashMap::new(),
            wishes: Wishes::default(),
            services: service_sender,
            state: state_sender,
        };
        pipeline::spawn_engine(engine, engine_receiver, outputs);

        let parts = LinkParts {
            transport: Transport::over(keypad.clone()),
            nodes: Vec::new(),
            reader: None,
            pressures: watch::channel([0; _]).0,
            grab: input::grab_unchecked,
        };
        start_link(parts, &engine_sender);

        let (ready_sender, ready_receiver) = mpsc::channel();
        let server_sender = engine_sender.clone();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            runtime.block_on(async {
                tokio::spawn(services::run(
                    service_receiver,
                    config_file,
                    server_sender.clone(),
                    state.clone(),
                ));
                let (listener, _lock) = ipc_server::bind(&socket).await.expect("bind socket");
                ready_sender.send(()).expect("the test waits for this");
                let sources = Sources {
                    engine_sender: server_sender,
                    state,
                    pressures: pressure_receiver,
                };
                ipc_server::serve(listener, sources).await;
            });
        });
        ready_receiver.recv().expect("the IPC server started");

        TestDaemon {
            engine_sender,
            frame_receiver,
            keypad,
            pressures,
            socket: directory.join("socket"),
            services,
            directory,
        }
    }

    /// Lets the services finish, as at the end of the real daemon.
    pub fn finish(&self) {
        let (done_sender, done) = oneshot::channel();
        let _ = self.services.send(ServiceRequest::Finish(done_sender));
        done.blocking_recv().expect("the services run");
    }

    pub fn config_path(&self) -> PathBuf {
        self.directory.join("config.toml")
    }

    /// Presses and releases a key, and returns how long the press took to come out.
    pub fn key_delay(&self, code: KeyCode) -> Duration {
        let pressed_at = Instant::now();
        for is_down in [true, false] {
            self.send_key(code, is_down, pressed_at);
        }

        let press = self.next_key();
        let delay = pressed_at.elapsed();
        assert_eq!([press, self.next_key()], [(code, 1), (code, 0)]);
        delay
    }

    pub fn send_key(&self, code: KeyCode, is_down: bool, read_at: Instant) {
        let control = keypad_control(code).expect("a key of the keypad");
        let event = ControlEvent {
            key: HoldKey::keypad(control),
            is_down,
        };
        self.engine_sender
            .send(EngineMessage::Input { event, read_at })
            .expect("the engine runs");
    }

    pub fn next_key(&self) -> (KeyCode, i32) {
        let frame = self
            .frame_receiver
            .recv_timeout(Duration::from_secs(5))
            .expect("a key must come out although something else is slow");
        (KeyCode(frame[0].code()), frame[0].value())
    }
}

impl Drop for TestDaemon {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.directory);
    }
}

/// Asks on a new connection, as the CLI does.
pub fn ask(socket: &Path, request: &Request) -> Result<Vec<ServerMessage>, Refusal> {
    let mut client = Client::connect(socket).expect("connect");
    client.request(request).expect("a whole reply")
}

pub fn state(socket: &Path) -> DaemonState {
    match ask(socket, &Request::GetState).as_deref() {
        Ok([ServerMessage::State(state)]) => (**state).clone(),
        other => panic!("expected the state, got {other:?}"),
    }
}

pub fn has_keypad(socket: &Path) -> bool {
    state(socket).keypad.presence == KeypadPresence::Attached
}

/// Polls, because the device thread reports to the engine and not to the test.
pub fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "{what} did not happen");
        std::thread::sleep(Duration::from_millis(2));
    }
}
