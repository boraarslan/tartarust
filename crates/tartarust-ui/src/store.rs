//! Everything that changes [`AppState`] together with the daemon. Edits are applied
//! locally first and corrected from the daemon when it refuses one.
//!
//! IPC blocks, so it runs on GPUI's background executor. Updating an entity from an
//! async task only fails while the app is quitting, which is why those results are
//! dropped.

use std::time::Duration;

use gpui::{App, AsyncApp, Entity};
use tartarust_ipc::service::{self, ServiceAction};
use tartarust_ipc::{Request, Response};

use crate::desktop;
use crate::ipc;
use crate::model::{AppState, Profile};

const LOAD_RETRIES: u32 = 12;
const LOAD_RETRY_DELAY: Duration = Duration::from_millis(500);

/// Overwrites only what the daemon owns, so the user's selection survives a reload.
fn apply_snapshot(state: &mut AppState, snapshot: ipc::Snapshot) {
    state.offline = false;
    state.unsaved = snapshot.status.unsaved_changes;
    state.status = Some(snapshot.status);
    state.active_profile = snapshot.active_profile;
    state.profiles = snapshot.profiles;
    state.profile = snapshot.profile;

    if let Some(device) = snapshot.device {
        state.device = device;
    }
    if let Some(macros) = snapshot.macros {
        state.macros = macros;
        state.macros_loaded.clear();
    }
    if state.selected_macro >= state.macros.len() {
        state.selected_macro = 0;
    }
}

async fn send_in_background(request: Request, context: &AsyncApp) -> Result<Response, ipc::Error> {
    context
        .background_executor()
        .spawn(async move { ipc::send(&request) })
        .await
}

/// Sends a request and updates the offline flag from the outcome. A refusal still
/// proves that the daemon is there.
pub async fn exchange(
    store: &Entity<AppState>,
    request: Request,
    context: &mut AsyncApp,
) -> Result<Response, ipc::Error> {
    let outcome = send_in_background(request, context).await;
    match &outcome {
        Ok(_) => set_offline(store, false, context),
        Err(error) => record_failure(store, error, context),
    }
    outcome
}

fn record_failure(store: &Entity<AppState>, error: &ipc::Error, context: &mut AsyncApp) {
    if !error.reached_daemon() {
        tracing::warn!("daemon unreachable: {error}");
        set_offline(store, true, context);
    }
}

fn set_offline(store: &Entity<AppState>, offline: bool, context: &mut AsyncApp) {
    let _ = store.update(context, |state, context| {
        if state.offline != offline {
            state.offline = offline;
            context.notify();
        }
    });
}

pub fn mark_unsaved(store: &Entity<AppState>, app_context: &mut App) {
    store.update(app_context, |state, context| {
        if !state.unsaved {
            state.unsaved = true;
            context.notify();
        }
    });
}

async fn load(store: &Entity<AppState>, context: &mut AsyncApp) -> bool {
    let snapshot = context
        .background_executor()
        .spawn(async { ipc::load_snapshot() })
        .await;
    let Ok(snapshot) = snapshot else {
        return false;
    };

    let _ = store.update(context, |state, context| {
        apply_snapshot(state, snapshot);
        context.notify();
    });
    true
}

/// Gives a daemon that was just started time to grab the device and open its socket.
async fn load_with_retries(store: &Entity<AppState>, context: &mut AsyncApp) {
    for _ in 0..LOAD_RETRIES {
        context.background_executor().timer(LOAD_RETRY_DELAY).await;
        if load(store, context).await {
            return;
        }
    }
}

pub fn reload(store: Entity<AppState>, app_context: &mut App) {
    app_context
        .spawn(async move |context| {
            if !load(&store, context).await && desktop::may_start_daemon() {
                control_daemon(&store, ServiceAction::Start, context).await;
            }
        })
        .detach();
}

/// Also starts a daemon that does not run. Unsaved edits are lost.
pub fn restart_daemon(store: &Entity<AppState>, app_context: &mut App) {
    let store = store.clone();
    app_context
        .spawn(async move |context| {
            set_offline(&store, true, context);
            control_daemon(&store, ServiceAction::Restart, context).await;
        })
        .detach();
}

async fn control_daemon(store: &Entity<AppState>, action: ServiceAction, context: &mut AsyncApp) {
    let outcome = context
        .background_executor()
        .spawn(async move { service::control(action) })
        .await;
    let start_failure = outcome.err().map(|error| error.to_string());
    let has_started = start_failure.is_none();
    let _ = store.update(context, |state, context| {
        state.start_failure = start_failure;
        context.notify();
    });
    if has_started {
        load_with_retries(store, context).await;
    }
}

/// Sends an edit that is already applied locally. When the daemon refuses it, the real
/// state is loaded again; when the daemon is gone, the edit stays.
pub fn submit(store: &Entity<AppState>, request: Request, app_context: &mut App) {
    let changes_config = ipc::changes_config(&request);
    if changes_config {
        mark_unsaved(store, app_context);
    }

    let store = store.clone();
    app_context
        .spawn(
            async move |context| match exchange(&store, request, context).await {
                Ok(Response::Error { message }) => {
                    tracing::warn!("daemon rejected mutation: {message}; resyncing");
                    resync(&store, context).await;
                }
                Ok(_) if changes_config => refresh_status(&store, context).await,
                Ok(_) | Err(_) => {}
            },
        )
        .detach();
}

async fn resync(store: &Entity<AppState>, context: &mut AsyncApp) {
    // Loading takes several round trips. If the user edits something meanwhile, load
    // once more so that edit is included, but never more than that.
    for is_last_attempt in [false, true] {
        let Ok(before) = store.read_with(context, |state, _| state.clone()) else {
            return;
        };
        let snapshot = context
            .background_executor()
            .spawn(async { ipc::load_snapshot() })
            .await;
        let Ok(snapshot) = snapshot else {
            return;
        };

        let edited_meanwhile = store
            .read_with(context, |state, _| {
                state.profile != before.profile
                    || state.macros != before.macros
                    || state.profiles != before.profiles
                    || state.status != before.status
            })
            .unwrap_or(false);
        if edited_meanwhile && !is_last_attempt {
            continue;
        }

        let _ = store.update(context, |state, context| {
            apply_snapshot(state, snapshot);
            context.notify();
        });
        return;
    }
}

/// The daemon compares the live config with the saved one, so undoing an edit by hand
/// clears the unsaved flag. A rename can also move the default and active names.
async fn refresh_status(store: &Entity<AppState>, context: &mut AsyncApp) {
    let Ok(Response::Status(latest)) = send_in_background(Request::GetStatus, context).await else {
        return;
    };

    let _ = store.update(context, |state, context| {
        state.unsaved = latest.unsaved_changes;
        if let Some(status) = state.status.as_mut() {
            status.unsaved_changes = latest.unsaved_changes;
            status.default_profile = latest.default_profile;
            status.active_profile = latest.active_profile;
        }
        context.notify();
    });
}

pub fn save_changes(store: &Entity<AppState>, app_context: &mut App) {
    let store = store.clone();
    app_context
        .spawn(async move |context| {
            match exchange(&store, Request::SaveProfile { name: None }, context).await {
                Ok(Response::Ack) => {
                    let _ = store.update(context, |state, context| {
                        state.unsaved = false;
                        context.notify();
                    });
                }
                Ok(Response::Error { message }) => {
                    tracing::warn!("daemon rejected save: {message}");
                }
                Ok(_) | Err(_) => {}
            }
        })
        .detach();
}

pub fn discard_changes(store: &Entity<AppState>, app_context: &mut App) {
    let store = store.clone();
    app_context
        .spawn(async move |context| {
            match exchange(&store, Request::DiscardChanges, context).await {
                Ok(Response::Ack) => resync(&store, context).await,
                Ok(Response::Error { message }) => {
                    tracing::warn!("daemon rejected discard: {message}");
                }
                Ok(_) | Err(_) => {}
            }
        })
        .detach();
}

/// Loads the steps of a macro that is only known by name. A macro the daemon no longer
/// has counts as loaded, or the editor would request it again on every redraw.
pub fn fetch_macro(store: &Entity<AppState>, name: String, app_context: &mut App) {
    let store = store.clone();
    app_context
        .spawn(async move |context| {
            let requested_name = name.clone();
            let outcome = context
                .background_executor()
                .spawn(async move { ipc::get_macro(&requested_name) })
                .await;

            let steps = match outcome {
                Ok(fetched) => Some(fetched.steps),
                Err(error) if error.reached_daemon() => {
                    tracing::warn!("daemon rejected GetMacro: {error}");
                    None
                }
                Err(error) => return record_failure(&store, &error, context),
            };
            let _ = store.update(context, |state, context| {
                let listed = state.macros.iter_mut().find(|listed| listed.name == name);
                if let (Some(listed), Some(steps)) = (listed, steps) {
                    listed.steps = steps;
                }
                state.macros_loaded.insert(name);
                context.notify();
            });
        })
        .detach();
}

/// Switches can overlap. Only the newest one may end `switching` or apply its profile,
/// so an older one that finishes late is dropped.
pub fn switch_profile(store: &Entity<AppState>, name: String, app_context: &mut App) {
    let generation = store.update(app_context, |state, context| {
        select_profile_named(state, &name);
        state.switching = true;
        state.switch_generation = state.switch_generation.wrapping_add(1);
        context.notify();
        state.switch_generation
    });

    let store = store.clone();
    app_context
        .spawn(async move |context| {
            let request = Request::SwitchProfile { name: name.clone() };
            match exchange(&store, request, context).await {
                Ok(Response::Error { message }) => {
                    tracing::warn!("daemon rejected switch: {message}; resyncing");
                    if finish_switch(&store, generation, None, context) {
                        resync(&store, context).await;
                    }
                }
                Ok(_) => {
                    let reply = send_in_background(Request::GetProfile { name }, context).await;
                    let profile = match reply {
                        Ok(Response::Profile(profile)) => Some(profile),
                        _ => None,
                    };
                    finish_switch(&store, generation, profile, context);
                }
                Err(_) => {
                    finish_switch(&store, generation, None, context);
                }
            }
        })
        .detach();
}

/// Returns whether this switch was still the newest.
fn finish_switch(
    store: &Entity<AppState>,
    generation: u64,
    profile: Option<Profile>,
    context: &mut AsyncApp,
) -> bool {
    store
        .update(context, |state, context| {
            if state.switch_generation != generation {
                return false;
            }

            state.switching = false;
            if let Some(profile) = profile {
                select_profile_named(state, &profile.name);
                state.profile = profile;
            }
            context.notify();
            true
        })
        .unwrap_or(false)
}

fn select_profile_named(state: &mut AppState, name: &str) {
    if let Some(index) = state
        .profiles
        .iter()
        .position(|profile| profile.name == name)
    {
        state.active_profile = index;
    }
}
