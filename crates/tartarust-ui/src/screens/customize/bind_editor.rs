use gpui::prelude::*;
use gpui::{Anchor, AnyElement, Context, Div, FontWeight, SharedString, Stateful, div};
use gpui_component::input::Input;

use tartarust_ipc::{ControlId, DeviceAction, OutputKey, StoredSetting};

use super::bind_kind::{DPI_ACTIONS, WHEEL_ACTIONS};
use super::{BindKind, Customize, EditTarget, OpenPopup, launch_command};
use crate::drawing::PartId;
use crate::elements::{
    Button, ChoiceGrid, InstrumentStyle, ViewCallback, card, column, divider, empty_panel,
    field_label, option_list, option_row, popup, remove_button, row, spacer, status_led,
};
use crate::key_picker::{anchored_key_picker, key_trigger, picker_trigger};
use crate::model::{
    AppState, BindAction, Layer, LegendTone, control_name, device_action_label, key_label,
};
use crate::theme::{palette, scaled};

impl Customize {
    /// What the selected control does.
    pub(super) fn inspector(&self, state: &AppState, context: &Context<Self>) -> Div {
        if state.view(self.device).selected == Some(PartId::Wheel) {
            return card()
                .child(row().child(key_plate("▲ ▼")))
                .child(hint("The wheel can't be remapped yet."));
        }
        match self.selected_target(context) {
            None => empty_panel("Select a key"),
            Some(target) => self.bind_editor(state, &target, context),
        }
    }

    fn bind_editor(&self, state: &AppState, target: &EditTarget, context: &Context<Self>) -> Div {
        let bind = state.bind_of(target.control, target.layer);
        let current_kind = BindKind::from_bind(bind);
        let kind = self.pending_kind.unwrap_or(current_kind);
        let kinds = ChoiceGrid::new(
            "bind-kind",
            BindKind::ALL.map(|kind| (kind, kind.label())),
            kind,
            context.listener(move |customize, kind: &BindKind, _, context| {
                customize.choose_kind(*kind, current_kind, context);
            }),
        )
        .weight(FontWeight::MEDIUM);

        card()
            .child(summary(state, target))
            .child(kinds)
            .children(self.value_editor(kind, bind, context))
            .child(divider())
            .child(
                row()
                    .child(self.other_layer(state, target, context))
                    .child(spacer())
                    .when(bind.is_some(), |footer| {
                        footer.child(Button::quiet("bind-reset", "Reset").on_click(
                            context.callback(|customize: &mut Self, _, context| {
                                customize.commit_bind(None, context);
                            }),
                        ))
                    }),
            )
    }

    /// What the control does on the layer that is not shown. A click shows it.
    fn other_layer(
        &self,
        state: &AppState,
        target: &EditTarget,
        context: &Context<Self>,
    ) -> Stateful<Div> {
        let (layer, lamp) = match target.layer {
            Layer::Base => (Layer::Hypershift, palette::amber()),
            Layer::Hypershift => (Layer::Base, palette::rust()),
        };
        let label = match (state.bind_of(target.control, layer), layer) {
            (None, Layer::Hypershift) => "Same as Base".into(),
            _ => shown_work(state, target.control, layer),
        };
        row()
            .id("other-layer")
            .min_w_0()
            .gap(scaled(8.))
            .monospace()
            .text_color(palette::dim())
            .hover(|style| style.text_color(palette::ink()))
            .cursor_pointer()
            .on_click(context.callback(move |customize: &mut Self, _, context| {
                customize.show_layer(layer, context);
            }))
            .child(status_led(Some(lamp)))
            .child(div().truncate().child(label))
    }

    /// `None` for kinds that need no value.
    fn value_editor(
        &self,
        kind: BindKind,
        bind: Option<&BindAction>,
        context: &Context<Self>,
    ) -> Option<AnyElement> {
        Some(match kind {
            BindKind::Keyboard => {
                let keys = match bind {
                    Some(BindAction::Key { keys }) => keys.as_slice(),
                    _ => &[],
                };
                self.chord_editor(keys, context).into_any_element()
            }
            BindKind::Mouse => {
                let button = match bind {
                    Some(BindAction::MouseButton { button }) => Some(*button),
                    _ => None,
                };
                self.mouse_editor(button, context).into_any_element()
            }
            BindKind::Device => {
                let action = match bind {
                    Some(BindAction::Device(action)) => Some(*action),
                    _ => None,
                };
                let group = |label, element_id, actions: &[DeviceAction]| {
                    let choices = actions
                        .iter()
                        .map(|action| (*action, device_action_label(*action)));
                    let grid = ChoiceGrid::with_optional(
                        element_id,
                        choices,
                        action,
                        context.listener(|customize, action: &DeviceAction, _, context| {
                            customize.commit_bind(Some(BindAction::Device(*action)), context);
                        }),
                    );
                    column()
                        .gap(scaled(6.))
                        .child(field_label(label))
                        .child(grid)
                };
                let mouse = self.store.read(context).naga.mouse.as_ref();
                let mut stored = mouse.into_iter().flat_map(|mouse| &mouse.stored);
                let has_single_stage = stored.any(|setting| {
                    matches!(setting, StoredSetting::DpiStages { stages, .. } if stages.len() == 1)
                });
                let dpi = group("DPI", "device-dpi", &DPI_ACTIONS);
                column()
                    .gap(scaled(12.))
                    .child(group("Wheel", "device-wheel", &WHEEL_ACTIONS))
                    .child(dpi.when(has_single_stage, |dpi| {
                        dpi.child(hint("The mouse has a single DPI stage."))
                    }))
                    .into_any_element()
            }
            BindKind::Macro => {
                let current = match bind {
                    Some(BindAction::Macro { name }) => Some(name.as_str()),
                    _ => None,
                };
                let names = self
                    .store
                    .read(context)
                    .config
                    .macros
                    .keys()
                    .map(ToString::to_string)
                    .collect();
                NameChoice {
                    names,
                    current,
                    placeholder: "Choose a macro",
                    nothing_available: "No macros yet",
                    to_action: |name| BindAction::Macro { name: name.into() },
                }
                .render(self, context)
                .into_any_element()
            }
            BindKind::Profile => {
                let current = match bind {
                    Some(BindAction::SwitchProfile { name }) => Some(name.as_str()),
                    _ => None,
                };
                let profiles = self.store.read(context).profiles(self.device);
                let names = profiles.into_iter().map(|(name, _)| name.to_string());
                let names = names.collect();
                NameChoice {
                    names,
                    current,
                    placeholder: "Choose a profile",
                    nothing_available: "No profiles yet",
                    to_action: |name| BindAction::SwitchProfile { name: name.into() },
                }
                .render(self, context)
                .into_any_element()
            }
            BindKind::Launch => {
                let text = self.launch_input.read(context).value();
                let is_open_quote = launch_command::parse(&text).is_none();
                div()
                    .child(Input::new(&self.launch_input))
                    .when(is_open_quote, |editor| {
                        let warning = hint("A quote is not closed, so this is not saved.");
                        editor.child(warning.mt(scaled(7.)).text_color(palette::amber()))
                    })
                    .into_any_element()
            }
            BindKind::Hypershift | BindKind::Disable => return None,
        })
    }

    fn mouse_editor(&self, button: Option<OutputKey>, context: &Context<Self>) -> Div {
        div()
            .relative()
            .child(key_trigger(
                "bind-mouse-button",
                button,
                "Choose a button",
                context.callback(|customize: &mut Self, window, context| {
                    customize.toggle_popup(OpenPopup::MouseButton, window, context);
                }),
            ))
            .when(self.open_popup == Some(OpenPopup::MouseButton), |editor| {
                editor.child(anchored_key_picker(&self.picker, 42.))
            })
    }

    fn chord_editor(&self, keys: &[OutputKey], context: &Context<Self>) -> Div {
        let picking = self.open_popup == Some(OpenPopup::ChordKey);
        let add_label = if keys.is_empty() {
            "+ pick a key"
        } else {
            "+ add key"
        };
        let add_button = add_key_button(add_label, picking).on_click(context.callback(
            |customize: &mut Self, window, context| {
                customize.toggle_popup(OpenPopup::ChordKey, window, context);
            },
        ));

        let pills = keys.iter().enumerate().map(|(index, key)| {
            let mut remaining = keys.to_vec();
            remaining.remove(index);
            key_pill(*key).child(remove_button(("chord-remove", index), "×", 16.).on_click(
                context.callback(move |customize: &mut Self, _, context| {
                    customize.commit_chord(remaining.clone(), context);
                }),
            ))
        });

        div()
            .relative()
            .child(
                row()
                    .flex_wrap()
                    .gap(scaled(7.))
                    .children(pills)
                    .child(add_button),
            )
            .when(picking, |editor| {
                editor.child(anchored_key_picker(&self.picker, 38.))
            })
    }
}

struct NameChoice<'bind> {
    names: Vec<String>,
    current: Option<&'bind str>,
    placeholder: &'static str,
    nothing_available: &'static str,
    to_action: fn(String) -> BindAction,
}

impl NameChoice<'_> {
    fn render(self, customize: &Customize, context: &Context<Customize>) -> Div {
        if self.names.is_empty() {
            return hint(self.nothing_available);
        }

        let label: SharedString = self.current.unwrap_or(self.placeholder).to_string().into();
        let trigger = picker_trigger(
            "bind-name",
            label,
            context.callback(|customize: &mut Customize, window, context| {
                customize.toggle_popup(OpenPopup::Names, window, context);
            }),
        )
        .when(self.current.is_none(), |trigger| {
            trigger.text_color(palette::dim())
        });

        let to_action = self.to_action;
        let options = self.names.into_iter().enumerate().map(|(index, name)| {
            let selected = self.current == Some(name.as_str());
            let action = to_action(name.clone());
            option_row(("bind-name-option", index), name, selected).on_click(context.callback(
                move |customize: &mut Customize, _, context| {
                    customize.close_popup(context);
                    customize.commit_bind(Some(action.clone()), context);
                },
            ))
        });
        let list = option_list()
            .id("bind-name-list")
            .w(scaled(280.))
            .max_h(scaled(240.))
            .overflow_y_scroll()
            .children(options);

        div().relative().child(trigger).when(
            customize.open_popup == Some(OpenPopup::Names),
            |choice| {
                let place = div().top(scaled(42.)).left_0();
                choice.child(popup(place, Anchor::TopLeft, list))
            },
        )
    }
}

fn hint(text: &'static str) -> Div {
    div().text_color(palette::dim()).child(text)
}

/// Also names usual work that has no name.
fn shown_work(state: &AppState, control: ControlId, layer: Layer) -> String {
    match state.legend(control, layer).text {
        text if text.is_empty() => "Default".into(),
        text => text,
    }
}

fn summary(state: &AppState, target: &EditTarget) -> Div {
    let legend = state.legend(target.control, target.layer);
    let (color, weight) = match (legend.tone, target.layer) {
        (LegendTone::Default, _) => (palette::dim(), FontWeight::MEDIUM),
        (_, Layer::Base) => (palette::rust(), FontWeight::SEMIBOLD),
        (_, Layer::Hypershift) => (palette::amber(), FontWeight::SEMIBOLD),
    };
    let text = shown_work(state, target.control, target.layer);
    row()
        .gap(scaled(10.))
        .min_h(scaled(32.))
        .child(key_plate(control_name(target.control).to_uppercase()))
        .child(
            div()
                .min_w_0()
                .truncate()
                .monospace()
                .text_scaled(13.5)
                .font_weight(weight)
                .text_color(color)
                .child(text),
        )
}

fn key_plate(name: impl Into<SharedString>) -> Div {
    key_face()
        .flex_none()
        .padded(11., 3.5)
        .text_scaled(15.)
        .font_weight(FontWeight::BOLD)
        .child(name.into())
}

fn key_face() -> Div {
    div()
        .control_corners()
        .bg(palette::vertical_gradient(
            palette::panel_2(),
            palette::panel_1(),
        ))
        .outlined(palette::line())
        .monospace()
        .text_color(palette::ink())
}

fn key_pill(key: OutputKey) -> Div {
    key_face()
        .flex()
        .items_center()
        .gap(scaled(7.))
        .pl(scaled(11.))
        .pr(scaled(8.))
        .py(scaled(6.))
        .text_scaled(12.)
        .font_weight(FontWeight::SEMIBOLD)
        .child(key_label(key))
}

fn add_key_button(label: &'static str, picking: bool) -> Stateful<Div> {
    let (line_color, text_color) = if picking {
        (palette::rust(), palette::ink())
    } else {
        (palette::line(), palette::dim())
    };
    row()
        .id("chord-add")
        .gap(scaled(5.))
        .padded(11., 6.)
        .control_corners()
        .outlined(line_color)
        .border_dashed()
        .text_scaled(12.)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(text_color)
        .hover(|style| {
            style
                .border_color(palette::rust())
                .text_color(palette::ink())
        })
        .cursor_pointer()
        .child(label)
}
