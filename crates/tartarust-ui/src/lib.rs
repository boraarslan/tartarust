//! The desktop app. During development it may only run inside the headless harness,
//! `scripts/headless-screenshot.sh`.

mod desktop;
mod drawing;
mod elements;
mod key_picker;
mod model;
mod screens;
mod shell;
mod store;
mod theme;

use gpui::{App, AppContext as _, Bounds, WindowBounds, WindowDecorations, WindowOptions, size};
use gpui_component::Root;
use tartarust_ipc::UI_WINDOW_CLASS;
use tracing_subscriber::EnvFilter;

use crate::model::AppState;
use crate::shell::Shell;
use crate::theme::scaled;

const DEFAULT_LOG_FILTER: &str = "info,naga=warn,gpui_renderer_wgpu=warn,wgpu_hal=warn,zbus=warn";

pub fn run_app() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new(DEFAULT_LOG_FILTER)),
        )
        .init();

    if std::env::args().nth(1).as_deref() == Some("install-desktop") {
        desktop::install_desktop_cli();
        return;
    }
    desktop::ensure_desktop_integration();

    gpui_platform::application().run(|app_context: &mut App| {
        gpui_component::init(app_context);
        theme::init(app_context);
        shell::bind_keys(app_context);

        let uses_sample = desktop::uses_sample_data();
        let store = app_context.new(|_| match uses_sample {
            true => AppState::sample(),
            false => AppState::new(),
        });
        if !uses_sample {
            store::connect(&store, app_context);
        }

        let bounds = Bounds::centered(None, size(scaled(1280.), scaled(800.)), app_context);
        let opened = app_context.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_decorations: Some(WindowDecorations::Client),
                app_id: Some(UI_WINDOW_CLASS.into()),
                ..Default::default()
            },
            move |window, app_context| {
                let shell = app_context.new(|context| Shell::new(store.clone(), window, context));
                app_context.new(|context| Root::new(shell, window, context))
            },
        );
        app_context
            .spawn(async move |_| {
                opened
                    .await
                    .expect("failed to open the tartarust-ui window");
            })
            .detach();
    });
}
