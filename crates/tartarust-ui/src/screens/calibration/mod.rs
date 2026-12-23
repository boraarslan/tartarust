mod key_edit;
mod panels;
mod pressure;
mod threshold;
mod travel;

use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, Task, Window};
use tartarust_ipc::{
    AnalogKeyConfig, AnalogState, DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, Request,
};

use self::key_edit::{DEEPEST_FIRST_STEP, KeyEdit, actuation_request};
use self::pressure::PressureAnimation;
use self::threshold::{Threshold, ThresholdControls};
use crate::elements::{
    Button, Notice, PopupLayer, ViewCallback, bench_stage, dismiss_layer, floating,
    redraw_next_frame, row, screen_frame,
};
use crate::ipc;
use crate::key_picker::{KeyPicker, KeyPickerEvent};
use crate::keypad::{CapPhase, CapPointer, Keypad, KeypadMode, PointerHandler};
use crate::model::{AppState, KeyId, Layer};
use crate::store;
use crate::theme::{palette, scaled};

const POLL_INTERVAL: Duration = Duration::from_millis(50);

#[derive(PartialEq)]
enum AnalogLink {
    /// Not asked yet, which is no reason to report the daemon as offline.
    Pending,
    Offline,
    Live(AnalogState),
}

pub struct Calibration {
    store: Entity<AppState>,
    /// Kept out of the store, or every pressure change would redraw the whole window.
    analog: AnalogLink,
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

    /// Dropping the task stops the poll.
    _poll: Task<()>,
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

        let mut calibration = Self {
            store,
            analog: AnalogLink::Pending,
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
            _poll: poll_analog_state(context),
        };
        // The headless harness cannot click, so it can start in Edit Mode.
        if std::env::var("TARTARUST_CAL_EDIT").as_deref() == Ok("1") {
            calibration.toggle_edit_mode(window, context);
        }
        calibration
    }

    fn analog_state(&self) -> Option<&AnalogState> {
        match &self.analog {
            AnalogLink::Live(state) => Some(state),
            AnalogLink::Pending | AnalogLink::Offline => None,
        }
    }

    fn configs(&self) -> &[AnalogKeyConfig] {
        self.analog_state()
            .map_or(&[], |state| state.keys.as_slice())
    }

    fn config_of(&self, key_id: KeyId) -> Option<&AnalogKeyConfig> {
        let key_name = key_id.evdev_name()?;
        self.configs()
            .iter()
            .find(|config| config.key_name == key_name)
    }

    fn multi_selected_configs(&self) -> impl Iterator<Item = &AnalogKeyConfig> {
        self.multi_selected
            .iter()
            .filter_map(|&key_id| self.config_of(key_id))
    }

    fn customized_keys(&self) -> BTreeSet<KeyId> {
        self.configs()
            .iter()
            .filter(|config| config.is_custom())
            .filter_map(|config| KeyId::from_analog_name(&config.key_name))
            .collect()
    }

    fn animate_pressures(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let analog = match &self.analog {
            AnalogLink::Live(state) => Some(state),
            AnalogLink::Pending | AnalogLink::Offline => None,
        };
        if self.animation.advance(analog) {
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
        let (actuation, release) = self
            .multi_selected_configs()
            .next()
            .map_or((DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT), |config| {
                (config.actuation_point, config.release_point)
            });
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

    fn send_key_edit(&mut self, app_context: &mut App) {
        if let Some(edit) = self.key_edit.as_mut() {
            store::submit(&self.store, edit.send(), app_context);
        }
    }

    /// Every key keeps its own second step.
    fn send_bulk_thresholds(&self, app_context: &mut App) {
        for config in self.multi_selected_configs() {
            let second_step = config
                .second_actuation_point
                .map(|point| (point, config.second_action.clone()));
            let request = actuation_request(
                config.index,
                self.bulk_actuation,
                self.bulk_release,
                second_step,
            );
            store::submit(&self.store, request, app_context);
        }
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
        let requests: Vec<Request> = self
            .configs()
            .iter()
            .filter(|config| config.is_custom())
            .map(|config| {
                actuation_request(
                    config.index,
                    DEFAULT_ACTUATION_POINT,
                    DEFAULT_RELEASE_POINT,
                    None,
                )
            })
            .collect();
        self.close_key_editor(context);
        for request in requests {
            store::submit(&self.store, request, context);
        }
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
        let Some((key_id, config)) =
            selected.and_then(|key_id| Some((key_id, self.config_of(key_id)?.clone())))
        else {
            self.key_edit = None;
            self.picker_open = false;
            return None;
        };

        let same_key = self
            .key_edit
            .as_ref()
            .filter(|edit| edit.index == config.index);
        match same_key {
            Some(edit) if !edit.differs_from(&config) => {}
            // Too early to tell whether the poll is behind or someone else changed the
            // key. An idle keypad causes no more redraws, so look again next frame.
            Some(edit) if edit.sent_recently() => redraw_next_frame(context),
            _ => {
                self.key_edit = Some(KeyEdit::new(&config));
                self.picker_open = false;
                self.show_thresholds(window, context);
                redraw_next_frame(context);
            }
        }
        Some(key_id)
    }

    fn toolbar(&self, context: &Context<Self>) -> Div {
        let any_customized = self.configs().iter().any(AnalogKeyConfig::is_custom);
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

    fn notice(&self) -> Option<Notice> {
        match &self.analog {
            AnalogLink::Pending => None,
            AnalogLink::Offline => Some(Notice {
                glyph: "○",
                headline: "Daemon offline",
                detail: " — start it from the menu at the bottom left to read live key pressure and edit actuation.",
            }),
            AnalogLink::Live(state) if !state.analog_active => Some(Notice {
                glyph: "⚠",
                headline: "Analog mode is off",
                detail: " — set input_mode = \"analog\" in the daemon config to calibrate per-key \
                         pressure.",
            }),
            AnalogLink::Live(_) => None,
        }
    }

    fn pointer_handler(&self, context: &Context<Self>) -> PointerHandler {
        let on_pointer = context.listener(|calibration, pointer: &CapPointer, window, context| {
            calibration.on_cap_pointer(*pointer, window, context);
        });
        Rc::new(move |pointer, window, app_context| on_pointer(&pointer, window, app_context))
    }

    fn keypad(&self, key_editor: Option<AnyElement>, context: &Context<Self>) -> Keypad {
        let pressures = self.animation.for_keypad(self.analog_state());
        Keypad::new(KeypadMode::Pressure(pressures), Layer::Base)
            .multi_selected(self.multi_selected.clone())
            .customized(self.customized_keys())
            .selected(self.store.read(context).selected_key)
            .on_cap_pointer(self.pointer_handler(context))
            .popover(key_editor)
    }
}

/// Asks first and then waits, so the first answer arrives without a delay.
fn poll_analog_state(context: &Context<Calibration>) -> Task<()> {
    context.spawn(async move |calibration, context| {
        loop {
            let answer = context
                .background_executor()
                .spawn(async { ipc::get_analog_state() })
                .await
                .map_or(AnalogLink::Offline, AnalogLink::Live);
            let updated = calibration.update(context, |calibration, context| {
                if calibration.analog != answer {
                    calibration.analog = answer;
                    context.notify();
                }
            });
            if updated.is_err() {
                return;
            }
            context.background_executor().timer(POLL_INTERVAL).await;
        }
    })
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
        .children(self.notice())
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
