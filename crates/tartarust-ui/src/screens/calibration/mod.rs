mod key_edit;
mod panel;
mod pressure;
mod threshold;
mod travel;

use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Div, Entity, Task, WeakEntity, Window};
use kurbo::Vec2;
use tartarust_ipc::config::InputMode;
use tartarust_ipc::{ControlId, Edit, GridKey, KeyActuation, KeypadPresence, RemappedDevice};

use self::key_edit::{DEEPEST_FIRST_STEP, KeyEdit};
use self::pressure::PressureAnimation;
use self::threshold::{Threshold, ThresholdControls};
use super::PageView;
use crate::drawing::{
    DevicePicture, Drawing, INK, Level, Overlay, PartId, PartPointer, PointerHandler, PointerPhase,
};
use crate::elements::{
    Notice, PopupLayer, ViewCallback, bench, dismiss_layer, floating, page, redraw_next_frame,
    stage,
};
use crate::key_picker::{KeyPicked, KeyPicker};
use crate::model::{AppState, Legend, LegendTone, Link, control_name};
use crate::store;
use crate::theme::palette;

pub struct Calibration {
    store: Entity<AppState>,
    /// Kept out of the store, or every pressure change would redraw the whole window.
    pressures: Vec<u8>,
    animation: PressureAnimation,
    controls: ThresholdControls,
    /// The field that is being typed in. Rewriting its text would move the caret.
    typing: Option<Typing>,
    /// The panel shows the first one and changes all of them.
    selected: Vec<GridKey>,
    picker: Entity<KeyPicker>,
    is_picker_open: bool,
    /// Dropping the task tells the daemon to stop.
    _pressure_watch: Task<()>,
}

fn grid_key(part: PartId) -> Option<GridKey> {
    match part {
        PartId::Control(ControlId::Grid(key)) => Some(key),
        PartId::Control(_) | PartId::Wheel | PartId::AxisMode => None,
    }
}

/// A depth that is typed applies at once.
struct Typing {
    threshold: Threshold,
    /// For Escape.
    before: BTreeMap<GridKey, KeyActuation>,
}

impl Calibration {
    pub fn new(store: Entity<AppState>, window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe_in(&store, window, |calibration, _, window, context| {
                calibration.show_thresholds(window, context);
                context.notify();
            })
            .detach();

        let picker = context.new(|context| KeyPicker::new(window, context));
        context
            .subscribe(&picker, |calibration, _, KeyPicked(key), context| {
                calibration.is_picker_open = false;
                calibration.change(|edit| edit.second_key = *key, context);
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

        // What is selected on the other pages, so that a key can be followed through them.
        let view = store.read(context).view(RemappedDevice::Tartarus);
        let selected = view.selected.and_then(grid_key).into_iter().collect();
        let mut calibration = Self {
            store,
            pressures: Vec::new(),
            animation: PressureAnimation::default(),
            controls: ThresholdControls::new(window, context),
            typing: None,
            selected,
            picker,
            is_picker_open: false,
            _pressure_watch: watch,
        };
        calibration.show_thresholds(window, context);
        redraw_next_frame(context);
        calibration
    }

    fn edit_of(&self, key: GridKey, app_context: &App) -> KeyEdit {
        let profile = self.store.read(app_context).profile();
        KeyEdit::new(profile.actuation_of(key))
    }

    /// What the panel shows. `None` without a selected key.
    fn shown_edit(&self, app_context: &App) -> Option<KeyEdit> {
        let first = self.selected.first()?;
        Some(self.edit_of(*first, app_context))
    }

    /// Changes each selected key, which keeps its other values.
    fn change(&mut self, change: impl Fn(&mut KeyEdit), context: &mut Context<Self>) {
        let keys = self.selected.iter().map(|key| {
            let mut edit = self.edit_of(*key, context);
            change(&mut edit);
            (*key, edit.settings())
        });
        let keys = keys.collect();
        self.send(keys, context);
        context.notify();
    }

    fn send(&self, keys: BTreeMap<GridKey, KeyActuation>, app_context: &mut App) {
        if keys.is_empty() {
            return;
        }
        let view = self.store.read(app_context).view(RemappedDevice::Tartarus);
        let profile = view.opened_profile.clone();
        let edit = Edit::SetActuation { profile, keys };
        store::edit(&self.store, edit, app_context);
    }

    fn animate_pressures(&mut self, window: &mut Window, context: &mut Context<Self>) {
        if self.store.read(context).link != Link::Live {
            self.pressures.clear();
        }
        if self.animation.advance(&self.pressures, Instant::now()) {
            let view = context.entity().downgrade();
            window.on_next_frame(move |_, app_context| {
                let _ = view.update(app_context, |_, context| context.notify());
            });
        }
    }

    fn select(&mut self, selected: Vec<GridKey>, window: &mut Window, context: &mut Context<Self>) {
        self.selected = selected;
        self.is_picker_open = false;
        self.show_thresholds(window, context);
        redraw_next_frame(context);
        context.notify();
    }

    fn select_all(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.select(GridKey::all().collect(), window, context);
    }

    fn clear_selection(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.select(Vec::new(), window, context);
    }

    /// A press selects one key, a drag or Shift more of them.
    fn on_pointer(
        &mut self,
        pointer: PartPointer,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        let Some(key) = grid_key(pointer.part) else {
            return;
        };
        let is_selected = self.selected.contains(&key);
        let selected = match (pointer.phase, pointer.adds) {
            (PointerPhase::Released, _) => return,
            (PointerPhase::Dragged, _) if is_selected => return,
            (PointerPhase::Pressed, false) if self.selected == [key] => Vec::new(),
            (PointerPhase::Pressed, false) => vec![key],
            (PointerPhase::Pressed, true) if is_selected => {
                let others = self.selected.iter().copied();
                others.filter(|other| *other != key).collect()
            }
            (PointerPhase::Pressed | PointerPhase::Dragged, _) => {
                self.selected.iter().copied().chain([key]).collect()
            }
        };
        self.select(selected, window, context);
    }

    fn set_threshold(&mut self, threshold: Threshold, pressure: u8, context: &mut Context<Self>) {
        let change = |edit: &mut KeyEdit| match threshold {
            Threshold::Actuation => edit.set_actuation(pressure),
            Threshold::Release => edit.set_release(pressure),
            Threshold::SecondActuation => edit.set_second_point(pressure),
        };
        self.change(change, context);
    }

    /// Applies a depth as soon as it is valid, like dragging the slider would. Unfinished
    /// text is left alone.
    fn apply_while_typing(&mut self, threshold: Threshold, context: &mut Context<Self>) {
        let control = self.controls.get(threshold);
        let entered = travel::parse_exact(&control.field.read(context).value(), &control.range);
        let shown = self.shown_edit(context);
        // Also runs when the field is filled by the program. Sending an unchanged value
        // would then turn selecting a key into an edit.
        if let (Some(pressure), Some(edit)) = (entered, shown)
            && edit.threshold(threshold) != pressure
        {
            if self.typing.as_ref().map(|typing| typing.threshold) != Some(threshold) {
                let keys = self.selected.iter();
                let before = keys.map(|key| (*key, self.edit_of(*key, context).settings()));
                self.typing = Some(Typing {
                    threshold,
                    before: before.collect(),
                });
            }
            self.set_threshold(threshold, pressure, context);
        }
    }

    fn commit_field(
        &mut self,
        threshold: Threshold,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.typing = None;
        let control = self.controls.get(threshold);
        let entered = travel::parse_clamped(&control.field.read(context).value(), &control.range);
        let shown = self.shown_edit(context);
        match (entered, shown) {
            (Some(pressure), Some(edit)) if edit.threshold(threshold) != pressure => {
                self.set_threshold(threshold, pressure, context);
            }
            _ => self.show_thresholds(window, context),
        }
    }

    fn show_thresholds(&mut self, window: &mut Window, app_context: &mut App) {
        let Some(edit) = self.shown_edit(app_context) else {
            return;
        };
        for threshold in Threshold::ALL {
            let range = (threshold == Threshold::Actuation && edit.second_step)
                .then_some(1..=DEEPEST_FIRST_STEP);
            let typed = self.typing.as_ref().map(|typing| typing.threshold);
            let keep_field = typed == Some(threshold);
            let pressure = edit.threshold(threshold);
            self.controls
                .show(threshold, pressure, range, keep_field, window, app_context);
        }
    }

    fn set_second_step(&mut self, enabled: bool, context: &mut Context<Self>) {
        self.is_picker_open = false;
        self.change(|edit| edit.set_second_step(enabled), context);
    }

    fn toggle_picker(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.is_picker_open = !self.is_picker_open;
        if self.is_picker_open {
            self.picker.update(context, |picker, context| {
                picker.open(None, window, context)
            });
        }
        context.notify();
    }

    fn reset_selected(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        let keys = self.selected.iter();
        let keys = keys.map(|key| (*key, KeyActuation::default())).collect();
        self.send(keys, context);
    }

    fn reset_all(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        let customized = &self.store.read(context).profile().actuation;
        let keys = customized.keys();
        let keys = keys.map(|key| (*key, KeyActuation::default())).collect();
        self.send(keys, context);
    }

    fn notice(&self, state: &AppState) -> Option<Notice> {
        if state.keypad.has_pressure {
            return None;
        }
        let (headline, detail) = match (state.config.tartarus.input_mode, state.keypad.presence) {
            (InputMode::Digital, _) if !state.unsaved.is_empty() => (
                "Analog mode is off",
                " — press Save first. Then set input_mode = \"analog\" in the config file and restart the daemon.",
            ),
            (InputMode::Digital, _) => (
                "Analog mode is off",
                " — set input_mode = \"analog\" in the config file and restart the daemon.",
            ),
            (InputMode::Analog, KeypadPresence::Attached) => (
                "The keypad sends no pressure",
                " — unplug it and plug it in again.",
            ),
            (InputMode::Analog, _) => ("No keypad", ""),
        };
        Some(Notice {
            glyph: "⚠",
            headline,
            detail: detail.into(),
            action: None,
        })
    }

    fn pointer_handler(&self, context: &Context<Self>) -> PointerHandler {
        let on_pointer = context.listener(|calibration, pointer: &PartPointer, window, context| {
            calibration.on_pointer(*pointer, window, context);
        });
        Rc::new(move |pointer, window, app_context| on_pointer(&pointer, window, app_context))
    }

    fn board(&self, state: &AppState, context: &Context<Self>) -> Div {
        let drawing = Drawing::TartarusTop;
        let profile = state.profile();
        let mut overlay = Overlay::default();
        let mut levels = Vec::new();
        for part in &drawing.sheet().parts {
            let Some(key) = grid_key(part.id) else {
                continue;
            };
            let settings = profile.actuation_of(key);
            let number = control_name(ControlId::Grid(key));
            let ink = gpui::rgb(INK);
            overlay.text(
                part,
                Vec2::new(0., -30.),
                part.number_size,
                600,
                ink,
                &number,
            );
            let legend = Legend {
                text: format!("{:.1}", travel::to_millimetres(settings.actuation_point)),
                tone: match profile.actuation.contains_key(&key) {
                    true => LegendTone::Hypershift,
                    false => LegendTone::Default,
                },
            };
            overlay.legend(part, Vec2::new(0., 9.), 29., 8, &legend);

            let pressure = self.animation.level(key);
            levels.push(Level {
                part: part.id,
                depth: f32::from(pressure) / 255.,
                is_actuated: pressure > 0 && pressure >= settings.actuation_point,
            });
        }

        let selected = self.selected.iter();
        let selected = selected.map(|key| PartId::Control(ControlId::Grid(*key)));
        let picture = DevicePicture::new("calibration-keypad", drawing)
            .overlay(overlay)
            .levels(levels)
            .selected(selected)
            .on_pointer(
                |part| grid_key(part).is_some(),
                self.pointer_handler(context),
            );
        stage().child(picture.upright(555.))
    }
}

impl PageView for Calibration {
    fn dismiss(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.is_picker_open = false;
        if let Some(typing) = self.typing.take() {
            self.send(typing.before, context);
        }
        self.show_thresholds(window, context);
        context.notify();
    }
}

impl Render for Calibration {
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        self.animate_pressures(window, context);

        let state = self.store.read(context);
        let notice: Option<AnyElement> = self.notice(state).map(IntoElement::into_any_element);
        let board = self.board(state, context);
        page(
            bench("calibration-bench", palette::line_soft(), notice, board),
            self.panel(context),
        )
        .when(self.is_picker_open, |page| {
            page.child(floating(
                PopupLayer::Dismiss,
                dismiss_layer(
                    "calibration-dismiss",
                    context.callback(|calibration: &mut Self, _, context| {
                        calibration.is_picker_open = false;
                        context.notify();
                    }),
                ),
            ))
        })
    }
}
