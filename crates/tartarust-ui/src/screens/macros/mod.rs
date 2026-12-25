mod step_chip;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, Entity, FontWeight, Stateful, Window, div, transparent_black,
};
use gpui_component::input::{Input, InputEvent, InputState};
use tartarust_ipc::{Edit, MacroName, OutputKey};

use super::PageView;
use crate::elements::{
    Button, InstrumentStyle, PopupLayer, ViewCallback, card, column, dismiss_layer, divider,
    empty_panel, floating, page_frame, remove_button, row, spacer,
};
use crate::key_picker::{KeyPicked, KeyPicker, anchored_key_picker};
use crate::model::{AppState, MAX_MACRO_DELAY_MS, Macro, MacroStep, unique_name};
use crate::store;
use crate::theme::{palette, scaled};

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
    /// The macro `name_input` was filled for.
    draft_name: MacroName,
}

impl Macros {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe_in(&store, window, |macros, _, window, context| {
                macros.follow_open_macro(window, context);
                context.notify();
            })
            .detach();

        let picker = context.new(|context| KeyPicker::new(window, context));
        context
            .subscribe(&picker, |macros, _, KeyPicked(key), context| {
                macros.apply_pick(*key, context);
            })
            .detach();

        let draft_name = open_macro_name(&store, context);
        let name_input = context
            .new(|context| InputState::new(window, context).default_value(draft_name.to_string()));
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

        Self {
            store,
            picker,
            pick_target: None,
            open_step: None,
            delay_input,
            name_input,
            draft_name,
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

    fn reset_name_draft(
        &mut self,
        name: MacroName,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.draft_name = name.clone();
        self.name_input.update(context, |input, context| {
            input.set_value(name.to_string(), window, context)
        });
    }

    /// Call before opening another editor or macro. GPUI delivers the old field's blur
    /// only after the switch, when its draft would land on the wrong macro.
    fn commit_drafts(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.commit_name(window, context);
        self.commit_delay(context);
    }

    fn commit_name(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let new_name = MacroName::from(self.name_input.read(context).value().trim());
        let is_gone = self.store.read(context).open_macro().is_none();
        if is_gone || new_name == self.draft_name {
            return;
        }
        let rename = Edit::RenameMacro {
            name: self.draft_name.clone(),
            new_name: new_name.clone(),
        };
        if store::edit(&self.store, rename, context) {
            self.draft_name = new_name;
        } else {
            self.reset_name_draft(self.draft_name.clone(), window, context);
        }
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
        let Some((name, open)) = self.store.read(context).open_macro() else {
            return;
        };
        let (name, mut steps) = (name.clone(), open.steps.clone());
        if edit(&mut steps) {
            store::edit(&self.store, Edit::SetMacro { name, steps }, context);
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
        self.picker.update(context, |picker, context| {
            picker.open(None, window, context)
        });
        context.notify();
    }

    fn close_picker(&mut self, context: &mut Context<Self>) {
        self.pick_target = None;
        context.notify();
    }

    fn apply_pick(&mut self, picked: OutputKey, context: &mut Context<Self>) {
        let Some(target) = self.pick_target.take() else {
            return;
        };
        let press = MacroStep::Press { key: picked };
        let release = MacroStep::Release { key: picked };

        match target {
            PickTarget::AddTap => self.append_steps([press, release], context),
            PickTarget::AddPress => self.append_steps([press], context),
            PickTarget::AddRelease => self.append_steps([release], context),
            PickTarget::ReplaceStep(index) => {
                self.open_step = None;
                self.edit_steps(context, |steps| match steps.get_mut(index) {
                    Some(MacroStep::Press { key } | MacroStep::Release { key }) => {
                        *key = picked;
                        true
                    }
                    _ => false,
                });
            }
        }
    }

    fn open_macro(&mut self, name: MacroName, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        self.store.update(context, |state, context| {
            state.selected_macro = Some(name);
            context.notify();
        });
    }

    fn delete_macro(&mut self, name: MacroName, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        store::edit(&self.store, Edit::DeleteMacro { name }, context);
    }

    fn create_macro(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.commit_drafts(window, context);
        let existing = &self.store.read(context).config.macros;
        let name: MacroName = unique_name("Macro", |name| existing.contains_key(name)).into();
        let create = Edit::SetMacro {
            name: name.clone(),
            steps: Vec::new(),
        };
        if store::edit(&self.store, create, context) {
            self.open_macro(name, window, context);
        }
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

    fn macro_list(&self, state: &AppState, context: &Context<Self>) -> Div {
        let open_name = state.open_macro().map(|(name, _)| name);
        let macros = state.config.macros.iter().enumerate();
        let rows = macros.map(|(index, (name, listed))| {
            self.macro_row(index, name, listed, open_name == Some(name), context)
        });
        card()
            .flex_none()
            .w(scaled(230.))
            .when(!state.config.macros.is_empty(), |list| {
                list.child(column().gap(scaled(6.)).children(rows))
            })
            .child(
                Button::primary("macro-new", "New macro")
                    .text_center()
                    .on_click(context.callback(Self::create_macro)),
            )
    }

    fn macro_row(
        &self,
        index: usize,
        name: &MacroName,
        listed: &Macro,
        is_open: bool,
        context: &Context<Self>,
    ) -> Stateful<Div> {
        let (opened_name, deleted_name) = (name.clone(), name.clone());
        let macro_row = row()
            .id(("macro-row", index))
            .gap(scaled(8.))
            .h(scaled(38.))
            .pl(scaled(12.))
            .pr(scaled(10.))
            .control_corners()
            .cursor_pointer()
            .on_click(context.callback(move |macros: &mut Self, window, context| {
                macros.open_macro(opened_name.clone(), window, context);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(name.to_string()),
            )
            .child(
                div()
                    .monospace()
                    .text_scaled(10.5)
                    .text_color(palette::mute())
                    .child(listed.steps.len().to_string()),
            )
            .child(
                remove_button(("macro-row-remove", index), "×", 17.).on_click(context.callback(
                    move |macros: &mut Self, window, context| {
                        macros.delete_macro(deleted_name.clone(), window, context);
                    },
                )),
            );

        if is_open {
            macro_row.bg(palette::rust_wash()).outlined(palette::rust())
        } else {
            macro_row
                .bg(palette::panel_0())
                .outlined(palette::line_soft())
                .hover(|style| style.border_color(palette::line()))
        }
    }

    fn editor(&self, state: &AppState, context: &Context<Self>) -> Div {
        let Some((_, open)) = state.open_macro() else {
            return empty_panel("Create a macro");
        };
        let title = div()
            .control_corners()
            .outlined(transparent_black().into())
            .hover(|style| style.border_color(palette::line_soft()))
            .font_weight(FontWeight::SEMIBOLD)
            .child(
                Input::new(&self.name_input)
                    .appearance(false)
                    .text_scaled(14.),
            );
        let key_buttons = [
            (PickTarget::AddTap, "+ Tap"),
            (PickTarget::AddPress, "+ Key down"),
            (PickTarget::AddRelease, "+ Key up"),
        ];
        let toolbar = row()
            .gap(scaled(9.))
            .children(
                key_buttons.map(|(target, label)| self.add_key_button(target, label, context)),
            )
            .child(
                Button::quiet("macro-add-delay", "+ Delay")
                    .on_click(context.callback(Self::add_delay)),
            )
            .child(spacer())
            .when(!open.steps.is_empty(), |toolbar| {
                toolbar.child(
                    Button::danger("macro-clear", "Clear")
                        .on_click(context.callback(Self::clear_steps)),
                )
            });

        let steps = open.steps.iter().enumerate();
        let steps: Vec<AnyElement> = steps
            .map(|(index, step)| self.step_chip(index, step, context))
            .collect();
        card()
            .child(title)
            .child(toolbar)
            .when(!steps.is_empty(), |editor| {
                editor
                    .child(divider())
                    .child(row().flex_wrap().gap(scaled(7.)).children(steps))
            })
    }

    fn add_key_button(
        &self,
        target: PickTarget,
        label: &'static str,
        context: &Context<Self>,
    ) -> Div {
        let is_open = self.pick_target == Some(target);
        div()
            .relative()
            .flex_none()
            .child(
                Button::quiet(label, label)
                    .when(is_open, |button| {
                        button
                            .border_color(palette::rust())
                            .text_color(palette::ink())
                    })
                    .on_click(context.callback(move |macros: &mut Self, window, context| {
                        macros.open_picker(target, window, context);
                    })),
            )
            .children(self.picker_panel(target))
    }

    fn picker_panel(&self, target: PickTarget) -> Option<AnyElement> {
        (self.pick_target == Some(target))
            .then(|| anchored_key_picker(&self.picker, 34.).into_any_element())
    }
}

fn is_commit(event: &InputEvent) -> bool {
    matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur)
}

fn open_macro_name(store: &Entity<AppState>, app_context: &App) -> MacroName {
    store
        .read(app_context)
        .open_macro()
        .map(|(name, _)| name.clone())
        .unwrap_or_default()
}

impl PageView for Macros {
    fn dismiss(&mut self, window: &mut Window, context: &mut Context<Self>) {
        if self.pick_target.is_none() {
            self.reset_name_draft(self.draft_name.clone(), window, context);
            self.open_step = None;
        }
        self.close_picker(context);
    }
}

impl Render for Macros {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let state = self.store.read(context);
        page_frame()
            .id("macros-page")
            .overflow_y_scroll()
            .child(self.macro_list(state, context))
            .child(self.editor(state, context).flex_1().min_w_0())
            .when(self.pick_target.is_some(), |page| {
                page.child(floating(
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
