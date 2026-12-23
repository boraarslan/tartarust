//! Prints what the focus watcher would feed the engine, without touching the keypad.
//!
//!     cargo run -p tartarust-daemon --example focus_probe

use std::sync::mpsc;

use tartarust_daemon::appfocus::{self, Backend};
use tartarust_daemon::ipc_server::EngineMessage;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    println!("focus backend: {:?}", appfocus::detect_backend());
    if appfocus::detect_backend() == Backend::None {
        eprintln!("no focus backend available (need Hyprland or X11); nothing to probe");
        return;
    }
    println!("watching focus changes — focus other windows, Ctrl-C to stop\n");

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async move {
        appfocus::spawn(engine_sender);
        tokio::task::spawn_blocking(move || {
            for message in engine_receiver {
                if let EngineMessage::FocusedApp(class) = message {
                    if class.is_empty() {
                        println!("FocusedApp(<none>)");
                    } else {
                        println!("FocusedApp({class})");
                    }
                }
            }
        })
        .await
        .ok();
    });
}
