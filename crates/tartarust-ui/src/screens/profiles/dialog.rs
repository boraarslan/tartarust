use gpui::prelude::*;
use gpui::{AsyncApp, Context, Entity, EventEmitter, FontWeight, Window, div};
use gpui_component::input::{Input, InputEvent, InputState};

use tartarust_ipc::ProfileName;
use tartarust_ipc::bundle::Import;

use super::transfer::{self, ImportOptions};
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, card, column, dismiss_layer, field_label, switch_row,
};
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
    /// A file whose keys start programs. The next click imports it.
    reviewed: Option<Import>,
}

/// What a click has led to.
enum Outcome {
    Finished { note: String },
    NeedsReview(Import),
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
            InputState::new(window, context).placeholder("~/profile.tartarust.toml or config.toml")
        });
        let rename = context
            .new(|context| InputState::new(window, context).placeholder("Rename to (optional)"));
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
        context
            .subscribe(&file_path, |dialog, _, event, context| {
                if matches!(event, InputEvent::Change) {
                    dialog.reviewed = None;
                    context.notify();
                }
            })
            .detach();
        Self {
            store,
            transfer,
            file_path,
            overwrite: false,
            running: false,
            error: None,
            reviewed: None,
        }
    }

    /// Stays open while a transfer runs, or its error would have nowhere to appear.
    pub fn cancel(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        if !self.running {
            context.emit(TransferDialogEvent::Cancelled);
        }
    }

    pub fn confirm(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        if self.running {
            return;
        }
        self.running = true;
        self.error = None;
        context.notify();

        let store = self.store.clone();
        let overwrite = self.overwrite;
        let transfer = self.transfer.clone();
        let reviewed = self.reviewed.clone();
        let file_path = self.file_path.read(context).value().to_string();
        context
            .spawn(async move |dialog, context| {
                let outcome = match transfer {
                    Transfer::Export { profile_name } => transfer::export_profile(
                        &store,
                        profile_name,
                        &file_path,
                        overwrite,
                        context,
                    )
                    .await
                    .map(|note| Outcome::Finished { note }),
                    Transfer::Import { rename } => {
                        let rename =
                            rename.read_with(context, |input, _| input.value().trim().to_string());
                        let rename = (!rename.is_empty()).then(|| ProfileName::from(rename));
                        let options = ImportOptions { rename, overwrite };
                        run_import(&store, &file_path, reviewed, options, context).await
                    }
                };
                let _ = dialog.update(context, |dialog, context| {
                    dialog.running = false;
                    match outcome {
                        Ok(Outcome::Finished { note }) => {
                            context.emit(TransferDialogEvent::Finished { note });
                        }
                        Ok(Outcome::NeedsReview(import)) => dialog.reviewed = Some(import),
                        Err(error) => dialog.error = Some(error),
                    }
                    context.notify();
                });
            })
            .detach();
    }
}

/// Imports what the user has seen, even if the file has changed since.
async fn run_import(
    store: &Entity<AppState>,
    file_path: &str,
    reviewed: Option<Import>,
    options: ImportOptions,
    context: &mut AsyncApp,
) -> Result<Outcome, String> {
    let import = match reviewed {
        Some(import) => import,
        None => {
            let import = transfer::read_import(file_path, context).await?;
            if !import.commands().is_empty() {
                return Ok(Outcome::NeedsReview(import));
            }
            import
        }
    };
    let note = transfer::import_profiles(store, import, options, context).await?;
    Ok(Outcome::Finished { note })
}

fn review(import: &Import) -> impl IntoElement {
    let commands = import.commands().into_iter();
    let commands = commands.map(|command| div().monospace().text_scaled(11.).child(command));
    let additions = transfer::additions(import).into_iter();
    column()
        .id("transfer-review")
        .max_h(scaled(240.))
        .overflow_y_scroll()
        .gap(scaled(6.))
        .child(
            div()
                .text_color(palette::amber())
                .child("Keys of this file start programs:"),
        )
        .children(commands)
        .children(additions.map(field_label))
}

impl Render for TransferDialog {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let (title, action, progress, rename) = match &self.transfer {
            Transfer::Export { .. } => ("EXPORT", "Export", "Exporting…", None),
            Transfer::Import { rename } => ("IMPORT", "Import", "Importing…", Some(rename)),
        };
        let action = match (self.running, &self.reviewed) {
            (true, _) => progress,
            (false, Some(_)) => "Import anyway",
            (false, None) => action,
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
                    .text_scaled(13.)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette::ink())
                    .child(title),
            )
            .child(div().w_full().child(Input::new(&self.file_path)))
            .children(rename.map(|rename| div().w_full().child(Input::new(rename))))
            .child(switch_row(
                "transfer-overwrite",
                transfer::OVERWRITE_LABEL,
                self.overwrite,
                context.listener(|dialog, checked: &bool, _, context| {
                    dialog.overwrite = *checked;
                    context.notify();
                }),
            ))
            .children(self.reviewed.as_ref().map(review))
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(palette::red()).child(error)),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(scaled(8.))
                    .pt(scaled(2.))
                    .child(
                        Button::quiet("transfer-cancel", "Cancel")
                            .on_click(context.callback(Self::cancel)),
                    )
                    .child(
                        Button::primary("transfer-confirm", action)
                            .on_click(context.callback(Self::confirm)),
                    ),
            );

        dismiss_layer("transfer-scrim", context.callback(Self::cancel))
            .centered()
            .bg(palette::scrim())
            .child(body)
    }
}
