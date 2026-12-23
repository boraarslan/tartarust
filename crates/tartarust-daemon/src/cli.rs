use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use evdev::raw_stream::RawDevice;
use evdev::{EventSummary, InputEvent};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;

use tartarust_hid::{AnalogReader, Transport};
use tartarust_protocol::device::DeviceMode;

use crate::analog_source::{Actuator, AnalogSnapshot};
use crate::appfocus;
use crate::device::DeviceThread;
use crate::engine::Engine;
use crate::input;
use crate::input_thread::{self, KeypadInput, PressureInput};
use crate::ipc_server::{self, EngineMessage};
use crate::output;
use crate::pipeline::{self, EngineOutputs};
use crate::services::{self, ServiceRequest};
use crate::state::{Config, InputMode};
use crate::tray;

const DAEMON_VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long the exit waits for a save that is still running.
const FINISH_DEADLINE: Duration = Duration::from_secs(2);

/// Set while the device may be in DRIVER mode. Closing the fd does not leave that
/// mode, so the panic hook has to send NORMAL before `abort()`.
static ANALOG_ARMED: AtomicBool = AtomicBool::new(false);

/// Razer Tartarus Pro remap + control daemon.
#[derive(Debug, Parser)]
#[command(name = "tartarust-daemon", version, about)]
struct Cli {
    #[command(subcommand)]
    command: DaemonCommand,
}

#[derive(Debug, Subcommand)]
enum DaemonCommand {
    /// Run the remap engine + IPC server (the normal daemon mode).
    Run {
        /// Path to the config file. Defaults to the XDG config location.
        #[arg(short, long)]
        config: Option<PathBuf>,
    },
    /// List the Tartarus Pro input nodes (does not grab; safe while in use).
    Discover,
    /// Grab the device and print each key event so you can map physical keys.
    DiscoverKeys,
    /// Make the keypad type again if a killed daemon left it silent.
    RestoreNormal,
}

pub fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let arguments = Cli::parse();
    match arguments.command {
        DaemonCommand::Run { config } => run(config),
        DaemonCommand::Discover => discover(),
        DaemonCommand::DiscoverKeys => discover_keys(),
        DaemonCommand::RestoreNormal => {
            tartarust_hid::ensure_mode(&Transport::open()?, DeviceMode::Normal)?;
            println!("The keypad is in normal mode.");
            Ok(())
        }
    }
}

fn default_config_path() -> Result<PathBuf> {
    let base = match std::env::var("XDG_CONFIG_HOME") {
        Ok(config_home) if !config_home.is_empty() => PathBuf::from(config_home),
        _ => {
            let home = std::env::var("HOME").context("HOME not set; pass --config")?;
            PathBuf::from(home).join(".config")
        }
    };
    Ok(base.join("tartarust").join("config.toml"))
}

fn run(config_path: Option<PathBuf>) -> Result<()> {
    install_grab_safety_panic_hook();

    let config_path = match config_path {
        Some(explicit_path) => explicit_path,
        None => default_config_path()?,
    };
    let config = Config::load(&config_path).context("loading config")?;
    tracing::info!(path = %config_path.display(), profile = %config.default_profile, "config loaded");

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("building tokio runtime")?;

    // Registered before DRIVER mode and the grabs, so a signal during startup is
    // queued: the default disposition runs no Drop and would leave DRIVER mode
    // on. `ctrl_c()` only registers when first polled, which is too late.
    let (mut interrupt_signal, mut terminate_signal, mut hangup_signal) = {
        let _runtime_guard = runtime.enter();
        (
            signal(SignalKind::interrupt()).context("installing SIGINT handler")?,
            signal(SignalKind::terminate()).context("installing SIGTERM handler")?,
            signal(SignalKind::hangup()).context("installing SIGHUP handler")?,
        )
    };

    let socket = tartarust_ipc::socket_path();
    let (listener, _socket_lock) = runtime
        .block_on(ipc_server::bind(&socket))
        .context("binding IPC socket")?;

    // Before the grab, or the keys pressed in between are lost.
    let mut virtual_keyboard =
        output::build_virtual_device().context("creating the virtual keyboard")?;

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();

    let input_mode = config.input_mode;
    let nodes = input::discover_keyboards()?;
    let device_thread = DeviceThread::spawn(Transport::open, engine_sender.clone());
    let mut analog_ipc = None;
    let pressure = match input_mode {
        InputMode::Digital => None,
        InputMode::Analog => {
            let reader = AnalogReader::open().context("opening the pressure reports")?;
            device_thread
                .wait_until_open()
                .context("taking control of the keypad")?;
            ANALOG_ARMED.store(true, Ordering::SeqCst);

            let snapshot = AnalogSnapshot::new();
            let (actuation_sender, updates) =
                input_thread::actuation_channel().context("creating a wake-up descriptor")?;
            analog_ipc = Some((snapshot.clone(), actuation_sender));
            Some(PressureInput {
                reader,
                actuator: Actuator::from_config(&config.analog),
                snapshot,
                updates,
            })
        }
    };
    let input = KeypadInput {
        nodes,
        pressure,
        grab: input::grab,
    };
    input_thread::spawn(input, engine_sender.clone(), device_thread.commands.clone())
        .recv()
        .expect("the input thread reports once")
        .context("taking over the keypad's keys")?;

    let tray_enabled = config.tray;

    let mut engine = Engine::new(config);
    if let Some((snapshot, update_sender)) = analog_ipc.take() {
        engine.set_analog_ipc(snapshot, update_sender);
    }
    let (service_sender, service_receiver) = tokio::sync::mpsc::unbounded_channel();
    let _engine_thread = pipeline::spawn_engine(
        engine,
        engine_receiver,
        EngineOutputs {
            write_frame: move |frame: &[InputEvent]| virtual_keyboard.emit(frame),
            device: device_thread.commands.clone(),
            services: service_sender.clone(),
        },
        DAEMON_VERSION,
    );

    let (quit_sender, mut quit_receiver) = tokio::sync::mpsc::unbounded_channel::<()>();
    runtime.block_on(async {
        tokio::spawn(services::run(
            service_receiver,
            config_path,
            engine_sender.clone(),
        ));
        tokio::spawn(ipc_server::serve(
            listener,
            engine_sender.clone(),
            quit_sender.clone(),
        ));

        appfocus::spawn(engine_sender.clone());

        // Dropping the handle tears the tray down.
        let _tray_handle = if tray_enabled {
            tray::spawn(quit_sender).await
        } else {
            tracing::info!("system tray disabled by config (tray = false)");
            None
        };

        wait_for_shutdown_signal(
            &mut interrupt_signal,
            &mut terminate_signal,
            &mut hangup_signal,
            &mut quit_receiver,
        )
        .await;
    });

    tracing::info!("signal received; shutting down");
    // `process::exit` skips Drop, which is what restores NORMAL mode.
    if input_mode == InputMode::Analog {
        device_thread.stop();
    }

    let (done_sender, done_receiver) = oneshot::channel();
    let _ = service_sender.send(ServiceRequest::Finish(done_sender));
    let finished =
        runtime.block_on(async { tokio::time::timeout(FINISH_DEADLINE, done_receiver).await });
    if finished.is_err() {
        tracing::warn!("a save was still running at exit; the previous config stays on disk");
    }

    // The engine thread cannot be joined: reader threads block in `fetch_events`
    // while holding its senders. Exiting closes their fds and releases the grabs.
    ipc_server::cleanup(&socket);
    std::process::exit(0);
}

/// Aborts on any thread panic, since unwinding one thread would leave the process
/// and its grab alive. `abort()` skips the Drop that leaves DRIVER mode, so the
/// hook sends NORMAL first.
fn install_grab_safety_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic_info| {
        default_hook(panic_info);
        if ANALOG_ARMED.load(Ordering::SeqCst) {
            eprintln!(
                "tartarust-daemon: panic in analog mode — sending NORMAL before abort \
                 (else the keypad stays mute until replug)"
            );
            let restored = tartarust_hid::restore_normal_best_effort();
            if !restored {
                eprintln!(
                    "tartarust-daemon: could NOT confirm NORMAL after panic; \
                     if the keypad does not type, UNPLUG and REPLUG it"
                );
            }
        }
        eprintln!("tartarust-daemon: thread panic — aborting to release grab / virtual device");
        std::process::abort();
    }));
}

async fn wait_for_shutdown_signal(
    interrupt_signal: &mut Signal,
    terminate_signal: &mut Signal,
    hangup_signal: &mut Signal,
    quit_receiver: &mut tokio::sync::mpsc::UnboundedReceiver<()>,
) {
    tokio::select! {
        _ = interrupt_signal.recv() => {}
        _ = terminate_signal.recv() => {}
        _ = hangup_signal.recv() => {}
        // Matching `Some` disables this branch if the channel closes, instead of
        // shutting down.
        Some(()) = quit_receiver.recv() => {}
    }
}

fn discover() -> Result<()> {
    let nodes = input::discover_required()?;
    println!("Found {} Tartarus Pro node(s):", nodes.len());
    for node in &nodes {
        let name = node.device.name().unwrap_or("<unnamed>");
        println!(
            "  {:<20} {:?}  \"{}\"",
            node.path.display(),
            node.kind,
            name
        );
    }
    Ok(())
}

fn discover_keys() -> Result<()> {
    let nodes = input::discover_keyboards()?;
    println!(
        "Grabbing {} Tartarus node(s). Press keys on the keypad.",
        nodes.len()
    );
    println!("Each line is: <down|up|repeat>  <KEY_NAME>  (code <n>)");
    println!("Ctrl-C in this terminal to stop.\n");

    let mut handles = Vec::new();
    for mut node in nodes {
        input::grab(&mut node).context("grabbing device for discovery")?;
        handles.push(thread::spawn(move || print_keys(node.device)));
    }
    for reader_thread in handles {
        let _ = reader_thread.join();
    }
    Ok(())
}

fn print_keys(mut device: RawDevice) {
    loop {
        match device.fetch_events() {
            Ok(events) => {
                for event in events {
                    if let EventSummary::Key(_, key_code, value) = event.destructure() {
                        let edge = match value {
                            1 => "down",
                            0 => "up",
                            2 => "repeat",
                            other => {
                                println!("?{other}   {key_code:?}  (code {})", key_code.0);
                                continue;
                            }
                        };
                        println!("{edge:<6} {key_code:?}  (code {})", key_code.0);
                    }
                }
            }
            Err(error) => {
                eprintln!("read error: {error}");
                return;
            }
        }
    }
}
