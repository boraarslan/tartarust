use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, ClickEvent, Context, Deferred, Div, ElementId, Entity, EventEmitter,
    FontWeight, KeyDownEvent, ScrollHandle, SharedString, Stateful, Window, div,
};
use gpui_component::input::{Input, InputEvent, InputState};

use tartarust_ipc::OutputKey;

use crate::elements::{
    InstrumentStyle, ViewCallback, caption, popup, popup_height, popup_panel, row,
};
use crate::model::{KeyCategory, SearchEntry, key_label, search_index};
use crate::theme::{palette, scaled};

pub struct KeyPicked(pub OutputKey);

pub struct KeyPicker {
    search: Entity<InputState>,
    /// `None` offers all of them.
    category: Option<KeyCategory>,
    matches: Vec<&'static SearchEntry>,
    /// Index into `matches`. Nothing is marked before the user types or moves, so that Enter picks
    /// nothing that they have not looked at.
    highlighted: Option<usize>,
    list_scroll: ScrollHandle,
}

impl EventEmitter<KeyPicked> for KeyPicker {}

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
            category: None,
            matches: Vec::new(),
            highlighted: None,
            list_scroll: ScrollHandle::new(),
        }
    }

    /// Call when showing the picker. A `category` leaves out all others.
    pub fn open(
        &mut self,
        category: Option<KeyCategory>,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.category = category;
        self.search.update(context, |search, context| {
            search.set_value("", window, context);
            search.focus(window, context);
        });
        self.filter("");
        context.notify();
    }

    fn filter(&mut self, query: &str) {
        let is_offered = |category| self.category.is_none_or(|only| only == category);
        self.matches = search_index()
            .iter()
            .filter(|entry| is_offered(entry.category) && entry.matches(query))
            .collect();
        self.highlighted = (!query.is_empty() && !self.matches.is_empty()).then_some(0);
        self.list_scroll.scroll_to_item(0);
    }

    fn pick_highlighted(&self, context: &mut Context<Self>) {
        if let Some(entry) = self.highlighted.and_then(|index| self.matches.get(index)) {
            context.emit(KeyPicked(entry.key_entry.key));
        }
    }

    /// Marks the row and scrolls to it.
    fn move_to(&mut self, index: usize, context: &mut Context<Self>) {
        let Some(last_index) = self.matches.len().checked_sub(1) else {
            return;
        };
        let index = index.min(last_index);
        self.highlighted = Some(index);
        self.list_scroll
            .scroll_to_item(position_in_list(&self.matches, index));
        context.notify();
    }

    fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        context: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "down" => self.move_to(self.highlighted.map_or(0, |index| index + 1), context),
            "up" => self.move_to(
                self.highlighted.map_or(0, |index| index.saturating_sub(1)),
                context,
            ),
            _ => {}
        }
    }

    fn entry_row(
        &self,
        index: usize,
        entry: &'static SearchEntry,
        context: &Context<Self>,
    ) -> Stateful<Div> {
        let highlighted = self.highlighted == Some(index);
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
                if *hovered && picker.highlighted != Some(index) {
                    picker.highlighted = Some(index);
                    context.notify();
                }
            }))
            .on_click(context.callback(move |_, _, context| {
                context.emit(KeyPicked(entry.key_entry.key));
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

    /// The entries, with a caption before each category.
    fn list(&self, context: &Context<Self>) -> Vec<AnyElement> {
        let mut elements = Vec::new();
        let mut category = None;
        for (index, entry) in self.matches.iter().enumerate() {
            if category != Some(entry.category) {
                category = Some(entry.category);
                let caption = caption(entry.category.label())
                    .px(scaled(9.))
                    .pt(scaled(9.))
                    .pb(scaled(5.))
                    .text_scaled(9.5);
                elements.push(caption.into_any_element());
            }
            elements.push(self.entry_row(index, entry, context).into_any_element());
        }
        elements
    }
}

/// Among the elements of the list, which also has the captions.
fn position_in_list(matches: &[&SearchEntry], index: usize) -> usize {
    let categories =
        matches[..=index].chunk_by(|previous, entry| previous.category == entry.category);
    index + categories.count()
}

impl Render for KeyPicker {
    fn render(&mut self, window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let nothing = self.matches.is_empty().then(|| {
            div()
                .padded(12., 22.)
                .text_center()
                .text_scaled(12.)
                .text_color(palette::mute())
                .child("No keys match")
        });

        popup_panel()
            .w(scaled(280.))
            .max_h(scaled(340.).min(popup_height(window)))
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
                    .track_scroll(&self.list_scroll)
                    .px(scaled(4.))
                    .pb(scaled(6.))
                    .children(self.list(context))
                    .children(nothing),
            )
    }
}

pub fn anchored_key_picker(picker: &Entity<KeyPicker>, top_offset: f32) -> Deferred {
    let place = div().top(scaled(top_offset)).left_0();
    popup(place, Anchor::TopLeft, picker.clone())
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
    placeholder: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = key.map_or_else(|| placeholder.to_string(), key_label);
    picker_trigger(element_id, label, on_click)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marked_row_is_found_below_the_captions() {
        let matches: Vec<&SearchEntry> = search_index().iter().collect();
        let first_category = matches[0].category;
        let is_first = |entry: &&SearchEntry| entry.category == first_category;
        let count = matches
            .iter()
            .copied()
            .filter(|entry| is_first(entry))
            .count();
        assert_eq!(position_in_list(&matches, 0), 1);
        assert_eq!(position_in_list(&matches, 10), 11);
        assert_eq!(position_in_list(&matches, count - 1), count);
        assert_eq!(position_in_list(&matches, count), count + 2);
    }
}
