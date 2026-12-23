use std::collections::BTreeMap;

use gpui::prelude::*;
use gpui::{Context, Div, Entity, Window, div, rgb};
use gpui_component::input::{Input, InputState};
use gpui_component::slider::{SliderEvent, SliderState};

use crate::elements::{
    Button, InstrumentStyle, SegmentedControl, SliderAccent, SliderRow, card, column, note, row,
    screen_frame, status_led, switch_row,
};
use crate::keypad::{Keypad, KeypadMode};
use crate::model::{KeyId, Layer};
use crate::theme::{palette, scaled};

const SWATCHES: [u32; 8] = [
    0xD96A2B, 0x7FBF3F, 0xD9A44A, 0xD0574C, 0x3F8FBF, 0x8F3FBF, 0xECE8DF, 0x131110,
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Speed {
    Slow,
    Medium,
    Fast,
}

pub struct Gallery {
    slider: Entity<SliderState>,
    drift_slider: Entity<SliderState>,
    slider_value: f32,
    text_field: Entity<InputState>,
    switch_on: bool,
    speed: Speed,
}

impl Gallery {
    pub fn new(window: &mut Window, context: &mut Context<Self>) -> Self {
        let mut byte_slider = |value: f32| {
            context.new(|_| {
                SliderState::new()
                    .min(0.)
                    .max(255.)
                    .step(1.)
                    .default_value(value)
            })
        };
        let slider = byte_slider(192.);
        let drift_slider = byte_slider(64.);
        context
            .subscribe(&slider, |gallery: &mut Self, _, event, context| {
                if let SliderEvent::Change(value) = event {
                    gallery.slider_value = value.start();
                    context.notify();
                }
            })
            .detach();

        Self {
            slider,
            drift_slider,
            slider_value: 192.,
            text_field: context
                .new(|context| InputState::new(window, context).placeholder("Type here — Input")),
            switch_on: true,
            speed: Speed::Medium,
        }
    }

    fn controls(&self, context: &Context<Self>) -> Div {
        let value = format!(
            "{} ({}%)",
            self.slider_value as u32,
            (self.slider_value / 255. * 100.) as u32
        );
        card()
            .flex_1()
            .child(SliderRow::with_text(&self.slider, value).label("Actuation point"))
            .child(
                SliderRow::with_text(&self.drift_slider, "64 (25%)")
                    .label("Second actuation")
                    .accent(SliderAccent::Drift),
            )
            .child(switch_row(
                "gallery-switch",
                "Auto-switch profiles",
                self.switch_on,
                context.listener(|gallery, checked: &bool, _, context| {
                    gallery.switch_on = *checked;
                    context.notify();
                }),
            ))
            .child(SegmentedControl::new(
                "gallery-speed",
                [
                    (Speed::Slow, "SLOW"),
                    (Speed::Medium, "MED"),
                    (Speed::Fast, "FAST"),
                ],
                self.speed,
                context.listener(|gallery, speed: &Speed, _, context| {
                    gallery.speed = *speed;
                    context.notify();
                }),
            ))
    }

    fn samples(&self) -> Div {
        let swatch = |color: u32| {
            div()
                .size(scaled(22.))
                .control_corners()
                .bg(rgb(color))
                .outlined(palette::line())
        };
        let lamps = [
            Some(palette::live()),
            Some(palette::amber()),
            Some(palette::red()),
            None,
        ];

        card()
            .flex_1()
            .child(div().w_full().child(Input::new(&self.text_field)))
            .child(
                div()
                    .flex()
                    .gap(scaled(8.))
                    .child(Button::primary("gallery-save", "Save"))
                    .child(Button::ghost("gallery-cancel", "Cancel"))
                    .child(Button::danger("gallery-delete", "Delete")),
            )
            .child(div().flex().gap(scaled(6.)).children(SWATCHES.map(swatch)))
            .child(
                row()
                    .gap(scaled(10.))
                    .children(lamps.map(status_led))
                    .child(note("annunciators").text_color(palette::dim())),
            )
    }
}

impl Render for Gallery {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let keypad = Keypad::new(KeypadMode::Binds(BTreeMap::new()), Layer::Base)
            .selected(Some(KeyId::Grid(7)))
            .customized([KeyId::Grid(7)].into());

        screen_frame("Every shared element, for checking the theme.").child(
            column()
                .gap(scaled(14.))
                .child(
                    div()
                        .flex()
                        .gap(scaled(14.))
                        .child(self.controls(context))
                        .child(self.samples()),
                )
                .child(card().items_center().child(keypad)),
        )
    }
}
