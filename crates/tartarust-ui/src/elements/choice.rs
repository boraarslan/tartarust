use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Div, FontWeight, SharedString, Stateful, Window, div, transparent_black,
};

use super::{InstrumentStyle, column};
use crate::theme::{CONTROL_RADIUS, palette, scaled};

type ChoiceHandler<Value> = Rc<dyn Fn(&Value, &mut Window, &mut App)>;

const CHOICE_GRID_COLUMNS: usize = 2;

#[derive(IntoElement)]
pub struct ChoiceGrid<Value: Copy + PartialEq + 'static> {
    id_prefix: &'static str,
    choices: Vec<(Value, &'static str)>,
    active: Option<Value>,
    weight: FontWeight,
    on_select: ChoiceHandler<Value>,
}

impl<Value: Copy + PartialEq + 'static> ChoiceGrid<Value> {
    pub fn new(
        id_prefix: &'static str,
        choices: impl IntoIterator<Item = (Value, &'static str)>,
        active: Value,
        on_select: impl Fn(&Value, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self::with_optional(id_prefix, choices, Some(active), on_select)
    }

    /// For a choice that nobody may have made yet.
    pub fn with_optional(
        id_prefix: &'static str,
        choices: impl IntoIterator<Item = (Value, &'static str)>,
        active: Option<Value>,
        on_select: impl Fn(&Value, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id_prefix,
            choices: choices.into_iter().collect(),
            active,
            weight: FontWeight::NORMAL,
            on_select: Rc::new(on_select),
        }
    }

    pub fn weight(mut self, weight: FontWeight) -> Self {
        self.weight = weight;
        self
    }

    fn chip(&self, index: usize, value: Value, label: &'static str) -> Stateful<Div> {
        let chip = div()
            .id((self.id_prefix, index))
            .flex_1()
            .centered()
            .px(scaled(10.))
            .h(scaled(33.))
            .control_corners()
            .text_scaled(12.)
            .font_weight(self.weight)
            .cursor_pointer()
            .on_click(select_handler(&self.on_select, value))
            .child(label);

        if Some(value) == self.active {
            chip.outlined(palette::rust())
                .bg(palette::rust_wash())
                .text_color(palette::ink())
        } else {
            chip.outlined(palette::line())
                .bg(palette::panel_1())
                .text_color(palette::dim())
                .hover(|style| {
                    style
                        .border_color(palette::mute())
                        .text_color(palette::ink())
                })
        }
    }
}

impl<Value: Copy + PartialEq + 'static> RenderOnce for ChoiceGrid<Value> {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let chips: Vec<_> = self
            .choices
            .iter()
            .enumerate()
            .map(|(index, &(value, label))| self.chip(index, value, label))
            .collect();

        // An empty cell needs a chip's padding and border, because flex basis measures
        // the content box and a bare spacer would leave the last chip wider.
        let empty_cells = chips.len().next_multiple_of(CHOICE_GRID_COLUMNS) - chips.len();
        let mut cells = chips
            .into_iter()
            .map(IntoElement::into_any_element)
            .chain((0..empty_cells).map(|_| {
                div()
                    .flex_1()
                    .px(scaled(10.))
                    .outlined(transparent_black().into())
                    .into_any_element()
            }))
            .peekable();

        let mut grid = column().gap(scaled(6.));
        while cells.peek().is_some() {
            grid = grid.child(
                div()
                    .flex()
                    .gap(scaled(6.))
                    .children(cells.by_ref().take(CHOICE_GRID_COLUMNS)),
            );
        }
        grid
    }
}

#[derive(IntoElement)]
pub struct SegmentedControl<Value: Copy + PartialEq + 'static> {
    id_prefix: &'static str,
    choices: Vec<(Value, SharedString)>,
    active: Value,
    on_select: ChoiceHandler<Value>,
}

impl<Value: Copy + PartialEq + 'static> SegmentedControl<Value> {
    pub fn new(
        id_prefix: &'static str,
        choices: impl IntoIterator<Item = (Value, impl Into<SharedString>)>,
        active: Value,
        on_select: impl Fn(&Value, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            id_prefix,
            choices: choices
                .into_iter()
                .map(|(value, label)| (value, label.into()))
                .collect(),
            active,
            on_select: Rc::new(on_select),
        }
    }
}

impl<Value: Copy + PartialEq + 'static> RenderOnce for SegmentedControl<Value> {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let segments = self
            .choices
            .into_iter()
            .enumerate()
            .map(|(index, (value, label))| {
                let segment = div()
                    .id((self.id_prefix, index))
                    .flex_1()
                    .centered()
                    .h(scaled(24.))
                    .px(scaled(7.))
                    .whitespace_nowrap()
                    .rounded(scaled(CONTROL_RADIUS - 1.0))
                    .text_scaled(11.)
                    .cursor_pointer()
                    .on_click(select_handler(&self.on_select, value))
                    .child(label);

                if value == self.active {
                    segment
                        .bg(palette::panel_2())
                        .text_color(palette::ink())
                        .border_b_2()
                        .border_color(palette::rust())
                } else {
                    segment
                        .text_color(palette::dim())
                        .hover(|style| style.text_color(palette::ink()))
                }
            });

        div()
            .flex()
            .p(scaled(2.))
            .gap(scaled(2.))
            .control_corners()
            .bg(palette::panel_0())
            .outlined(palette::line_soft())
            .children(segments)
    }
}

fn select_handler<Value: Copy + 'static>(
    on_select: &ChoiceHandler<Value>,
    value: Value,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    let on_select = on_select.clone();
    move |_, window, app_context| on_select(&value, window, app_context)
}
