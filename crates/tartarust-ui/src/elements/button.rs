use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Div, ElementId, FontWeight, Rgba, SharedString, Stateful, StyleRefinement,
    Window, div,
};

use super::InstrumentStyle;
use crate::theme::{palette, scaled};

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonVariant {
    Primary,
    Quiet,
    Danger,
}

/// Styling added by the caller wins over the variant's own.
#[derive(IntoElement)]
pub struct Button {
    element_id: ElementId,
    label: SharedString,
    variant: ButtonVariant,
    overrides: StyleRefinement,
    on_click: Option<ClickHandler>,
}

impl Button {
    fn new(
        variant: ButtonVariant,
        element_id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            element_id: element_id.into(),
            label: label.into(),
            variant,
            overrides: StyleRefinement::default(),
            on_click: None,
        }
    }

    pub fn primary(element_id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self::new(ButtonVariant::Primary, element_id, label)
    }

    pub fn quiet(element_id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self::new(ButtonVariant::Quiet, element_id, label)
    }

    pub fn danger(element_id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self::new(ButtonVariant::Danger, element_id, label)
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.overrides
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, _app_context: &mut App) -> impl IntoElement {
        let base = div()
            .id(self.element_id)
            .flex_none()
            .h(scaled(28.))
            .px(scaled(12.))
            .centered()
            .whitespace_nowrap()
            .control_corners()
            .text_scaled(12.)
            .cursor_pointer()
            .child(self.label);
        let mut button = match self.variant {
            ButtonVariant::Primary => base
                .bg(palette::rust())
                .text_color(palette::chassis())
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|style| style.bg(palette::rust_bright())),
            ButtonVariant::Quiet => base
                .outlined(palette::line())
                .text_color(palette::dim())
                .hover(|style| {
                    style
                        .text_color(palette::ink())
                        .border_color(palette::mute())
                }),
            ButtonVariant::Danger => base
                .outlined(palette::red())
                .text_color(palette::red())
                .hover(|style| style.bg(palette::red_wash())),
        };

        button.style().refine(&self.overrides);
        button.when_some(self.on_click, |button, handler| button.on_click(handler))
    }
}

pub fn glyph_button(
    element_id: impl Into<ElementId>,
    glyph: &'static str,
    hover_background: Rgba,
) -> Stateful<Div> {
    div()
        .id(element_id)
        .control_corners()
        .text_color(palette::mute())
        .hover(move |style| style.bg(hover_background).text_color(palette::ink()))
        .cursor_pointer()
        .child(glyph)
}

pub fn remove_button(
    element_id: impl Into<ElementId>,
    glyph: &'static str,
    box_size: f32,
) -> Stateful<Div> {
    div()
        .id(element_id)
        .flex_none()
        .size(scaled(box_size))
        .centered()
        .rounded(scaled(3.))
        .text_scaled(box_size - 3.)
        .text_color(palette::mute())
        .hover(|style| style.bg(palette::red_wash()).text_color(palette::red()))
        .cursor_pointer()
        .block_mouse_down()
        .child(glyph)
}
