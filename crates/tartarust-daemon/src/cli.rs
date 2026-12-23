use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use evdev::{Device, EventSummary};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;

use tartarust_hid::Transport;

use crate::analog_source;
use crate::appfocus;
use crate::device;
use crate::engine::Engine;
use crate::input::{self, NodeKind};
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

    // Do the fallible setup before grabbing or spawning the engine: a later early
    // return would drop `output`, whose Drop joins a thread that is still waiting
    // on the engine's sender, and deadlock while the keypad is grabbed.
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

    let output = output::spawn().context("starting output device")?;
    let output_sender = output.sender();

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();

    let mut analog_ipc = None;
    // Dropping a node releases its grab, so grabbed-but-unread nodes have to live
    // until the process exits.
    let mut grab_holds: Vec<input::DeviceNode> = Vec::new();
    let analog = match config.input_mode {
        InputMode::Digital => {
            let nodes = input::discover_required()?;
            let plan = input::plan_grabs(
                &nodes
                    .iter()
                    .map(|node| (node.kind, node.interface))
                    .collect::<Vec<_>>(),
            );
            if plan.warn_rollover {
                tracing::warn!(
                    "no confirmed N-key-rollover (interface 1) keyboard node found \
                     for the Tartarus Pro; simultaneous key presses may be capped \
                     at 6 (grabbing the available keyboard node(s) as a fallback)"
                );
            }

            let no_drop: analog_source::ClaimedKeys = Arc::new(RwLock::new(HashSet::new()));
            let mut grabbed_any = false;
            for (mut node, do_grab) in nodes.into_iter().zip(plan.grab) {
                if node.kind != NodeKind::Keyboard {
                    tracing::debug!(
                        path = %node.path.display(),
                        kind = ?node.kind,
                        "not a keyboard node; leaving ungrabbed (events pass through to the OS)",
                    );
                    continue;
                }
                if !do_grab {
                    tracing::warn!(
                        path = %node.path.display(),
                        "grab plan declined a keyboard node; skipping it",
                    );
                    continue;
                }
                input::grab(&mut node).context("grabbing device node")?;
                pipeline::spawn_reader(node, engine_sender.clone(), no_drop.clone());
                grabbed_any = true;
            }
            if !grabbed_any {
                tracing::warn!(
                    "found the Tartarus Pro but no keyboard node to grab; remap is inactive"
                );
            }
            None
        }
        InputMode::Analog => {
            tracing::info!(
                "input_mode = analog: enabling DRIVER mode (hybrid: grid analog + \
                 thumb-area digital keys via evdev grab)"
            );
            let snapshot = analog_source::AnalogSnapshot::new();
            let (update_sender, update_receiver) =
                mpsc::channel::<analog_source::ActuationUpdate>();
            let drop_keys: analog_source::ClaimedKeys = Arc::new(RwLock::new(HashSet::new()));
            // Started before anything is grabbed, so this `?` cannot deadlock.
            let source = analog_source::spawn(
                config.analog.clone(),
                engine_sender.clone(),
                &ANALOG_ARMED,
                snapshot.clone(),
                update_receiver,
                drop_keys.clone(),
            )
            .context("starting analog input source (is the device plugged in and accessible?)")?;
            analog_ipc = Some((snapshot, update_sender));

            let nodes = input::discover_required()?;
            let plan = input::plan_grabs_analog(
                &nodes
                    .iter()
                    .map(|node| (node.kind, node.interface))
                    .collect::<Vec<_>>(),
            );
            let mut read_any = false;
            for ((mut node, do_grab), do_read) in nodes.into_iter().zip(plan.grab).zip(plan.read) {
                if !do_grab {
                    tracing::debug!(
                        path = %node.path.display(),
                        kind = ?node.kind,
                        "not a keyboard node; leaving ungrabbed (events pass through to the OS)",
                    );
                    continue;
                }
                input::grab(&mut node).context("grabbing device node")?;
                if do_read {
                    pipeline::spawn_reader(node, engine_sender.clone(), drop_keys.clone());
                    read_any = true;
                } else {
                    tracing::info!(
                        path = %node.path.display(),
                        "grabbed without reading (digital dupe suppressor in analog mode)",
                    );
                    grab_holds.push(node);
                }
            }
            if !read_any {
                tracing::warn!(
                    "found the Tartarus Pro but no keyboard node to read; thumb-area \
                     digital binds are inactive (grid analog input still works)"
                );
            }
            Some(source)
        }
    };

    // Only now, because the analog source has just used the same control node, and two
    // conversations at once would mix up their answers.
    let device_sender = device::spawn(Transport::open, engine_sender.clone());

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
            keys: output_sender,
            device: device_sender,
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
    // `process::exit` skips Drop, so the analog source is joined first to
    // restore NORMAL mode.
    if let Some(source) = analog {
        tracing::info!("restoring device to NORMAL mode (joining analog source)");
        source.stop_and_join();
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
    let nodes = input::discover_required()?;
    let plan = input::plan_grabs(
        &nodes
            .iter()
            .map(|node| (node.kind, node.interface))
            .collect::<Vec<_>>(),
    );
    let grab_count = nodes
        .iter()
        .zip(&plan.grab)
        .filter(|(node, planned)| node.kind == NodeKind::Keyboard && **planned)
        .count();
    println!("Grabbing {grab_count} Tartarus node(s). Press keys on the keypad.");
    println!("Each line is: <down|up|repeat>  <KEY_NAME>  (code <n>)");
    println!("Ctrl-C in this terminal to stop.\n");

    let mut handles = Vec::new();
    for (mut node, do_grab) in nodes.into_iter().zip(plan.grab) {
        if node.kind != NodeKind::Keyboard || !do_grab {
            continue;
        }
        input::grab(&mut node).context("grabbing device for discovery")?;
        handles.push(thread::spawn(move || print_keys(node.device)));
    }
    for reader_thread in handles {
        let _ = reader_thread.join();
    }
    Ok(())
}

fn print_keys(mut device: Device) {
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
