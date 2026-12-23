use gpui::prelude::*;
use gpui::{App, Context, Div, Entity, Rgba, SharedString, Window, div};
use gpui_component::Sizable;
use gpui_component::input::{Input, InputState};
use gpui_component::slider::{Slider, SliderState};
use gpui_component::switch::Switch;

use super::{InstrumentStyle, column, field_label, row};
use crate::theme::{palette, scaled};

const FIELD_WIDTH: f32 = 64.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SliderAccent {
    Standard,
    /// For values that only exist as a deviation from the default.
    Drift,
}

enum Readout {
    Text(SharedString),
    Field {
        input: Entity<InputState>,
        unit: &'static str,
        accepted_range: SharedString,
    },
}

#[derive(IntoElement)]
pub struct SliderRow {
    slider: Entity<SliderState>,
    label: Option<&'static str>,
    accent: SliderAccent,
    readout: Readout,
}

impl SliderRow {
    pub fn with_text(slider: &Entity<SliderState>, value: impl Into<SharedString>) -> Self {
        Self {
            slider: slider.clone(),
            label: None,
            accent: SliderAccent::Standard,
            readout: Readout::Text(value.into()),
        }
    }

    /// The caller owns `input` and decides when a typed value applies.
    pub fn with_field(
        slider: &Entity<SliderState>,
        input: &Entity<InputState>,
        unit: &'static str,
        accepted_range: impl Into<SharedString>,
    ) -> Self {
        Self {
            slider: slider.clone(),
            label: None,
            accent: SliderAccent::Standard,
            readout: Readout::Field {
                input: input.clone(),
                unit,
                accepted_range: accepted_range.into(),
            },
        }
    }

    pub fn label(mut self, label: &'static str) -> Self {
        self.label = Some(label);
        self
    }

    pub fn accent(mut self, accent: SliderAccent) -> Self {
        self.accent = accent;
        self
    }
}

impl RenderOnce for SliderRow {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let drift = self.accent == SliderAccent::Drift;
        let accented = |standard: Rgba| if drift { palette::amber() } else { standard };
        let track = div()
            .child(Slider::new(&self.slider))
            .when(drift, |track| track.text_color(palette::amber()));
        let track = div().flex_1().child(track);

        let (heading, control): (Option<Div>, Div) = match self.readout {
            Readout::Text(value) => (
                self.label.map(field_label),
                row().gap(scaled(10.)).child(track).child(
                    field_label(value)
                        .monospace()
                        .text_color(accented(palette::ink())),
                ),
            ),
            Readout::Field {
                input,
                unit,
                accepted_range,
            } => {
                let heading = row()
                    .gap(scaled(8.))
                    .child(field_label(self.label.unwrap_or_default()).flex_1())
                    .child(
                        div()
                            .flex_none()
                            .text_scaled(10.)
                            .text_color(palette::mute())
                            .child(accepted_range),
                    );
                // gpui-component sizes a custom `Size` box in fixed pixels and paints
                // the text in the theme's foreground, so the box is restated at the UI
                // scale and the accent goes on the border.
                let field = Input::new(&input)
                    .with_size(scaled(12.5))
                    .h(scaled(24.))
                    .px(scaled(8.))
                    .when(drift, |field| field.border_color(palette::amber()));
                let control = row()
                    .gap(scaled(8.))
                    .child(track)
                    .child(
                        div()
                            .flex_none()
                            .w(scaled(FIELD_WIDTH))
                            .monospace()
                            .child(field),
                    )
                    .child(
                        field_label(unit)
                            .flex_none()
                            .text_color(accented(palette::mute())),
                    );
                (Some(heading), control)
            }
        };

        column().gap(scaled(6.)).children(heading).child(control)
    }
}

pub fn switch_row(
    element_id: &'static str,
    label: impl Into<SharedString>,
    checked: bool,
    on_toggle: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Div {
    row()
        .justify_between()
        .gap(scaled(12.))
        .child(div().text_scaled(12.).child(label.into()))
        .child(Switch::new(element_id).checked(checked).on_click(on_toggle))
}

/// Call after creating or re-seeding a slider. It learns its track width while
/// painting and does not ask for another frame, so its thumb starts at the far left.
pub fn redraw_next_frame<View: 'static>(context: &mut Context<View>) {
    context
        .spawn(async move |view, context| {
            let _ = view.update(context, |_, context| context.notify());
        })
        .detach();
}
