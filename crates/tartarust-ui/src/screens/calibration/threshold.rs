use std::ops::RangeInclusive;

use gpui::prelude::*;
use gpui::{App, Context, Entity, Window};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::slider::{SliderEvent, SliderState};
use tartarust_ipc::{DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT};

use super::Calibration;
use super::key_edit::DEFAULT_SECOND_POINT;
use super::travel;
use crate::elements::SliderRow;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Threshold {
    Actuation,
    Release,
    SecondActuation,
    BulkActuation,
    BulkRelease,
}

impl Threshold {
    pub const ALL: [Threshold; 5] = [
        Threshold::Actuation,
        Threshold::Release,
        Threshold::SecondActuation,
        Threshold::BulkActuation,
        Threshold::BulkRelease,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Threshold::Actuation | Threshold::BulkActuation => "Actuation point",
            Threshold::Release | Threshold::BulkRelease => "Release point",
            Threshold::SecondActuation => "Second actuation point",
        }
    }

    fn default_value(self) -> u8 {
        match self {
            Threshold::Actuation | Threshold::BulkActuation => DEFAULT_ACTUATION_POINT,
            Threshold::Release | Threshold::BulkRelease => DEFAULT_RELEASE_POINT,
            Threshold::SecondActuation => DEFAULT_SECOND_POINT,
        }
    }

    fn default_range(self) -> RangeInclusive<u8> {
        match self {
            Threshold::Actuation | Threshold::SecondActuation | Threshold::BulkActuation => 1..=255,
            Threshold::Release | Threshold::BulkRelease => 0..=254,
        }
    }
}

pub struct ThresholdControl {
    slider: Entity<SliderState>,
    pub field: Entity<InputState>,
    pub range: RangeInclusive<u8>,
}

impl ThresholdControl {
    fn new(threshold: Threshold, window: &mut Window, context: &mut Context<Calibration>) -> Self {
        let value = threshold.default_value();
        let range = threshold.default_range();
        let slider = context.new(|_| with_range(SliderState::new(), &range, value));
        let field = context.new(|context| {
            InputState::new(window, context).default_value(travel::depth_text(value))
        });

        context
            .subscribe_in(
                &slider,
                window,
                move |calibration, _, event, window, context| {
                    if let SliderEvent::Change(value) = event {
                        let pressure = value.start().round() as u8;
                        calibration.set_threshold(threshold, pressure, window, context);
                    }
                },
            )
            .detach();
        context
            .subscribe_in(
                &field,
                window,
                move |calibration, _, event: &InputEvent, window, context| match event {
                    InputEvent::Change => {
                        calibration.apply_while_typing(threshold, window, context);
                    }
                    InputEvent::PressEnter { .. } | InputEvent::Blur => {
                        calibration.commit_field(threshold, window, context);
                    }
                    _ => {}
                },
            )
            .detach();

        Self {
            slider,
            field,
            range,
        }
    }

    fn show_on_slider(&mut self, pressure: u8, range: RangeInclusive<u8>, app_context: &mut App) {
        let shown = self.slider.read(app_context).value().start().round() as u8;
        if shown == pressure && self.range == range {
            return;
        }

        // The limits can only be set while building a state. Building on the old state
        // keeps the track width it measured, without which the thumb would jump to the
        // left. It also sends no change event.
        self.slider.update(app_context, |slider, context| {
            let previous = std::mem::replace(slider, SliderState::new());
            *slider = with_range(previous, &range, pressure);
            context.notify();
        });
        self.range = range;
    }

    /// Leaves equal text alone, because setting it moves the caret to the end.
    fn show_in_field(&self, pressure: u8, window: &mut Window, app_context: &mut App) {
        let text = travel::depth_text(pressure);
        self.field.update(app_context, |field, context| {
            if field.value() != *text {
                field.set_value(text, window, context);
            }
        });
    }

    pub fn row(&self, threshold: Threshold) -> SliderRow {
        SliderRow::with_field(
            &self.slider,
            &self.field,
            "mm",
            travel::range_text(&self.range),
        )
        .label(threshold.label())
    }
}

fn with_range(slider: SliderState, range: &RangeInclusive<u8>, value: u8) -> SliderState {
    slider
        .min(f32::from(*range.start()))
        .max(f32::from(*range.end()))
        .step(1.)
        .default_value(f32::from(value))
}

pub struct ThresholdControls([ThresholdControl; Threshold::ALL.len()]);

impl ThresholdControls {
    pub fn new(window: &mut Window, context: &mut Context<Calibration>) -> Self {
        Self(Threshold::ALL.map(|threshold| ThresholdControl::new(threshold, window, context)))
    }

    pub fn get(&self, threshold: Threshold) -> &ThresholdControl {
        &self.0[threshold as usize]
    }

    /// `keep_field` leaves the text alone, for the field the user is typing in.
    pub fn show(
        &mut self,
        threshold: Threshold,
        pressure: u8,
        range: Option<RangeInclusive<u8>>,
        keep_field: bool,
        window: &mut Window,
        app_context: &mut App,
    ) {
        let control = &mut self.0[threshold as usize];
        let range = range.unwrap_or_else(|| threshold.default_range());
        control.show_on_slider(pressure, range, app_context);
        if !keep_field {
            control.show_in_field(pressure, window, app_context);
        }
    }
}
