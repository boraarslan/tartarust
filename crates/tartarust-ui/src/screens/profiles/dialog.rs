use gpui::prelude::*;
use gpui::{Context, Entity, EventEmitter, Window, div};
use gpui_component::input::{Input, InputState};

use tartarust_ipc::ProfileName;

use super::transfer::{self, ImportOptions};
use crate::elements::{Button, InstrumentStyle, ViewCallback, card, dismiss_layer, switch_row};
use crate::model::AppState;
use crate::theme::{palette, scaled};

#[derive(Clone)]
enum Transfer {
    Export { profile_name: ProfileName },
    Import { rename: Entity<InputState> },
}

pub enum TransferDialogEvent {
    Cancelled,
    Finished { note: String },
}

pub struct TransferDialog {
    store: Entity<AppState>,
    transfer: Transfer,
    file_path: Entity<InputState>,
    overwrite: bool,
    running: bool,
    error: Option<String>,
}

impl EventEmitter<TransferDialogEvent> for TransferDialog {}

impl TransferDialog {
    pub fn for_export(
        store: Entity<AppState>,
        profile_name: ProfileName,
        window: &mut Window,
        context: &mut Context<Self>,
    ) -> Self {
        let file_path = context.new(|context| {
            InputState::new(window, context)
                .default_value(transfer::default_export_path(&profile_name))
        });
        Self::new(
            store,
            Transfer::Export { profile_name },
            file_path,
            window,
            context,
        )
    }

    pub fn for_import(
        store: Entity<AppState>,
        window: &mut Window,
        context: &mut Context<Self>,
    ) -> Self {
        let file_path = context.new(|context| {
            InputState::new(window, context).placeholder("~/profile.tartarust.toml")
        });
        let rename = context.new(|context| {
            InputState::new(window, context).placeholder("import under a different name (optional)")
        });
        Self::new(
            store,
            Transfer::Import { rename },
            file_path,
            window,
            context,
        )
    }

    fn new(
        store: Entity<AppState>,
        transfer: Transfer,
        file_path: Entity<InputState>,
        window: &mut Window,
        context: &mut Context<Self>,
    ) -> Self {
        file_path.update(context, |input, context| input.focus(window, context));
        Self {
            store,
            transfer,
            file_path,
            overwrite: false,
            running: false,
            error: None,
        }
    }

    /// Stays open while a transfer runs, or its error would have nowhere to appear.
    fn cancel(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        if !self.running {
            context.emit(TransferDialogEvent::Cancelled);
        }
    }

    fn confirm(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        if self.running {
            return;
        }
        self.running = true;
        self.error = None;
        context.notify();

        let store = self.store.clone();
        let overwrite = self.overwrite;
        let transfer = self.transfer.clone();
        let file_path = self.file_path.read(context).value().to_string();
        context
            .spawn(async move |dialog, context| {
                let outcome = match transfer {
                    Transfer::Export { profile_name } => {
                        transfer::export_profile(
                            &store,
                            profile_name,
                            &file_path,
                            overwrite,
                            context,
                        )
                        .await
                    }
                    Transfer::Import { rename } => {
                        let rename = rename
                            .read_with(context, |input, _| input.value().trim().to_string())
                            .ok()
                            .filter(|name| !name.is_empty())
                            .map(ProfileName::from);
                        let options = ImportOptions { rename, overwrite };
                        transfer::import_profiles(&store, &file_path, options, context).await
                    }
                };
                let _ = dialog.update(context, |dialog, context| {
                    dialog.running = false;
                    match outcome {
                        Ok(note) => context.emit(TransferDialogEvent::Finished { note }),
                        Err(error) => dialog.error = Some(error),
                    }
                    context.notify();
                });
            })
            .detach();
    }
}

struct DialogText {
    title: &'static str,
    description: String,
    overwrite_label: &'static str,
    confirm_label: &'static str,
}

impl TransferDialog {
    fn text(&self) -> DialogText {
        match &self.transfer {
            Transfer::Export { profile_name } => DialogText {
                title: "EXPORT PROFILE",
                description: format!(
                    "Writes “{profile_name}” — with the macros it references — as a portable \
                     TOML bundle. Import it on any machine."
                ),
                overwrite_label: transfer::OVERWRITE_FILE_LABEL,
                confirm_label: if self.running {
                    "Exporting…"
                } else {
                    "Export"
                },
            },
            Transfer::Import { .. } => DialogText {
                title: "IMPORT PROFILES",
                description: "Path to an exported profile bundle — or a full config.toml (e.g. \
                              ~/.config/rusty-tartarus/config.toml), which imports every \
                              profile in it. Imports apply live and persist when you press Save."
                    .to_string(),
                overwrite_label: "Overwrite existing profiles/macros",
                confirm_label: if self.running {
                    "Importing…"
                } else {
                    "Import"
                },
            },
        }
    }
}

impl Render for TransferDialog {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let text = self.text();
        let paragraph = || div().text_scaled(12.).line_height(scaled(18.));
        let rename = match &self.transfer {
            Transfer::Export { .. } => None,
            Transfer::Import { rename } => Some(rename),
        };

        let body = card()
            .w(scaled(480.))
            .p(scaled(18.))
            .border_color(palette::line())
            .shadow_lg()
            .block_mouse_down()
            .child(
                div()
                    .monospace()
                    .text_scaled(12.)
                    .text_color(palette::ink())
                    .child(text.title),
            )
            .child(
                paragraph()
                    .text_color(palette::dim())
                    .child(text.description),
            )
            .child(div().w_full().child(Input::new(&self.file_path)))
            .children(rename.map(|rename| div().w_full().child(Input::new(rename))))
            .child(switch_row(
                "transfer-overwrite",
                text.overwrite_label,
                self.overwrite,
                context.listener(|dialog, checked: &bool, _, context| {
                    dialog.overwrite = *checked;
                    context.notify();
                }),
            ))
            .children(
                self.error
                    .clone()
                    .map(|error| paragraph().text_color(palette::red()).child(error)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(scaled(8.))
                    .pt(scaled(2.))
                    .child(
                        Button::ghost("transfer-cancel", "Cancel")
                            .on_click(context.callback(Self::cancel)),
                    )
                    .child(
                        Button::primary("transfer-confirm", text.confirm_label)
                            .on_click(context.callback(Self::confirm)),
                    ),
            );

        dismiss_layer("transfer-scrim", context.callback(Self::cancel))
            .centered()
            .bg(palette::scrim())
            .child(body)
    }
}
