mod bind_editor;
mod bind_kind;
mod launch_command;
mod naga;
mod tartarus;

pub use self::naga::fitted_plate;

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, FontWeight, Window};
use gpui_component::input::{InputEvent, InputState};
use tartarust_ipc::{ControlId, Edit, OutputKey, ProfileName, RemappedDevice};

use self::bind_kind::BindKind;
use super::PageView;
use crate::drawing::{PartId, Plate, PointerHandler, PointerPhase};
use crate::elements::{
    InstrumentStyle, PopupLayer, ViewCallback, bench, dismiss_layer, floating, page, row,
    status_led,
};
use crate::key_picker::{KeyPicked, KeyPicker};
use crate::model::{AppState, BindAction, KeyCategory, Layer};
use crate::store;
use crate::theme::{palette, scaled};

#[derive(Clone, PartialEq, Eq)]
struct EditTarget {
    profile: ProfileName,
    control: ControlId,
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
    device: RemappedDevice,
    /// Of the Naga. `None` follows the fitted one.
    plate: Option<Plate>,
    /// The Naga is shown from below.
    is_flipped: bool,
    picker: Entity<KeyPicker>,
    open_popup: Option<OpenPopup>,
    launch_input: Entity<InputState>,
    launch_draft: Option<LaunchDraft>,
    /// A kind that was chosen but has no value yet. `None` follows the stored bind.
    pending_kind: Option<BindKind>,
    target: Option<EditTarget>,
}

impl Customize {
    pub fn new(
        store: Entity<AppState>,
        device: RemappedDevice,
        window: &mut Window,
        context: &mut Context<Self>,
    ) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();

        let picker = context.new(|context| KeyPicker::new(window, context));
        context
            .subscribe(&picker, |customize, _, KeyPicked(key), context| {
                customize.apply_pick(*key, context);
            })
            .detach();

        let launch_input = context
            .new(|context| InputState::new(window, context).placeholder("firefox --new-window"));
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
            device,
            plate: None,
            is_flipped: false,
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
        let view = state.view(self.device);
        match view.selected? {
            PartId::Control(control) => Some(EditTarget {
                profile: view.opened_profile.clone(),
                control,
                layer: state.edit_layer,
            }),
            PartId::Wheel | PartId::AxisMode => None,
        }
    }

    fn close_popup(&mut self, context: &mut Context<Self>) {
        self.open_popup = None;
        context.notify();
    }

    fn toggle_popup(&mut self, popup: OpenPopup, window: &mut Window, context: &mut Context<Self>) {
        self.open_popup = (self.open_popup != Some(popup)).then_some(popup);
        let category = match self.open_popup {
            Some(OpenPopup::ChordKey) => Some(None),
            Some(OpenPopup::MouseButton) => Some(Some(KeyCategory::Mouse)),
            Some(OpenPopup::Names) | None => None,
        };
        if let Some(category) = category {
            self.picker.update(context, |picker, context| {
                picker.open(category, window, context)
            });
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
        let edit = Edit::SetBind {
            profile: target.profile,
            layer: target.layer,
            control: target.control,
            action,
        };
        store::edit(&self.store, edit, app_context);
    }

    fn commit_chord(&mut self, keys: Vec<OutputKey>, context: &mut Context<Self>) {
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

    fn apply_pick(&mut self, key: OutputKey, context: &mut Context<Self>) {
        let popup = self.open_popup.take();
        context.notify();
        let Some(target) = self.selected_target(context) else {
            return;
        };

        match popup {
            Some(OpenPopup::ChordKey) => {
                let state = self.store.read(context);
                let mut keys = match state.bind_of(target.control, target.layer) {
                    Some(BindAction::Key { keys }) => keys.clone(),
                    _ => Vec::new(),
                };
                keys.push(key);
                self.commit_chord(keys, context);
            }
            Some(OpenPopup::MouseButton) => {
                self.commit_bind(Some(BindAction::MouseButton { button: key }), context)
            }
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
            let state = self.store.read(context);
            state.bind_of(target.control, target.layer).cloned()
        });
        let kind = self
            .pending_kind
            .unwrap_or_else(|| BindKind::from_bind(bind.as_ref()));
        let stored = match bind {
            Some(BindAction::LaunchProgram { command }) => command,
            _ => Vec::new(),
        };
        let draft = selected
            .filter(|_| kind == BindKind::Launch)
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

    /// Opens the part in the panel, or closes it.
    fn choose(&mut self, part: PartId, context: &mut Context<Self>) {
        self.store.update(context, |state, context| {
            let view = state.view_mut(self.device);
            view.selected = (view.selected != Some(part)).then_some(part);
            context.notify();
        });
        if let PartId::Control(control) = part
            && let Some(plate) = naga::plate_of(control)
        {
            self.plate = Some(plate);
        }
        context.notify();
    }

    fn show_layer(&mut self, layer: Layer, context: &mut Context<Self>) {
        self.store.update(context, |state, context| {
            state.edit_layer = layer;
            context.notify();
        });
    }

    fn pointer_handler(&self, context: &Context<Self>) -> PointerHandler {
        let view = context.entity().downgrade();
        Rc::new(move |pointer, _, app_context| {
            if pointer.phase != PointerPhase::Pressed {
                return;
            }
            let _ = view.update(app_context, |customize, context| match pointer.part {
                PartId::AxisMode => customize.toggle_axis_mode(context),
                part => customize.choose(part, context),
            });
        })
    }

    fn layer_switch(&self, opened: Layer, context: &Context<Self>) -> Div {
        let option = |layer: Layer| {
            let (label, lamp, ink) = match layer {
                Layer::Base => ("BASE", palette::rust(), palette::ink()),
                Layer::Hypershift => ("HYPERSHIFT", palette::amber(), palette::amber()),
            };
            let is_open = layer == opened;
            row()
                .id(label)
                .gap(scaled(7.))
                .h(scaled(26.))
                .px(scaled(12.))
                .control_corners()
                .monospace()
                .text_scaled(10.5)
                .font_weight(FontWeight::BOLD)
                .text_color(if is_open { ink } else { palette::mute() })
                .cursor_pointer()
                .on_click(context.callback(move |customize: &mut Self, _, context| {
                    customize.show_layer(layer, context);
                }))
                .child(status_led(Some(lamp)).opacity(if is_open { 1. } else { 0.35 }))
                .child(label)
                .map(|option| match is_open {
                    true => option.bg(palette::panel_2()),
                    false => option.hover(|style| style.text_color(palette::ink())),
                })
        };
        row()
            .gap(scaled(2.))
            .p(scaled(2.))
            .control_corners()
            .bg(palette::chassis())
            .outlined(palette::line())
            .child(option(Layer::Base))
            .child(option(Layer::Hypershift))
    }
}

impl PageView for Customize {
    fn dismiss(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        // The next frame fills the field with the stored command.
        self.launch_draft = None;
        self.close_popup(context);
    }
}

impl Render for Customize {
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        self.follow_selection(window, context);

        let state = self.store.read(context);
        let on_pointer = self.pointer_handler(context);
        let board = match self.device {
            RemappedDevice::Tartarus => tartarus::board(state, on_pointer),
            RemappedDevice::Naga => self.naga_board(state, on_pointer, context),
        };
        let outline = match state.edit_layer {
            Layer::Base => palette::line_soft(),
            Layer::Hypershift => palette::amber_line(),
        };
        let switch: AnyElement = self
            .layer_switch(state.edit_layer, context)
            .into_any_element();

        page(
            bench("customize-bench", outline, Some(switch), board),
            self.inspector(state, context),
        )
        .when(self.open_popup.is_some(), |page| {
            page.child(floating(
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
