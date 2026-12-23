use gpui::prelude::*;
use gpui::{Context, Div, FontWeight, MouseButton, Stateful, div};

use super::pressure::PressureMeter;
use super::{Calibration, Threshold};
use crate::elements::{
    Button, InstrumentStyle, SliderAccent, SliderRow, ViewCallback, column, divider, field_label,
    note, popup_panel, remove_button, switch_row,
};
use crate::key_picker::key_trigger;
use crate::keypad::cap_width;
use crate::model::{KeyId, title_case_key};
use crate::theme::{palette, scaled};

/// The width of the key picker, which opens inside the key editor.
const KEY_EDITOR_WIDTH: f32 = 280.0;
const DRAWER_WIDTH: f32 = 300.0;
const DRAWER_INSET: f32 = 10.0;
/// Keeps the toolbar clear of the drawer, since it holds the only way out of Edit Mode.
pub const SPACE_FOR_DRAWER: f32 = DRAWER_WIDTH + DRAWER_INSET + 22.0;

impl Calibration {
    pub(super) fn key_editor(&self, key_id: KeyId, context: &Context<Self>) -> Option<Div> {
        let edit = self.key_edit.as_ref()?;
        let config = self.config_of(key_id)?;
        let mut marks = vec![
            (edit.release, palette::mute()),
            (edit.actuation, palette::rust()),
        ];
        if edit.second_step {
            marks.push((edit.second_point, palette::amber()));
        }

        let distance = scaled(cap_width(key_id) * 1.05);
        let close_button =
            remove_button("key-editor-close", "✕", 14.).on_click(context.callback(
                |calibration: &mut Self, _, context| calibration.close_key_editor(context),
            ));

        let heading = panel_title(format!(
            "{} · #{}",
            title_case_key(&config.key_name),
            edit.index
        ))
        .flex()
        .items_center()
        .justify_between()
        .gap(scaled(10.))
        .child(close_button);

        let editor = popup_panel()
            .top_0()
            .map(|editor| {
                if opens_to_the_left(key_id) {
                    editor.right(distance)
                } else {
                    editor.left(distance)
                }
            })
            .w(scaled(KEY_EDITOR_WIDTH))
            .gap(scaled(12.))
            .p(scaled(14.))
            // It sits inside the cap, which would take the release as a click on itself.
            .on_mouse_up(MouseButton::Left, |_, _, app_context| {
                app_context.stop_propagation()
            })
            .child(heading)
            .child(PressureMeter {
                label: "Live pressure",
                pressure: self.animation.level(edit.index),
                marks,
            })
            .child(divider())
            .child(self.threshold_row(Threshold::Actuation))
            .child(self.threshold_row(Threshold::Release))
            .child(divider())
            .child(switch_row(
                "second-step",
                "Dual-step (second function)",
                edit.second_step,
                context.listener(|calibration, enabled: &bool, window, context| {
                    calibration.set_second_step(*enabled, window, context);
                }),
            ))
            .when(edit.second_step, |editor| {
                editor
                    .child(
                        self.threshold_row(Threshold::SecondActuation)
                            .accent(SliderAccent::Drift),
                    )
                    .child(self.second_key_field(&edit.second_key, context))
            })
            .child(divider())
            .child(
                Button::ghost("key-editor-reset", "Reset to default")
                    .on_click(context.callback(Self::reset_key)),
            );
        Some(editor)
    }

    fn threshold_row(&self, threshold: Threshold) -> SliderRow {
        self.controls.get(threshold).row(threshold)
    }

    fn second_key_field(&self, key_name: &str, context: &Context<Self>) -> Div {
        column()
            .gap(scaled(6.))
            .child(field_label("Second action (key)"))
            .child(key_trigger(
                "second-key",
                Some(key_name),
                context.callback(Self::toggle_picker),
            ))
            .when(self.picker_open, |field| field.child(self.picker.clone()))
            .child(note(
                "Fires when pressed past the second point. Must be deeper than actuation.",
            ))
    }

    /// Docked without a backdrop, so the selection can still be changed on the keypad.
    pub(super) fn edit_drawer(&self, context: &Context<Self>) -> Stateful<Div> {
        let selected_count = self.multi_selected.len();
        let drawer = popup_panel()
            .id("calibration-drawer")
            .top(scaled(DRAWER_INSET))
            .right(scaled(DRAWER_INSET))
            .bottom(scaled(DRAWER_INSET))
            .w(scaled(DRAWER_WIDTH))
            .gap(scaled(12.))
            .p(scaled(18.))
            .overflow_y_scroll()
            .child(panel_title(format!(
                "Edit Mode · {selected_count} selected"
            )))
            .child(selection_buttons(context));

        if selected_count == 0 {
            return drawer.child(note(
                "No keys selected — click caps on the board to add them.",
            ));
        }
        // Without the daemon a cap can be selected but has no settings.
        if self.multi_selected_configs().next().is_none() {
            return drawer.child(note(
                "The selected caps have no analog config to edit — daemon offline?",
            ));
        }

        let deepest_pressure = self
            .multi_selected_configs()
            .map(|config| self.animation.level(config.index))
            .max()
            .unwrap_or(0);
        let key_names = self
            .multi_selected_configs()
            .map(|config| title_case_key(&config.key_name))
            .collect::<Vec<_>>()
            .join(", ");
        drawer
            .child(PressureMeter {
                label: "Live pressure (max of selection)",
                pressure: deepest_pressure,
                marks: vec![
                    (self.bulk_release, palette::mute()),
                    (self.bulk_actuation, palette::rust()),
                ],
            })
            .child(divider())
            .child(self.threshold_row(Threshold::BulkActuation))
            .child(self.threshold_row(Threshold::BulkRelease))
            .child(note(
                "Applies to every selected key. Each key keeps its own second function.",
            ))
            .child(note(key_names))
    }
}

fn selection_buttons(context: &Context<Calibration>) -> Div {
    div()
        .flex()
        .gap(scaled(8.))
        .child(
            Button::ghost("drawer-clear", "Clear all").on_click(context.callback(
                |calibration: &mut Calibration, _, context| {
                    calibration.multi_selected.clear();
                    context.notify();
                },
            )),
        )
        .child(
            Button::ghost("drawer-select-all", "Select all").on_click(context.callback(
                |calibration: &mut Calibration, _, context| {
                    calibration.multi_selected = KeyId::analog_keys().collect();
                    context.notify();
                },
            )),
        )
}

fn panel_title(title: String) -> Div {
    div()
        .monospace()
        .text_scaled(12.5)
        .font_weight(FontWeight::SEMIBOLD)
        .child(title)
}

/// Keys near the right edge open their editor over the keypad, or it would leave the
/// window.
fn opens_to_the_left(key_id: KeyId) -> bool {
    match key_id {
        KeyId::Grid(index) => index % 5 >= 3,
        KeyId::Space | KeyId::ThumbButton | KeyId::Thumb(_) => true,
        KeyId::Wheel(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editors_open_towards_the_middle_of_the_keypad() {
        for key_id in [KeyId::Grid(0), KeyId::Grid(2), KeyId::Grid(17)] {
            assert!(!opens_to_the_left(key_id), "{key_id:?}");
        }
        for key_id in [
            KeyId::Grid(3),
            KeyId::Grid(4),
            KeyId::Grid(18),
            KeyId::Space,
        ] {
            assert!(opens_to_the_left(key_id), "{key_id:?}");
        }
    }
}
