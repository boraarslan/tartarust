mod key_edit;
mod panels;
mod pressure;
mod threshold;
mod travel;

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, Task, WeakEntity, Window};
use tartarust_ipc::config::{AnalogKey, InputMode};
use tartarust_ipc::{DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, Edit, KeypadPresence};

use self::key_edit::{DEEPEST_FIRST_STEP, KeyEdit, ordered_actuation};
use self::pressure::PressureAnimation;
use self::threshold::{Threshold, ThresholdControls};
use crate::elements::{
    Button, Notice, PopupLayer, ViewCallback, bench_stage, dismiss_layer, floating,
    redraw_next_frame, row, screen_frame,
};
use crate::key_picker::{KeyPicker, KeyPickerEvent};
use crate::keypad::{CapPhase, CapPointer, Keypad, KeypadMode, PointerHandler};
use crate::model::{AppState, KeyId, Layer, Link};
use crate::store;
use crate::theme::{palette, scaled};

pub struct Calibration {
    store: Entity<AppState>,
    /// Kept out of the store, or every pressure change would redraw the whole window.
    pressures: Vec<u8>,
    animation: PressureAnimation,
    controls: ThresholdControls,
    /// The field that is being typed in. Rewriting its text would move the caret.
    typing_in: Option<Threshold>,

    key_edit: Option<KeyEdit>,
    picker: Entity<KeyPicker>,
    picker_open: bool,

    edit_mode: bool,
    /// The keys Edit Mode changes, or the ones a drag has covered so far.
    multi_selected: BTreeSet<KeyId>,
    dragging: bool,
    bulk_actuation: u8,
    bulk_release: u8,

    /// Dropping the task tells the daemon to stop.
    _pressure_watch: Task<()>,
}

impl Calibration {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();
        // A key selected on another screen would open its editor right away.
        store.update(context, |state, context| {
            if state.selected_key.take().is_some() {
                context.notify();
            }
        });

        let picker = context.new(|context| KeyPicker::new(window, context));
        context
            .subscribe(&picker, |calibration, _, event, context| {
                calibration.picker_open = false;
                if let KeyPickerEvent::Picked { evdev_name } = event {
                    calibration.set_second_key(evdev_name, context);
                }
                context.notify();
            })
            .detach();

        let pressures = store::watch_pressure(&store, context);
        let watch = context.spawn(async move |calibration: WeakEntity<Self>, context| {
            while let Ok(pressures) = pressures.recv().await {
                let _ = calibration.update(context, |calibration, context| {
                    calibration.pressures = pressures;
                    context.notify();
                });
            }
        });

        let mut calibration = Self {
            store,
            pressures: Vec::new(),
            animation: PressureAnimation::default(),
            controls: ThresholdControls::new(window, context),
            typing_in: None,
            key_edit: None,
            picker,
            picker_open: false,
            edit_mode: false,
            multi_selected: BTreeSet::new(),
            dragging: false,
            bulk_actuation: DEFAULT_ACTUATION_POINT,
            bulk_release: DEFAULT_RELEASE_POINT,
            _pressure_watch: watch,
        };
        // The headless harness cannot click, so it can start in Edit Mode.
        if std::env::var("TARTARUST_CAL_EDIT").as_deref() == Ok("1") {
            calibration.toggle_edit_mode(window, context);
        }
        calibration
    }

    /// With the key's position in the pressure report.
    fn settings_of<'app>(
        &self,
        key_id: KeyId,
        app_context: &'app App,
    ) -> Option<(u8, &'app AnalogKey)> {
        let key_name = key_id.evdev_name()?;
        self.store
            .read(app_context)
            .analog_keys()
            .find(|(_, settings)| settings.key_name == key_name)
    }

    fn multi_selected_settings<'app>(
        &self,
        app_context: &'app App,
    ) -> impl Iterator<Item = (u8, &'app AnalogKey)> {
        self.multi_selected
            .iter()
            .filter_map(|&key_id| self.settings_of(key_id, app_context))
    }

    fn animate_pressures(&mut self, window: &mut Window, context: &mut Context<Self>) {
        if self.store.read(context).link != Link::Live {
            self.pressures.clear();
        }
        if self.animation.advance(&self.pressures) {
            let view = context.entity().downgrade();
            window.on_next_frame(move |_, app_context| {
                let _ = view.update(app_context, |_, context| context.notify());
            });
        }
    }

    fn close_key_editor(&mut self, context: &mut Context<Self>) {
        self.key_edit = None;
        self.picker_open = false;
        self.store.update(context, |state, context| {
            if state.selected_key.take().is_some() {
                context.notify();
            }
        });
        context.notify();
    }

    fn open_edit_mode(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let (actuation, release) = self.multi_selected_settings(context).next().map_or(
            (DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT),
            |(_, settings)| (settings.actuation_point, settings.release_point),
        );
        self.bulk_actuation = actuation;
        self.bulk_release = release;
        self.show_thresholds(window, context);

        self.edit_mode = true;
        self.close_key_editor(context);
        redraw_next_frame(context);
    }

    fn toggle_edit_mode(&mut self, window: &mut Window, context: &mut Context<Self>) {
        if self.edit_mode {
            self.edit_mode = false;
            self.multi_selected.clear();
        } else {
            self.multi_selected = KeyId::analog_keys().collect();
            self.open_edit_mode(window, context);
        }
        context.notify();
    }

    /// In Edit Mode a press toggles a key and a drag adds more. Outside of it a click
    /// opens one key's editor, while Shift-click or a drag over several keys starts Edit
    /// Mode with them.
    fn on_cap_pointer(
        &mut self,
        pointer: CapPointer,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        match pointer.phase {
            CapPhase::Pressed => {
                self.dragging = true;
                if self.edit_mode {
                    if !self.multi_selected.remove(&pointer.key_id) {
                        self.multi_selected.insert(pointer.key_id);
                    }
                } else if pointer.shift {
                    self.multi_selected.insert(pointer.key_id);
                    self.open_edit_mode(window, context);
                } else {
                    self.multi_selected = BTreeSet::from([pointer.key_id]);
                }
                context.notify();
            }
            CapPhase::Dragged => {
                if self.dragging && self.multi_selected.insert(pointer.key_id) {
                    context.notify();
                }
            }
            CapPhase::Released => {
                if std::mem::take(&mut self.dragging) && !self.edit_mode {
                    self.finish_selection(window, context);
                }
                context.notify();
            }
        }
    }

    fn finish_selection(&mut self, window: &mut Window, context: &mut Context<Self>) {
        if self.multi_selected.len() > 1 {
            self.open_edit_mode(window, context);
            return;
        }

        let Some(clicked) = self.multi_selected.pop_first() else {
            return;
        };
        self.key_edit = None;
        self.picker_open = false;
        self.store.update(context, |state, context| {
            state.selected_key = (state.selected_key != Some(clicked)).then_some(clicked);
            context.notify();
        });
    }

    fn click_beside_keypad(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        self.close_key_editor(context);
        self.dragging = false;
        if !self.edit_mode {
            self.multi_selected.clear();
        }
    }

    fn threshold_value(&self, threshold: Threshold) -> Option<u8> {
        let edit = self.key_edit.as_ref();
        match threshold {
            Threshold::Actuation => edit.map(|edit| edit.actuation),
            Threshold::Release => edit.map(|edit| edit.release),
            Threshold::SecondActuation => edit.map(|edit| edit.second_point),
            Threshold::BulkActuation => Some(self.bulk_actuation),
            Threshold::BulkRelease => Some(self.bulk_release),
        }
    }

    fn set_threshold(
        &mut self,
        threshold: Threshold,
        pressure: u8,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        match (threshold, self.key_edit.as_mut()) {
            (Threshold::BulkActuation, _) => {
                self.bulk_actuation = pressure;
                self.bulk_release = self.bulk_release.min(pressure.saturating_sub(1));
                self.send_bulk_thresholds(context);
            }
            (Threshold::BulkRelease, _) => {
                self.bulk_release = pressure.min(self.bulk_actuation.saturating_sub(1));
                self.send_bulk_thresholds(context);
            }
            (Threshold::Actuation, Some(edit)) => {
                edit.set_actuation(pressure);
                self.send_key_edit(context);
            }
            (Threshold::Release, Some(edit)) => {
                edit.set_release(pressure);
                self.send_key_edit(context);
            }
            (Threshold::SecondActuation, Some(edit)) => {
                edit.set_second_point(pressure);
                self.send_key_edit(context);
            }
            (_, None) => return,
        }
        self.show_thresholds(window, context);
        context.notify();
    }

    /// Applies a depth as soon as it is valid, like dragging the slider would. Unfinished
    /// text is left alone.
    fn apply_while_typing(
        &mut self,
        threshold: Threshold,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        let control = self.controls.get(threshold);
        let entered = travel::parse_exact(&control.field.read(context).value(), &control.range);
        let Some(pressure) = entered else {
            return;
        };
        // Also runs when the field is filled by the program. Sending an unchanged value
        // would then turn selecting a key into an edit.
        if self.threshold_value(threshold) == Some(pressure) {
            return;
        }

        self.typing_in = Some(threshold);
        self.set_threshold(threshold, pressure, window, context);
        self.typing_in = None;
    }

    fn commit_field(
        &mut self,
        threshold: Threshold,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        let control = self.controls.get(threshold);
        let entered = travel::parse_clamped(&control.field.read(context).value(), &control.range);
        match entered {
            Some(pressure) => self.set_threshold(threshold, pressure, window, context),
            None => self.show_thresholds(window, context),
        }
    }

    fn show_thresholds(&mut self, window: &mut Window, app_context: &mut App) {
        let actuation_range = self
            .key_edit
            .as_ref()
            .filter(|edit| edit.second_step)
            .map(|_| 1..=DEEPEST_FIRST_STEP);
        for threshold in Threshold::ALL {
            let Some(pressure) = self.threshold_value(threshold) else {
                continue;
            };
            let range = actuation_range
                .clone()
                .filter(|_| threshold == Threshold::Actuation);
            let keep_field = self.typing_in == Some(threshold);
            self.controls
                .show(threshold, pressure, range, keep_field, window, app_context);
        }
    }

    fn send_key_edit(&self, app_context: &mut App) {
        if let Some(edit) = &self.key_edit {
            let keys = vec![edit.actuation()];
            store::edit(&self.store, Edit::SetActuation { keys }, app_context);
        }
    }

    /// Every key keeps its own second step.
    fn send_bulk_thresholds(&self, app_context: &mut App) {
        let keys = self
            .multi_selected_settings(app_context)
            .map(|(index, settings)| {
                let second_step = settings
                    .second_actuation_point
                    .zip(settings.second_action.clone());
                ordered_actuation(index, self.bulk_actuation, self.bulk_release, second_step)
            })
            .collect();
        store::edit(&self.store, Edit::SetActuation { keys }, app_context);
    }

    fn set_second_step(&mut self, enabled: bool, window: &mut Window, context: &mut Context<Self>) {
        if let Some(edit) = self.key_edit.as_mut() {
            edit.set_second_step(enabled);
            self.send_key_edit(context);
            self.show_thresholds(window, context);
            context.notify();
        }
    }

    fn set_second_key(&mut self, evdev_name: &str, app_context: &mut App) {
        if let Some(edit) = self.key_edit.as_mut() {
            edit.second_key = evdev_name.to_string();
            self.send_key_edit(app_context);
        }
    }

    fn toggle_picker(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.picker_open = !self.picker_open;
        if self.picker_open {
            self.picker
                .update(context, |picker, context| picker.reset(window, context));
        }
        context.notify();
    }

    fn reset_key(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.picker_open = false;
        if let Some(edit) = self.key_edit.as_mut() {
            edit.reset();
            self.send_key_edit(context);
            self.show_thresholds(window, context);
            context.notify();
        }
    }

    fn reset_all_keys(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        let state = self.store.read(context);
        let keys = state
            .analog_keys()
            .filter(|(_, settings)| settings.is_custom())
            .map(|(index, _)| {
                ordered_actuation(index, DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, None)
            })
            .collect();
        self.close_key_editor(context);
        store::edit(&self.store, Edit::SetActuation { keys }, context);
    }

    /// Returns the key whose editor is open.
    fn follow_selection(
        &mut self,
        window: &mut Window,
        context: &mut Context<Self>,
    ) -> Option<KeyId> {
        let selected = self
            .store
            .read(context)
            .selected_key
            .filter(|_| !self.edit_mode);
        let Some((key_id, index, settings)) = selected.and_then(|key_id| {
            let (index, settings) = self.settings_of(key_id, context)?;
            Some((key_id, index, settings.clone()))
        }) else {
            self.key_edit = None;
            self.picker_open = false;
            return None;
        };

        let is_current = self
            .key_edit
            .as_ref()
            .is_some_and(|edit| edit.index == index && !edit.differs_from(&settings));
        if !is_current {
            self.key_edit = Some(KeyEdit::new(index, &settings));
            self.picker_open = false;
            self.show_thresholds(window, context);
            redraw_next_frame(context);
        }
        Some(key_id)
    }

    fn toolbar(&self, context: &Context<Self>) -> Div {
        let state = self.store.read(context);
        let any_customized = state
            .analog_keys()
            .any(|(_, settings)| settings.is_custom());
        let toggle_label = if self.edit_mode {
            "Exit Edit Mode"
        } else {
            "Edit Mode"
        };
        row()
            .flex_none()
            .justify_end()
            .gap(scaled(10.))
            .pb(scaled(12.))
            .when(any_customized, |toolbar| {
                toolbar.child(
                    Button::ghost("calibration-reset-all", "Reset all to defaults")
                        .on_click(context.callback(Self::reset_all_keys)),
                )
            })
            .child(
                Button::toggle("calibration-edit-mode", toggle_label, self.edit_mode)
                    .on_click(context.callback(Self::toggle_edit_mode)),
            )
    }

    fn notice(&self, app_context: &App) -> Option<Notice> {
        let state = self.store.read(app_context);
        if state.keypad.has_pressure {
            return None;
        }
        let (headline, detail) = match (state.config.input_mode, state.keypad.presence) {
            (InputMode::Digital, _) => (
                "Analog mode is off",
                " — set input_mode = \"analog\" in the daemon config to calibrate per-key pressure.",
            ),
            (InputMode::Analog, KeypadPresence::Attached) => (
                "The keypad sends no pressure",
                " — it does not stay in analog mode. Unplug it and plug it in again.",
            ),
            (InputMode::Analog, _) => (
                "No keypad",
                " — the live pressure shows once the daemon can use one.",
            ),
        };
        Some(Notice {
            glyph: "⚠",
            headline,
            detail: detail.into(),
        })
    }

    fn pointer_handler(&self, context: &Context<Self>) -> PointerHandler {
        let on_pointer = context.listener(|calibration, pointer: &CapPointer, window, context| {
            calibration.on_cap_pointer(*pointer, window, context);
        });
        Rc::new(move |pointer, window, app_context| on_pointer(&pointer, window, app_context))
    }

    fn keypad(&self, key_editor: Option<AnyElement>, context: &Context<Self>) -> Keypad {
        let state = self.store.read(context);
        let pressures = self.animation.for_keypad(state.analog_keys());
        let customized = state
            .analog_keys()
            .filter(|(_, settings)| settings.is_custom())
            .filter_map(|(_, settings)| KeyId::from_analog_name(&settings.key_name))
            .collect();
        Keypad::new(KeypadMode::Pressure(pressures), Layer::Base)
            .multi_selected(self.multi_selected.clone())
            .customized(customized)
            .selected(state.selected_key)
            .on_cap_pointer(self.pointer_handler(context))
            .popover(key_editor)
    }
}

impl Render for Calibration {
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        self.animate_pressures(window, context);
        let edited_key = self.follow_selection(window, context);
        let key_editor = edited_key.and_then(|key_id| {
            let editor = self.key_editor(key_id, context)?;
            Some(floating(PopupLayer::Editor, editor).into_any_element())
        });

        screen_frame(
            "Click a key to tune its analog actuation — drag or use Edit Mode to tune many at once.",
        )
        .when(self.edit_mode, |screen| {
            screen.pr(scaled(panels::SPACE_FOR_DRAWER))
        })
        .children(self.notice(context))
        .child(self.toolbar(context))
        // Before the stage, so the keypad stays bright and clickable on top of it.
        .when(key_editor.is_some(), |screen| {
            screen.child(
                dismiss_layer(
                    "calibration-scrim",
                    context.callback(|calibration: &mut Self, _, context| {
                        calibration.close_key_editor(context);
                    }),
                )
                .bg(palette::scrim()),
            )
        })
        .child(
            bench_stage()
                .id("calibration-stage")
                .flex()
                .flex_col()
                .items_center()
                .on_click(context.callback(Self::click_beside_keypad))
                .child(self.keypad(key_editor, context)),
        )
        .when(self.edit_mode, |screen| {
            screen.child(floating(PopupLayer::Drawer, self.edit_drawer(context)))
        })
    }
}
