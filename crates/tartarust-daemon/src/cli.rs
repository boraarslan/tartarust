use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use evdev::raw_stream::RawDevice;
use evdev::{EventSummary, InputEvent};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::oneshot;

use tartarust_hid::Transport;
use tartarust_protocol::device::DeviceMode;

use crate::appfocus;
use crate::engine::Engine;
use crate::input::{self, DeviceNode};
use crate::ipc_server::{self, EngineMessage};
use crate::output;
use crate::pipeline::{self, EngineOutputs};
use crate::services::{self, ServiceRequest};
use crate::state::Config;
use crate::supervisor::{Hotplug, Supervisor, create_virtual_keyboard, find_keypad};
use crate::tray;

/// How long the exit waits for a save that is still running.
const FINISH_DEADLINE: Duration = Duration::from_secs(2);

/// Razer Tartarus Pro remap + control daemon.
#[derive(Debug, Parser)]
#[command(name = "tartarust-daemon", version = tartarust_ipc::BUILD_VERSION, about)]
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
        // The journal would show the codes for colours as text.
        .with_ansi(std::io::stdout().is_terminal())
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

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let (service_sender, service_receiver) = tokio::sync::mpsc::unbounded_channel();
    let input_mode = config.input_mode;
    let tray_enabled = config.tray;
    let outputs = EngineOutputs {
        write_frame: None,
        device: None,
        services: service_sender.clone(),
    };
    let engine_ended = pipeline::spawn_engine(
        Engine::new(config),
        engine_receiver,
        outputs,
        tartarust_ipc::BUILD_VERSION,
    );

    // Outside of the runtime, so that a panic in this thread drops it, which restores NORMAL mode.
    let mut supervisor = Supervisor::new(find_keypad, input_mode, engine_sender.clone());

    let (quit_sender, mut quit_receiver) = tokio::sync::mpsc::unbounded_channel::<()>();
    let is_engine_alive = runtime.block_on(async {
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
        if tray_enabled {
            let service_sender = service_sender.clone();
            tokio::spawn(async {
                // Dropping the handle tears the tray down.
                let _handle = tray::spawn(quit_sender, service_sender).await;
                std::future::pending::<()>().await
            });
        } else {
            tracing::info!("system tray disabled by config (tray = false)");
        }

        let mut hotplug = Hotplug::listen();
        let keypad_work = async {
            let mut virtual_keyboard =
                create_virtual_keyboard(output::build_virtual_device, async || {
                    hotplug.wait().await
                })
                .await;
            let write_frame = move |frame: &[InputEvent]| virtual_keyboard.emit(frame);
            let _ = engine_sender.send(EngineMessage::Output(Box::new(write_frame)));
            supervisor.run(async || hotplug.wait().await).await
        };
        let is_engine_alive = tokio::select! {
            never = keypad_work => match never {},
            () = wait_for_shutdown_signal(
                &mut interrupt_signal,
                &mut terminate_signal,
                &mut hangup_signal,
                &mut quit_receiver,
            ) => true,
            _ = engine_ended => false,
        };

        tracing::info!("shutting down");
        supervisor.stop().await;
        let (done_sender, done_receiver) = oneshot::channel();
        let _ = service_sender.send(ServiceRequest::Finish(done_sender));
        if tokio::time::timeout(FINISH_DEADLINE, done_receiver)
            .await
            .is_err()
        {
            tracing::warn!("a save was still running at exit; the previous config stays on disk");
        }
        is_engine_alive
    });

    // The engine thread cannot be joined, because others still hold senders to it.
    ipc_server::cleanup(&socket);
    if !is_engine_alive {
        tracing::error!("the engine thread has ended; see the panic above");
        std::process::exit(1);
    }
    std::process::exit(0);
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

fn require_keypad(nodes: Vec<DeviceNode>) -> Result<Vec<DeviceNode>> {
    if nodes.is_empty() {
        bail!("no Tartarus Pro (1532:0244) found; is it plugged in?");
    }
    Ok(nodes)
}

fn discover() -> Result<()> {
    let nodes = require_keypad(input::discover()?)?;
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
    let nodes = require_keypad(input::find_keyboards()?)?;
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
