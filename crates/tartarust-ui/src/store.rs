//! The connection to the daemon. Everything that changes [`AppState`] together with the daemon goes
//! through here.
//!
//! Updating an entity from an async task only fails while the app is quitting, which is why those
//! results are dropped.

use std::sync::Arc;
use std::time::Duration;

use async_channel::{Receiver, RecvError};
use gpui::{App, AsyncApp, Context, Entity};
use tartarust_ipc::client::{Client, ConnectError, REPLY_TIMEOUT};
use tartarust_ipc::service::{self, ServiceAction, UNIT_NAME};
use tartarust_ipc::{
    Edit, ProfileChange, ProfileName, Refusal, RemappedDevice, Request, ServerMessage, socket_path,
};

use crate::desktop;
use crate::model::{AppState, Link, Reply};

const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);
/// A daemon that was started has to be reachable after this.
const START_DEADLINE: Duration = Duration::from_secs(3);

/// Keeps a connection to the daemon for as long as the app runs.
pub fn connect(store: &Entity<AppState>, app_context: &mut App) {
    let store = store.clone();
    app_context
        .spawn(async move |context| {
            // Only at the start: a daemon that the user stops later has to stay off.
            let mut may_start_daemon = desktop::may_start_daemon();
            let mut pause = FIRST_PAUSE;
            loop {
                let connection = context
                    .background_executor()
                    .spawn(async {
                        let socket = socket_path().map_err(ConnectError::Unreachable)?;
                        Client::connect(&socket)
                    })
                    .await;
                let link = match connection {
                    Ok(client) => {
                        may_start_daemon = false;
                        pause = FIRST_PAUSE;
                        talk(&store, client, context).await;
                        Link::Offline
                    }
                    Err(ConnectError::Unreachable(_)) => Link::Offline,
                    Err(ConnectError::OutdatedDaemon { keeps_edits }) => {
                        Link::OutdatedDaemon { keeps_edits }
                    }
                    Err(ConnectError::OutdatedClient) => Link::OutdatedClient,
                };

                let is_offline = link == Link::Offline;
                store.update(context, |state, context| {
                    if state.link != link {
                        context.notify();
                    }
                    state.connection = None;
                    state.on_disconnected(link);
                });
                if is_offline && std::mem::take(&mut may_start_daemon) {
                    control_daemon(&store, ServiceAction::Start, context).await;
                }
                context.background_executor().timer(pause).await;
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
        })
        .detach();
}

/// Returns when the connection ends.
async fn talk(store: &Entity<AppState>, client: Client, context: &mut AsyncApp) {
    let Client {
        mut reader,
        writer,
        daemon_build,
    } = client;
    let (message_sender, messages) = async_channel::unbounded();
    // Not on GPUI's background pool, which is small: this waits for as long as the daemon runs.
    std::thread::spawn(move || {
        let mut read = || {
            reader.wait_without_limit()?;
            loop {
                let message = reader.read()?;
                if message_sender.try_send(message).is_err() {
                    return Ok::<(), std::io::Error>(());
                }
            }
        };
        if let Err(error) = read() {
            tracing::warn!(%error, "the connection to the daemon ended");
        }
    });

    store.update(context, |state, context| {
        state.connection = Some(Arc::new(writer));
        state.on_connected(daemon_build);
        send_next(state, context);
    });
    while let Ok(message) = messages.recv().await {
        store.update(context, |state, context| {
            // The calibration screen redraws itself.
            if !matches!(message, ServerMessage::Pressure { .. }) {
                context.notify();
            }
            state.receive(message);
            send_next(state, context);
        });
    }
}

fn send_next(state: &mut AppState, context: &mut Context<AppState>) {
    let Some(writer) = state.connection.clone() else {
        return;
    };
    let Some((request_number, request)) = state.next_request() else {
        return;
    };

    let sender = writer.clone();
    context
        .background_executor()
        .spawn(async move {
            if let Err(error) = sender.send(&request) {
                tracing::warn!(%error, "cannot send to the daemon");
                sender.close();
            }
        })
        .detach();
    context
        .spawn(async move |state, context| {
            context.background_executor().timer(REPLY_TIMEOUT).await;
            let is_unanswered = state
                .read_with(context, |state, _| state.is_unanswered(request_number))
                .unwrap_or(false);
            if is_unanswered {
                tracing::warn!("the daemon does not answer");
                writer.close();
            }
        })
        .detach();
}

/// Returns `false` if it is refused right away.
fn submit(
    store: &Entity<AppState>,
    request: Request,
    reply: Option<Reply>,
    app_context: &mut App,
) -> bool {
    store.update(app_context, |state, context| {
        let is_accepted = state.submit(request, reply);
        send_next(state, context);
        context.notify();
        is_accepted
    })
}

/// Shows the edit and sends it. Returns `false` if it is refused right away.
pub fn edit(store: &Entity<AppState>, edit: Edit, app_context: &mut App) -> bool {
    submit(store, Request::Edit(edit), None, app_context)
}

pub fn change_profiles(
    store: &Entity<AppState>,
    device: RemappedDevice,
    change: ProfileChange,
    app_context: &mut App,
) {
    edit(store, Edit::Profile { device, change }, app_context);
}

/// Like [`edit`], but waits for the daemon's answer. Fails if the connection ends before it.
pub async fn edit_and_wait(
    store: &Entity<AppState>,
    edit: Edit,
    context: &mut AsyncApp,
) -> Result<Result<(), Refusal>, RecvError> {
    let (reply_sender, reply) = async_channel::bounded(1);
    let _ = context
        .update(|app_context| submit(store, Request::Edit(edit), Some(reply_sender), app_context));
    reply.recv().await
}

/// Opens the profile and makes the device use it.
pub fn switch_profile(
    store: &Entity<AppState>,
    device: RemappedDevice,
    profile: ProfileName,
    app_context: &mut App,
) {
    let request = Request::SelectProfile {
        device,
        profile: profile.clone(),
    };
    if submit(store, request, None, app_context) {
        store.update(app_context, |state, _| {
            state.view_mut(device).opened_profile = profile;
        });
    }
}

/// Anything but an edit, a save or a discard.
pub fn request(store: &Entity<AppState>, request: Request, app_context: &mut App) {
    submit(store, request, None, app_context);
}

pub fn save_changes(store: &Entity<AppState>, app_context: &mut App) {
    submit(store, Request::Save, None, app_context);
}

pub fn discard_changes(store: &Entity<AppState>, app_context: &mut App) {
    submit(store, Request::Discard, None, app_context);
}

/// The pressures of the grid keys, as they change. Drop the receiver to stop them.
pub fn watch_pressure(store: &Entity<AppState>, app_context: &mut App) -> Receiver<Vec<u8>> {
    let (watcher, pressures) = async_channel::unbounded();
    store.update(app_context, |state, context| {
        state.watch_pressure(watcher);
        send_next(state, context);
    });
    pressures
}

/// Also starts a daemon that does not run.
pub fn restart_daemon(store: &Entity<AppState>, app_context: &mut App) {
    let store = store.clone();
    app_context
        .spawn(async move |context| {
            control_daemon(&store, ServiceAction::Restart, context).await;
        })
        .detach();
}

async fn control_daemon(store: &Entity<AppState>, action: ServiceAction, context: &mut AsyncApp) {
    let outcome = context
        .background_executor()
        .spawn(async move { service::control(action) })
        .await;
    let has_started = outcome.is_ok();
    store.update(context, |state, context| {
        state.start_failure = outcome.err().map(|error| error.to_string());
        context.notify();
    });
    if !has_started {
        return;
    }

    // systemd counts a daemon as started that ends right away.
    let store = store.clone();
    context
        .spawn(async move |context| {
            context.background_executor().timer(START_DEADLINE).await;
            store.update(context, |state, context| {
                if state.link == Link::Offline {
                    let reason =
                        format!("it ended again. Its log: journalctl --user -u {UNIT_NAME}");
                    state.start_failure = Some(reason);
                    context.notify();
                }
            });
        })
        .detach();
}
