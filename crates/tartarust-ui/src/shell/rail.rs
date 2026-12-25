use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Context, Deferred, Div, FontWeight, Pixels, Stateful, div,
    transparent_black,
};
use tartarust_ipc::{RemappedDevice, UnsavedPart};

use super::{Shell, ShellMenu, messages};
use crate::elements::{
    Button, InstrumentStyle, ViewCallback, option_list, option_row, popup, row, status_led,
};
use crate::key_picker::picker_trigger;
use crate::model::AppState;
use crate::screens::{Page, Place};
use crate::store;
use crate::theme::{palette, scaled};

fn part_name(part: UnsavedPart) -> &'static str {
    match part {
        UnsavedPart::Keypad => "the keypad",
        UnsavedPart::Naga => "the Naga",
        UnsavedPart::MouseSettings => "the Performance page",
        UnsavedPart::Dock => "the dock",
        UnsavedPart::Macros => "the macros",
        UnsavedPart::General => "auto-switch",
    }
}

impl Shell {
    /// The pages of the open device, and what belongs to all of them.
    pub(super) fn rail(&self, state: &AppState, context: &Context<Self>) -> Div {
        let pages = self.device.pages().iter();
        div()
            .flex_none()
            .flex()
            .h(scaled(38.))
            .pl(scaled(8.))
            .pr(scaled(22.))
            .bg(palette::panel_0())
            .border_b_1()
            .border_color(palette::line())
            .children(pages.map(|page| self.page_tab(*page, context)))
            .child(
                row()
                    .flex_1()
                    .min_w_0()
                    .justify_end()
                    .gap(scaled(8.))
                    .children(messages(state).into_iter().next().map(|message| {
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(palette::amber())
                            .child(message)
                    }))
                    .when(
                        !state.unsaved.is_empty() && state.is_editable(),
                        |controls| controls.children(self.save_controls(state, context)),
                    )
                    .children(
                        self.device
                            .remapped()
                            .filter(|_| state.has_settings())
                            .map(|device| self.profile_trigger(device, state, context)),
                    ),
            )
    }

    fn save_controls(&self, state: &AppState, context: &Context<Self>) -> Vec<AnyElement> {
        let reaches_further = !state.unsaved.iter().all(|part| self.device.has(*part));
        if self.is_asking_to_discard && reaches_further {
            let mut parts: Vec<&str> = state.unsaved.iter().map(|part| part_name(*part)).collect();
            let last_part = parts.pop().unwrap_or_default();
            let edited = match parts.is_empty() {
                true => last_part.into(),
                false => format!("{} and {last_part}", parts.join(", ")),
            };
            let question = div()
                .text_color(palette::ink())
                .child(format!("Discard the edits of {edited}?"));
            let keep = Button::quiet("discard-keep", "Keep").on_click(context.callback(
                |shell: &mut Self, _, context| {
                    shell.is_asking_to_discard = false;
                    context.notify();
                },
            ));
            let discard = Button::danger("discard-confirm", "Discard").on_click(context.callback(
                |shell: &mut Self, _, context| {
                    shell.is_asking_to_discard = false;
                    store::discard_changes(&shell.store, context);
                },
            ));
            return vec![
                question.into_any_element(),
                keep.into_any_element(),
                discard.into_any_element(),
            ];
        }

        let discard = Button::quiet("discard-changes", "Discard").on_click(context.callback(
            move |shell: &mut Self, _, context| {
                if reaches_further {
                    shell.is_asking_to_discard = true;
                    context.notify();
                } else {
                    store::discard_changes(&shell.store, context);
                }
            },
        ));
        let save = Button::primary("save-changes", "Save").on_click(context.callback(
            |shell: &mut Self, _, context| {
                store::save_changes(&shell.store, context);
            },
        ));
        vec![
            status_led(Some(palette::amber())).into_any_element(),
            discard.into_any_element(),
            save.into_any_element(),
        ]
    }

    fn page_tab(&self, page: Page, context: &Context<Self>) -> Stateful<Div> {
        let (color, underline) = if page == self.page_of(self.device) {
            (palette::ink(), palette::rust())
        } else {
            (palette::mute(), transparent_black().into())
        };
        let device = self.device;
        row()
            .id(page.label())
            .flex_none()
            .px(scaled(14.))
            .monospace()
            .text_scaled(11.)
            .font_weight(FontWeight::MEDIUM)
            .text_color(color)
            .border_b_2()
            .border_color(underline)
            .hover(|style| style.text_color(palette::ink()))
            .cursor_pointer()
            .on_click(context.callback(move |shell: &mut Self, window, context| {
                shell.open(Place { device, page }, window, context);
            }))
            .child(page.label())
    }

    fn profile_trigger(
        &self,
        device: RemappedDevice,
        state: &AppState,
        context: &Context<Self>,
    ) -> Div {
        let view = state.view(device);
        let is_active = view.opened_profile == view.active_profile;
        let trigger = picker_trigger(
            "profile-picker",
            view.opened_profile.to_string(),
            context.callback(|shell: &mut Self, _, context| {
                shell.toggle_menu(ShellMenu::Profiles, context);
            }),
        );
        let trigger = trigger.h(scaled(27.)).py_0().bg(palette::chassis());
        row()
            .flex_none()
            .gap(scaled(8.))
            .child(status_led(is_active.then(palette::live)))
            .child(div().min_w(scaled(120.)).child(trigger))
    }

    pub(super) fn profile_menu(
        &self,
        state: &AppState,
        height: Pixels,
        context: &Context<Self>,
    ) -> Option<Deferred> {
        let device = self.device.remapped()?;
        let view = state.view(device);
        let options = state
            .profiles(device)
            .into_iter()
            .enumerate()
            .map(|(index, (name, _))| {
                let profile = name.clone();
                let is_opened = *name == view.opened_profile;
                option_row(("profile-option", index), name.to_string(), is_opened)
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(*name == view.active_profile, |option| {
                        option.child(status_led(Some(palette::live())))
                    })
                    .on_click(context.callback(move |shell: &mut Self, window, context| {
                        shell.close_menu(window, context);
                        store::switch_profile(&shell.store, device, profile.clone(), context);
                    }))
            });

        let list = option_list()
            .id("profile-menu")
            .min_w(scaled(200.))
            .max_h(height)
            .overflow_y_scroll()
            .children(options);
        let place = div().top(scaled(80.)).right(scaled(22.));
        Some(popup(place, Anchor::TopRight, list))
    }
}
