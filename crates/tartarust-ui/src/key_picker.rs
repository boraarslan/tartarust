use gpui::prelude::*;
use gpui::{
    App, ClickEvent, Context, Deferred, Div, ElementId, Entity, EventEmitter, FontWeight,
    KeyDownEvent, SharedString, Stateful, Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};

use tartarust_ipc::OutputKey;

use crate::elements::{InstrumentStyle, PopupLayer, ViewCallback, caption, column, floating, row};
use crate::model::{SearchEntry, key_label, search_index};
use crate::theme::{palette, scaled};

pub enum KeyPickerEvent {
    Picked { key: OutputKey },
    Dismissed,
}

pub struct KeyPicker {
    search: Entity<InputState>,
    matches: Vec<&'static SearchEntry>,
    /// Index into `matches`.
    highlighted: usize,
}

impl EventEmitter<KeyPickerEvent> for KeyPicker {}

impl KeyPicker {
    pub fn new(window: &mut Window, context: &mut Context<Self>) -> Self {
        let search = context.new(|context| InputState::new(window, context).placeholder("Search"));
        context
            .subscribe(
                &search,
                |picker, search, event: &InputEvent, context| match event {
                    InputEvent::Change => {
                        let query = search.read(context).value().to_lowercase();
                        picker.filter(&query);
                        context.notify();
                    }
                    InputEvent::PressEnter { .. } => picker.pick_highlighted(context),
                    _ => {}
                },
            )
            .detach();

        Self {
            search,
            matches: search_index().iter().collect(),
            highlighted: 0,
        }
    }

    /// Call when showing the picker.
    pub fn reset(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.search.update(context, |search, context| {
            search.set_value("", window, context);
            search.focus(window, context);
        });
        self.filter("");
        context.notify();
    }

    fn filter(&mut self, query: &str) {
        self.matches = search_index()
            .iter()
            .filter(|entry| entry.matches(query))
            .collect();
        self.highlighted = 0;
    }

    fn pick_highlighted(&self, context: &mut Context<Self>) {
        if let Some(entry) = self.matches.get(self.highlighted) {
            context.emit(KeyPickerEvent::Picked {
                key: entry.key_entry.key,
            });
        }
    }

    fn highlight(&mut self, index: usize, context: &mut Context<Self>) {
        let last_index = self.matches.len().saturating_sub(1);
        self.highlighted = index.min(last_index);
        context.notify();
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        context: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => context.emit(KeyPickerEvent::Dismissed),
            "down" => self.highlight(self.highlighted + 1, context),
            "up" => self.highlight(self.highlighted.saturating_sub(1), context),
            _ => {}
        }
    }

    fn entry_row(
        &self,
        index: usize,
        entry: &'static SearchEntry,
        context: &Context<Self>,
    ) -> Stateful<Div> {
        let highlighted = index == self.highlighted;
        row()
            .id(("key-picker-entry", index))
            .justify_between()
            .gap(scaled(10.))
            .padded(9., 7.)
            .control_corners()
            .text_scaled(12.5)
            .text_color(palette::dim())
            .when(highlighted, |entry_row| {
                entry_row
                    .bg(palette::rust_wash())
                    .text_color(palette::ink())
            })
            .hover(|style| style.bg(palette::panel_2()).text_color(palette::ink()))
            .cursor_pointer()
            .on_hover(context.listener(move |picker, hovered: &bool, _, context| {
                if *hovered && picker.highlighted != index {
                    picker.highlight(index, context);
                }
            }))
            .on_click(context.callback(move |_, _, context| {
                context.emit(KeyPickerEvent::Picked {
                    key: entry.key_entry.key,
                });
            }))
            .child(entry.key_entry.label)
            .child(
                div()
                    .flex_none()
                    .text_scaled(10.5)
                    .text_color(palette::mute())
                    .child(entry.key_entry.key.to_string()),
            )
    }

    fn category_groups(&self, context: &Context<Self>) -> Vec<Div> {
        let mut index = 0;
        self.matches
            .chunk_by(|previous, entry| previous.category == entry.category)
            .map(|group| {
                let entries = group.iter().map(|&entry| {
                    let entry_row = self.entry_row(index, entry, context);
                    index += 1;
                    entry_row
                });
                div()
                    .pt(scaled(2.))
                    .child(
                        caption(group[0].category.label())
                            .px(scaled(9.))
                            .pt(scaled(7.))
                            .pb(scaled(5.))
                            .bg(palette::panel_1())
                            .text_scaled(9.5),
                    )
                    .children(entries)
            })
            .collect()
    }
}

impl Render for KeyPicker {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let list = if self.matches.is_empty() {
            div()
                .padded(12., 22.)
                .text_center()
                .text_scaled(12.)
                .text_color(palette::mute())
                .child("No keys match")
        } else {
            div().children(self.category_groups(context))
        };

        column()
            .w(scaled(280.))
            .max_h(scaled(340.))
            .raised_panel()
            .overflow_hidden()
            .on_key_down(context.listener(Self::on_key_down))
            .child(
                div()
                    .flex_none()
                    .m(scaled(8.))
                    .child(Input::new(&self.search)),
            )
            .child(
                div()
                    .id("key-picker-list")
                    .flex_1()
                    .overflow_y_scroll()
                    .px(scaled(4.))
                    .pb(scaled(6.))
                    .child(list),
            )
    }
}

pub fn anchored_key_picker(picker: &Entity<KeyPicker>, top_offset: f32) -> Deferred {
    floating(
        PopupLayer::Menu,
        div()
            .absolute()
            .top(scaled(top_offset))
            .left_0()
            .block_mouse_down()
            .child(picker.clone()),
    )
}

pub fn picker_trigger(
    element_id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    row()
        .id(element_id)
        .w_full()
        .justify_between()
        .gap(scaled(8.))
        .h(scaled(32.))
        .px(scaled(11.))
        .control_corners()
        .bg(palette::panel_1())
        .outlined(palette::line())
        .monospace()
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette::ink())
        .hover(|style| style.bg(palette::panel_2()).border_color(palette::mute()))
        .cursor_pointer()
        .on_click(on_click)
        .child(div().truncate().child(label.into()))
        .child(
            div()
                .flex_none()
                .text_scaled(9.)
                .text_color(palette::dim())
                .child("▾"),
        )
}

pub fn key_trigger(
    element_id: impl Into<ElementId>,
    key: Option<OutputKey>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = key.map_or_else(|| "Choose a key".to_string(), key_label);
    picker_trigger(element_id, label, on_click)
}
