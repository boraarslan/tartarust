mod bind_editor;
mod bind_kind;
mod launch_command;

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{App, Context, Div, Entity, FontWeight, Window, div};
use gpui_component::input::{InputEvent, InputState};
use tartarust_ipc::Edit;

use self::bind_kind::BindKind;
use crate::elements::{
    InstrumentStyle, PopupLayer, ViewCallback, bench_stage, column, dismiss_layer, floating, row,
    screen_frame,
};
use crate::key_picker::{KeyPicker, KeyPickerEvent};
use crate::keypad::{AxisModeHandler, Keypad, KeypadMode, SelectHandler};
use crate::model::{AppState, BindAction, KeyId, Layer, ThumbAxisMode};
use crate::store;
use crate::theme::{palette, scaled};

const INSPECTOR_WIDTH: f32 = 345.0;

#[derive(Clone, PartialEq, Eq)]
struct EditTarget {
    profile: String,
    key_id: KeyId,
    layer: Layer,
}

/// What `launch_input` was filled for.
#[derive(PartialEq, Eq)]
struct LaunchDraft {
    target: EditTarget,
    stored: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenPopup {
    ChordKey,
    MouseButton,
    Names,
}

pub struct Customize {
    store: Entity<AppState>,
    picker: Entity<KeyPicker>,
    open_popup: Option<OpenPopup>,
    launch_input: Entity<InputState>,
    launch_draft: Option<LaunchDraft>,
    /// A kind that was chosen but has no value yet. `None` follows the stored bind.
    pending_kind: Option<BindKind>,
    target: Option<EditTarget>,
}

impl Customize {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();

        let picker = context.new(|context| KeyPicker::new(window, context));
        context
            .subscribe(&picker, |customize, _, event, context| match event {
                KeyPickerEvent::Picked { evdev_name } => customize.apply_pick(evdev_name, context),
                KeyPickerEvent::Dismissed => customize.close_popup(context),
            })
            .detach();

        let launch_input = context.new(|context| {
            InputState::new(window, context).placeholder("e.g. firefox --new-window")
        });
        context
            .subscribe(
                &launch_input,
                |customize, _, event: &InputEvent, context| {
                    if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                        customize.commit_launch_command(context);
                    }
                },
            )
            .detach();

        Self {
            store,
            picker,
            open_popup: None,
            launch_input,
            launch_draft: None,
            pending_kind: None,
            target: None,
        }
    }

    fn selected_target(&self, app_context: &App) -> Option<EditTarget> {
        let state = self.store.read(app_context);
        state.selected_key.map(|key_id| EditTarget {
            profile: state.opened_profile.clone(),
            key_id,
            layer: state.edit_layer,
        })
    }

    fn close_popup(&mut self, context: &mut Context<Self>) {
        self.open_popup = None;
        context.notify();
    }

    fn toggle_popup(&mut self, popup: OpenPopup, window: &mut Window, context: &mut Context<Self>) {
        self.open_popup = (self.open_popup != Some(popup)).then_some(popup);
        if matches!(
            self.open_popup,
            Some(OpenPopup::ChordKey | OpenPopup::MouseButton)
        ) {
            self.picker
                .update(context, |picker, context| picker.reset(window, context));
        }
        context.notify();
    }

    /// `None` restores the default.
    fn commit_bind(&mut self, action: Option<BindAction>, context: &mut Context<Self>) {
        self.pending_kind = None;
        context.notify();
        if let Some(target) = self.selected_target(context) {
            self.set_bind(target, action, context);
        }
    }

    fn set_bind(&self, target: EditTarget, action: Option<BindAction>, app_context: &mut App) {
        let Some(key_name) = target.key_id.evdev_name() else {
            return;
        };
        let edit = Edit::SetBind {
            profile: target.profile,
            layer: target.layer,
            key_name: key_name.to_string(),
            action,
        };
        store::edit(&self.store, edit, app_context);
    }

    fn commit_chord(&mut self, keys: Vec<String>, context: &mut Context<Self>) {
        let action = (!keys.is_empty()).then_some(BindAction::Key { keys });
        self.commit_bind(action, context);
    }

    /// Writes to the key that the text was typed for, even if another one is selected by now.
    fn commit_launch_command(&mut self, context: &mut Context<Self>) {
        let Some(draft) = &self.launch_draft else {
            return;
        };
        let text = self.launch_input.read(context).value();
        let Some(command) = launch_command::parse(&text) else {
            return;
        };
        if command == draft.stored {
            return;
        }

        let target = draft.target.clone();
        let action = (!command.is_empty()).then_some(BindAction::LaunchProgram { command });
        self.set_bind(target, action, context);
        self.pending_kind = None;
        context.notify();
    }

    fn choose_kind(&mut self, kind: BindKind, current: BindKind, context: &mut Context<Self>) {
        self.open_popup = None;
        if let Some(action) = kind.complete_action() {
            self.commit_bind(Some(action), context);
            return;
        }

        // Leaving Disable or Hypershift takes effect at once, or the key would stay dead
        // until a value is picked.
        if current.complete_action().is_some() {
            self.commit_bind(None, context);
        }
        self.pending_kind = Some(kind);
        context.notify();
    }

    fn apply_pick(&mut self, evdev_name: &str, context: &mut Context<Self>) {
        let popup = self.open_popup.take();
        context.notify();
        let Some(target) = self.selected_target(context) else {
            return;
        };

        match popup {
            Some(OpenPopup::ChordKey) => {
                let bind = self
                    .store
                    .read(context)
                    .bind_for(target.key_id, target.layer);
                let mut keys = match bind {
                    Some(BindAction::Key { keys }) => keys,
                    _ => Vec::new(),
                };
                keys.push(evdev_name.to_string());
                self.commit_chord(keys, context);
            }
            Some(OpenPopup::MouseButton) => self.commit_bind(
                Some(BindAction::MouseButton {
                    button: evdev_name.to_string(),
                }),
                context,
            ),
            Some(OpenPopup::Names) | None => {}
        }
    }

    /// Anything half-edited belongs to the key it was started on.
    fn follow_selection(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let selected = self.selected_target(context);
        if selected.is_some() && selected != self.target {
            self.commit_launch_command(context);
            self.target = selected.clone();
            self.pending_kind = None;
            self.open_popup = None;
        }

        let bind = selected.as_ref().and_then(|target| {
            self.store
                .read(context)
                .bind_for(target.key_id, target.layer)
        });
        let kind = self
            .pending_kind
            .unwrap_or_else(|| BindKind::from_bind(bind.as_ref()));
        let stored = match bind {
            Some(BindAction::LaunchProgram { command }) => command,
            _ => Vec::new(),
        };
        let draft = selected
            .filter(|target| kind == BindKind::Launch && target.key_id.is_bindable())
            .map(|target| LaunchDraft { target, stored });
        if draft == self.launch_draft {
            return;
        }

        if let Some(draft) = &draft {
            let text = launch_command::render(&draft.stored);
            self.launch_input.update(context, |input, context| {
                input.set_value(text, window, context)
            });
        }
        self.launch_draft = draft;
    }

    fn select_handler(&self) -> SelectHandler {
        let store = self.store.clone();
        Rc::new(move |key_id, layer, _, app_context| {
            store.update(app_context, |state, context| {
                let already_selected =
                    state.selected_key == Some(key_id) && state.edit_layer == layer;
                if already_selected {
                    state.selected_key = None;
                } else {
                    state.selected_key = Some(key_id);
                    state.edit_layer = layer;
                }
                context.notify();
            });
        })
    }

    fn axis_mode_handler(&self) -> AxisModeHandler {
        let store = self.store.clone();
        Rc::new(move |mode, _, app_context| {
            let profile = store.update(app_context, |state, context| {
                // Four-way mode hides the diagonal caps, a selected one included.
                if mode == ThumbAxisMode::Four
                    && matches!(state.selected_key, Some(KeyId::Thumb(direction)) if direction.is_diagonal())
                {
                    state.selected_key = None;
                }
                context.notify();
                state.opened_profile.clone()
            });
            store::edit(
                &store,
                Edit::SetThumbAxisMode { profile, mode },
                app_context,
            );
        })
    }

    fn board(&self, layer: Layer, app_context: &App) -> Div {
        let state = self.store.read(app_context);
        let (label, lamp_color, text_color) = match layer {
            Layer::Base => ("BASE", palette::rust(), palette::mute()),
            Layer::Hypershift => ("HYPERSHIFT", palette::amber(), palette::amber()),
        };
        let heading = row()
            .justify_center()
            .gap(scaled(8.))
            .monospace()
            .text_scaled(10.)
            .font_weight(FontWeight::BOLD)
            .text_color(text_color)
            .child(div().size(scaled(7.)).rounded_full().bg(lamp_color))
            .child(label);

        let binds = state.profile().layer(layer).clone();
        let keypad = Keypad::new(KeypadMode::Binds(binds), layer)
            .thumb_axis_mode(state.profile().thumb_axis_mode)
            .selected(state.selected_key.filter(|_| state.edit_layer == layer))
            .on_select(self.select_handler())
            .on_axis_mode(self.axis_mode_handler());

        column()
            .gap(scaled(12.))
            .when(layer == Layer::Hypershift, |board| {
                board
                    .pt(scaled(22.))
                    .border_t_1()
                    .border_color(palette::line_soft())
            })
            .child(heading)
            .child(keypad)
    }
}

impl Render for Customize {
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        self.follow_selection(window, context);

        let stage = bench_stage().child(
            column()
                .gap(scaled(26.))
                .child(self.board(Layer::Base, context))
                .child(self.board(Layer::Hypershift, context)),
        );

        screen_frame(
            "Click any input to remap it. The Hypershift keypad below edits the secondary layer \
             held under your thumb.",
        )
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .gap(scaled(22.))
                .child(
                    div()
                        .id("customize-stage")
                        .flex_1()
                        .min_w_0()
                        .overflow_y_scroll()
                        .child(stage),
                )
                .child(
                    div()
                        .flex_none()
                        .w(scaled(INSPECTOR_WIDTH))
                        .child(self.inspector(context)),
                ),
        )
        .when(self.open_popup.is_some(), |screen| {
            screen.child(floating(
                PopupLayer::Dismiss,
                dismiss_layer(
                    "customize-dismiss",
                    context.callback(|customize: &mut Self, _, context| {
                        customize.close_popup(context);
                    }),
                ),
            ))
        })
    }
}
