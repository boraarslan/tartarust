use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, Stateful, div};
use gpui_component::input::Input;

use tartarust_ipc::OutputKey;

use super::{BindKind, Customize, EditTarget, OpenPopup, launch_command};
use crate::elements::{
    Button, ChoiceGrid, InstrumentStyle, PopupLayer, ViewCallback, caption, card, column, divider,
    empty_panel, field_value, floating, labeled_field, option_list, option_row, remove_button, row,
};
use crate::key_picker::{anchored_key_picker, key_trigger, picker_trigger};
use crate::model::{BindAction, KeyId, Layer, bind_label, key_label};
use crate::theme::{palette, scaled};

impl Customize {
    pub(super) fn inspector(&self, context: &Context<Self>) -> Div {
        match self.selected_target(context) {
            None => empty_panel("⌖").child("Select a key to edit its binding"),
            Some(target) if !target.key_id.is_bindable() => wheel_notice(target.key_id),
            Some(target) => self.bind_editor(&target, context),
        }
    }

    fn bind_editor(&self, target: &EditTarget, context: &Context<Self>) -> Div {
        let state = self.store.read(context);
        let bind = state.bind_for(target.key_id, target.layer);
        let (other_layer, other_layer_label) = match target.layer {
            Layer::Base => (Layer::Hypershift, "On Hypershift"),
            Layer::Hypershift => (Layer::Base, "On Base layer"),
        };
        let other_bind = bind_label(state.bind_for(target.key_id, other_layer).as_ref());

        let current_kind = BindKind::from_bind(bind.as_ref());
        let kind = self.pending_kind.unwrap_or(current_kind);
        let kinds = ChoiceGrid::new(
            "bind-kind",
            BindKind::ALL.map(|kind| (kind, kind.label())),
            kind,
            context.listener(move |customize, kind: &BindKind, _, context| {
                customize.choose_kind(*kind, current_kind, context);
            }),
        );

        card()
            .child(bind_summary(target.key_id, bind.as_ref()))
            .child(labeled_field("Bind type", kinds))
            .child(labeled_field(
                kind.value_label(),
                self.value_editor(kind, bind.as_ref(), context),
            ))
            .child(divider())
            .child(Button::ghost("bind-reset", "Reset to default").on_click(
                context.callback(|customize: &mut Self, _, context| {
                    customize.commit_bind(None, context)
                }),
            ))
            .child(divider())
            .child(labeled_field(
                other_layer_label,
                field_value(other_bind, palette::ink()),
            ))
    }

    fn value_editor(
        &self,
        kind: BindKind,
        bind: Option<&BindAction>,
        context: &Context<Self>,
    ) -> AnyElement {
        match kind {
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
                    placeholder: "Choose a macro…",
                    nothing_available: "No macros yet — create one on the Macros screen.",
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
                let names = self
                    .store
                    .read(context)
                    .config
                    .tartarus
                    .profiles
                    .keys()
                    .map(ToString::to_string)
                    .collect();
                NameChoice {
                    names,
                    current,
                    placeholder: "Choose a profile…",
                    nothing_available: "No profiles available.",
                    to_action: |name| BindAction::SwitchProfile { name: name.into() },
                }
                .render(self, context)
                .into_any_element()
            }
            BindKind::Launch => column()
                .child(div().w_full().child(Input::new(&self.launch_input)))
                .child(
                    explanation(
                        match launch_command::parse(&self.launch_input.read(context).value()) {
                            Some(_) => {
                                "The program and its arguments. Quote an argument that contains spaces."
                            }
                            None => "A quote is not closed, so the command is not saved.",
                        },
                    )
                    .mt(scaled(7.)),
                )
                .into_any_element(),
            BindKind::Hypershift => {
                explanation("Holds the secondary layer while pressed.").into_any_element()
            }
            BindKind::Disable => {
                explanation("Key is consumed and emits nothing.").into_any_element()
            }
        }
    }

    fn mouse_editor(&self, button: Option<OutputKey>, context: &Context<Self>) -> Div {
        div()
            .relative()
            .child(key_trigger(
                "bind-mouse-button",
                button,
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
            return explanation(self.nothing_available);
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
        })
        .child(div().text_scaled(9.).text_color(palette::dim()).child("▾"));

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
            .top(scaled(42.))
            .left_0()
            .right_0()
            .max_h(scaled(240.))
            .overflow_y_scroll()
            .children(options);

        div()
            .relative()
            .child(trigger)
            .when(customize.open_popup == Some(OpenPopup::Names), |choice| {
                choice.child(floating(PopupLayer::Menu, list))
            })
    }
}

fn wheel_notice(key_id: KeyId) -> Div {
    card()
        .child(
            row()
                .justify_between()
                .child(caption("Binding"))
                .child(caption(key_id.legend()).text_color(palette::rust())),
        )
        .child(
            empty_panel("⟳")
                .child("The scroll wheel reports a relative axis, not a key —")
                .child("remapping it is pending analog/axis support."),
        )
}

fn explanation(text: &'static str) -> Div {
    field_value(text, palette::mute())
}

fn bind_summary(key_id: KeyId, bind: Option<&BindAction>) -> Div {
    row()
        .flex_wrap()
        .gap(scaled(10.))
        .child(
            key_plate()
                .padded(12., 4.)
                .text_scaled(15.)
                .font_weight(FontWeight::BOLD)
                .child(key_id.legend()),
        )
        .child(
            div()
                .text_scaled(14.)
                .text_color(palette::mute())
                .child("→"),
        )
        .child(
            field_value(bind_label(bind), palette::rust())
                .text_scaled(13.5)
                .font_weight(FontWeight::SEMIBOLD),
        )
}

fn key_plate() -> Div {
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
    key_plate()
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
