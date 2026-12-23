mod step_chip;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, Stateful, Window, div, transparent_black,
};
use gpui_component::input::{Input, InputEvent, InputState};
use tartarust_ipc::Request;

use crate::elements::{
    Button, InstrumentStyle, PopupLayer, ViewCallback, card, column, dismiss_layer, divider,
    floating, mono_note, remove_button, row, screen_frame, titled_card,
};
use crate::key_picker::{KeyPicker, KeyPickerEvent, anchored_key_picker, picker_trigger};
use crate::model::{
    AppState, MAX_MACRO_DELAY_MS, Macro, MacroStep, adjust_index_after_remove, unique_name,
};
use crate::store;
use crate::theme::{palette, sans_font, scaled};

const NEW_DELAY_MILLISECONDS: u64 = 50;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PickTarget {
    AddTap,
    AddPress,
    AddRelease,
    ReplaceStep(usize),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenStep {
    Key(usize),
    /// `delay_input` holds the draft for this step.
    Delay(usize),
}

pub struct Macros {
    store: Entity<AppState>,
    picker: Entity<KeyPicker>,
    pick_target: Option<PickTarget>,
    open_step: Option<OpenStep>,
    delay_input: Entity<InputState>,
    /// A draft, because writing every keystroke to the store would rename the macro on
    /// the daemon letter by letter.
    name_input: Entity<InputState>,
    /// The macro `name_input` was filled for. A name and not an index, because after a
    /// deletion another macro takes over the index.
    draft_name: String,
}

impl Macros {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe_in(&store, window, |macros, _, window, context| {
                macros.fetch_open_macro(context);
                macros.follow_open_macro(window, context);
                context.notify();
            })
            .detach();

        let picker = context.new(|context| KeyPicker::new(window, context));
        context
            .subscribe(&picker, |macros, _, event, context| match event {
                KeyPickerEvent::Picked { evdev_name } => macros.apply_pick(evdev_name, context),
                KeyPickerEvent::Dismissed => macros.close_picker(context),
            })
            .detach();

        let draft_name = open_macro_name(&store, context);
        let name_input = context
            .new(|context| InputState::new(window, context).default_value(draft_name.clone()));
        context
            .subscribe_in(&name_input, window, |macros, _, event, window, context| {
                if is_commit(event) {
                    macros.commit_name(window, context);
                    context.notify();
                }
            })
            .detach();

        let delay_input = context.new(|context| InputState::new(window, context));
        context
            .subscribe(&delay_input, |macros, _, event, context| {
                if is_commit(event) {
                    macros.commit_delay(context);
                }
            })
            .detach();

        let macros = Self {
            store,
            picker,
            pick_target: None,
            open_step: None,
            delay_input,
            name_input,
            draft_name,
        };
        macros.fetch_open_macro(context);
        macros
    }

    fn fetch_open_macro(&self, app_context: &mut App) {
        let state = self.store.read(app_context);
        let missing = state
            .open_macro()
            .filter(|open| !state.is_macro_loaded(&open.name))
            .map(|open| open.name.clone());
        if let Some(name) = missing {
            store::fetch_macro(&self.store, name, app_context);
        }
    }

    fn follow_open_macro(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let name = open_macro_name(&self.store, context);
        if name != self.draft_name {
            self.reset_name_draft(name, window, context);
            self.open_step = None;
            self.pick_target = None;
        }
    }

    fn reset_name_draft(&mut self, name: String, window: &mut Window, context: &mut Context<Self>) {
        self.draft_name = name.clone();
        self.name_input.update(context, |input, context| {
            input.set_value(name, window, context)
        });
    }

    /// Call before opening another editor or macro. GPUI delivers the old field's blur
    /// only after the switch, when its draft would land on the wrong macro.
    fn commit_drafts(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.commit_name(window, context);
        self.commit_delay(context);
    }

    fn commit_name(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let new_name = self.name_input.read(context).value().trim().to_string();
        let renamed = self.store.update(context, |state, context| {
            // The daemon saves by name, so taking another macro's name would replace it.
            if new_name.is_empty() || state.has_macro_named(&new_name) {
                return None;
            }

            let open = state.macros.get_mut(state.selected_macro)?;
            let old_name = std::mem::replace(&mut open.name, new_name.clone());
            let renamed = open.clone();
            state.macros_loaded.remove(&old_name);
            state.macros_loaded.insert(new_name.clone());
            context.notify();
            Some((old_name, renamed))
        });

        let Some((old_name, renamed)) = renamed else {
            let current_name = open_macro_name(&self.store, context);
            self.reset_name_draft(current_name, window, context);
            return;
        };
        self.draft_name = new_name;
        // There is no rename request, so the old name has to be deleted.
        store::submit(
            &self.store,
            Request::SaveMacro { r#macro: renamed },
            context,
        );
        store::submit(
            &self.store,
            Request::DeleteMacro { name: old_name },
            context,
        );
    }

    fn commit_delay(&mut self, context: &mut Context<Self>) {
        let Some(OpenStep::Delay(index)) = self.open_step else {
            return;
        };
        self.open_step = None;
        context.notify();

        let entered = self
            .delay_input
            .read(context)
            .value()
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
            .min(MAX_MACRO_DELAY_MS);
        self.edit_steps(context, |steps| match steps.get_mut(index) {
            Some(MacroStep::Delay { milliseconds }) if *milliseconds != entered => {
                *milliseconds = entered;
                true
            }
            _ => false,
        });
    }

    /// Changes the open macro's steps and saves it if `edit` returns true.
    fn edit_steps(
        &self,
        context: &mut Context<Self>,
        edit: impl FnOnce(&mut Vec<MacroStep>) -> bool,
    ) {
        let edited = self.store.update(context, |state, context| {
            let open = state.macros.get_mut(state.selected_macro)?;
            let edited = edit(&mut open.steps).then(|| open.clone())?;
            context.notify();
            Some(edited)
        });
        if let Some(edited) = edited {
            store::submit(&self.store, Request::SaveMacro { r#macro: edited }, context);
        }
        context.notify();
    }

    fn append_steps(
        &self,
        steps: impl IntoIterator<Item = MacroStep>,
        context: &mut Context<Self>,
    ) {
        self.edit_steps(context, |existing| {
            existing.extend(steps);
            true
        });
    }

    fn open_step_editor(
        &mut self,
        index: usize,
        step: &MacroStep,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.commit_drafts(window, context);
        self.open_step = Some(match step {
            MacroStep::Delay { milliseconds } => {
                self.delay_input.update(context, |input, context| {
                    input.set_value(milliseconds.to_string(), window, context);
                    input.focus(window, context);
                });
                OpenStep::Delay(index)
            }
            MacroStep::Press { .. } | MacroStep::Release { .. } => OpenStep::Key(index),
        });
        context.notify();
    }

    fn open_picker(
        &mut self,
        target: PickTarget,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.commit_drafts(window, context);
        self.pick_target = Some(target);
        if let PickTarget::ReplaceStep(index) = target {
            self.open_step = Some(OpenStep::Key(index));
        }
        self.picker
            .update(context, |picker, context| picker.reset(window, context));
        context.notify();
    }

    fn close_picker(&mut self, context: &mut Context<Self>) {
        self.pick_target = None;
        context.notify();
    }

    fn apply_pick(&mut self, evdev_name: &str, context: &mut Context<Self>) {
        let Some(target) = self.pick_target.take() else {
            return;
        };
        let press = MacroStep::Press {
            key_name: evdev_name.to_string(),
        };
        let release = MacroStep::Release {
            key_name: evdev_name.to_string(),
        };

        match target {
            PickTarget::AddTap => self.append_steps([press, release], context),
            PickTarget::AddPress => self.append_steps([press], context),
            PickTarget::AddRelease => self.append_steps([release], context),
            PickTarget::ReplaceStep(index) => {
                self.open_step = None;
                self.edit_steps(context, |steps| match steps.get_mut(index) {
                    Some(MacroStep::Press { key_name } | MacroStep::Release { key_name }) => {
                        *key_name = evdev_name.to_string();
                        true
                    }
                    _ => false,
                });
            }
        }
    }

    fn open_macro(&mut self, index: usize, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        self.store.update(context, |state, context| {
            state.selected_macro = index;
            context.notify();
        });
    }

    /// The last macro stays, so the editor always has one to show.
    fn delete_macro(&mut self, index: usize, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        let deleted_name = self.store.update(context, |state, context| {
            if state.macros.len() <= 1 || index >= state.macros.len() {
                return None;
            }

            let deleted = state.macros.remove(index);
            state.macros_loaded.remove(&deleted.name);
            let remaining = state.macros.len();
            adjust_index_after_remove(&mut state.selected_macro, index, remaining);
            context.notify();
            Some(deleted.name)
        });
        if let Some(name) = deleted_name {
            store::submit(&self.store, Request::DeleteMacro { name }, context);
        }
    }

    fn create_macro(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        let created = self.store.update(context, |state, context| {
            let created = Macro {
                name: unique_name("New Macro", |name| state.has_macro_named(name)),
                steps: Vec::new(),
            };
            state.macros.push(created.clone());
            state.macros_loaded.insert(created.name.clone());
            state.selected_macro = state.macros.len() - 1;
            context.notify();
            created
        });
        store::submit(
            &self.store,
            Request::SaveMacro { r#macro: created },
            context,
        );
    }

    fn add_delay(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        let delay = MacroStep::Delay {
            milliseconds: NEW_DELAY_MILLISECONDS,
        };
        self.append_steps([delay], context);
    }

    fn clear_steps(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        self.edit_steps(context, |steps| {
            let had_steps = !steps.is_empty();
            steps.clear();
            had_steps
        });
    }

    fn remove_step(&mut self, index: usize, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        self.edit_steps(context, |steps| {
            let exists = index < steps.len();
            if exists {
                steps.remove(index);
            }
            exists
        });
    }

    fn macro_list(&self, context: &Context<Self>) -> Div {
        let state = self.store.read(context);
        let rows = state.macros.iter().enumerate().map(|(index, listed)| {
            self.macro_row(index, listed, index == state.selected_macro, context)
        });

        titled_card("Macros")
            .flex_none()
            .w(scaled(230.))
            .child(if state.macros.is_empty() {
                placeholder("No macros yet.")
            } else {
                column().gap(scaled(6.)).children(rows)
            })
            .child(divider())
            .child(
                Button::primary("macro-new", "New macro")
                    .on_click(context.callback(Self::create_macro)),
            )
    }

    fn macro_row(
        &self,
        index: usize,
        listed: &Macro,
        is_open: bool,
        context: &Context<Self>,
    ) -> Stateful<Div> {
        let macro_row = row()
            .id(("macro-row", index))
            .gap(scaled(12.))
            .padded(13., 12.)
            .control_corners()
            .cursor_pointer()
            .on_click(context.callback(move |macros: &mut Self, window, context| {
                macros.open_macro(index, window, context);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_scaled(13.)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette::ink())
                            .truncate()
                            .child(listed.name.clone()),
                    )
                    .child(mono_note(step_count(listed)).pt(scaled(2.))),
            )
            .child(
                remove_button(("macro-row-remove", index), "✕", 15.).on_click(context.callback(
                    move |macros: &mut Self, window, context| {
                        macros.delete_macro(index, window, context);
                    },
                )),
            );

        if is_open {
            macro_row.bg(palette::rust_wash()).outlined(palette::rust())
        } else {
            macro_row
                .bg(palette::panel_0())
                .outlined(palette::line_soft())
                .hover(|style| style.bg(palette::panel_1()).border_color(palette::line()))
        }
    }

    fn editor(&self, context: &Context<Self>) -> Div {
        let state = self.store.read(context);
        let Some(open) = state.open_macro() else {
            return titled_card("Editor").child(placeholder(
                "Select a macro from the list, or create a new one.",
            ));
        };
        // Editing now would save an empty macro over the daemon's real one.
        if !state.is_macro_loaded(&open.name) {
            return card()
                .child(mono_note(open.name.clone()).text_scaled(10.))
                .child(placeholder("Loading macro steps from the daemon…"));
        }

        let steps = if open.steps.is_empty() {
            placeholder(
                "No steps yet — use + Tap, + Key down/up, or + Delay to build the sequence.",
            )
        } else {
            row().flex_wrap().gap(scaled(8.)).children(
                open.steps
                    .iter()
                    .enumerate()
                    .map(|(index, step)| self.step_chip(index, step, context)),
            )
        };
        card()
            .child(self.title_row(open))
            .child(self.toolbar(context))
            .child(divider())
            .child(steps)
    }

    fn title_row(&self, open: &Macro) -> Div {
        row()
            .justify_between()
            .gap(scaled(10.))
            .monospace()
            .text_scaled(10.)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .control_corners()
                    .outlined(transparent_black().into())
                    .hover(|style| style.border_color(palette::line_soft()))
                    .font_family(sans_font())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette::ink())
                    .child(
                        Input::new(&self.name_input)
                            .appearance(false)
                            .text_scaled(13.5),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(palette::rust())
                    .child(step_count(open)),
            )
    }

    fn toolbar(&self, context: &Context<Self>) -> Div {
        let key_buttons = [
            (PickTarget::AddTap, "+ Tap"),
            (PickTarget::AddPress, "+ Key down"),
            (PickTarget::AddRelease, "+ Key up"),
        ];
        row()
            .gap(scaled(10.))
            .padded(12., 9.)
            .control_corners()
            .bg(palette::panel_0())
            .outlined(palette::line_soft())
            .children(
                key_buttons.map(|(target, label)| self.add_key_button(target, label, context)),
            )
            .child(
                Button::ghost("macro-add-delay", "+ Delay")
                    .on_click(context.callback(Self::add_delay)),
            )
            .child(
                Button::danger("macro-clear", "Clear")
                    .on_click(context.callback(Self::clear_steps)),
            )
    }

    fn add_key_button(
        &self,
        target: PickTarget,
        label: &'static str,
        context: &Context<Self>,
    ) -> Div {
        div()
            .relative()
            .flex_none()
            .w(scaled(124.))
            .child(picker_trigger(
                label,
                label,
                context.callback(move |macros: &mut Self, window, context| {
                    macros.open_picker(target, window, context);
                }),
            ))
            .children(self.picker_panel(target))
    }

    fn picker_panel(&self, target: PickTarget) -> Option<AnyElement> {
        (self.pick_target == Some(target))
            .then(|| anchored_key_picker(&self.picker, 38.).into_any_element())
    }
}

fn is_commit(event: &InputEvent) -> bool {
    matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
}

fn open_macro_name(store: &Entity<AppState>, app_context: &App) -> String {
    store
        .read(app_context)
        .open_macro()
        .map(|open| open.name.clone())
        .unwrap_or_default()
}

fn step_count(listed: &Macro) -> String {
    format!("{} steps", listed.steps.len())
}

fn placeholder(text: &'static str) -> Div {
    mono_note(text).padded(2., 8.)
}

impl Render for Macros {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        screen_frame("Create and edit keystroke sequences that can be bound to any key.")
            .child(
                div()
                    .id("macros-body")
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .items_start()
                    .gap(scaled(22.))
                    .overflow_y_scroll()
                    .child(self.macro_list(context))
                    .child(self.editor(context).flex_1().min_w_0()),
            )
            .when(self.pick_target.is_some(), |screen| {
                screen.child(floating(
                    PopupLayer::Dismiss,
                    dismiss_layer(
                        "macros-dismiss",
                        context.callback(|macros: &mut Self, _, context| {
                            macros.close_picker(context);
                        }),
                    ),
                ))
            })
    }
}
