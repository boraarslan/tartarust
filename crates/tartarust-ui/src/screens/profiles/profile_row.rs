use gpui::prelude::*;
use gpui::{AnyElement, Context, Div, FontWeight, Rgba, Stateful, div, transparent_black};
use gpui_component::input::Input;

use tartarust_ipc::{ProfileName, WindowClass};

use super::{EditedField, Profiles};
use crate::elements::{
    InstrumentStyle, MenuItem, PopupLayer, ViewCallback, divider, floating, glyph_button, note,
    popup_panel, remove_button, row,
};
use crate::model::Profile;
use crate::theme::{palette, scaled};

/// A profile that is both shows as active.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProfileStatus {
    Active,
    Default,
    Idle,
}

impl Profiles {
    pub(super) fn profile_row(
        &self,
        index: usize,
        name: &ProfileName,
        profile: &Profile,
        context: &Context<Self>,
    ) -> Div {
        let state = self.store.read(context);
        let is_default = state.config.tartarus.default_profile == *name;
        let status = if state.active_profile == *name {
            ProfileStatus::Active
        } else if is_default {
            ProfileStatus::Default
        } else {
            ProfileStatus::Idle
        };

        let identity = row()
            .flex_1()
            .min_w_0()
            .gap(scaled(10.))
            .child(self.name_cell(index, name, context))
            .child(status_badge(status));
        let profile_row = row()
            .gap(scaled(14.))
            .padded(13., 11.)
            .control_corners()
            .child(identity)
            .child(
                div()
                    .flex_none()
                    .w(scaled(200.))
                    .child(self.link_cell(index, name, profile, context)),
            )
            .child(self.menu_cell(index, name, status, is_default, context));

        match status {
            ProfileStatus::Active => profile_row
                .outlined(palette::rust())
                .bg(palette::rust_wash()),
            ProfileStatus::Default => profile_row.outlined(palette::line()).bg(palette::panel_1()),
            ProfileStatus::Idle => profile_row
                .outlined(palette::line_soft())
                .bg(palette::panel_0())
                .hover(|style| style.bg(palette::panel_1()).border_color(palette::line())),
        }
    }

    fn inline_input(&self, field: EditedField, profile_name: &ProfileName) -> Option<Input> {
        self.inline_edit
            .as_ref()
            .filter(|edit| edit.field == field && edit.profile == *profile_name)
            .map(|edit| Input::new(&edit.input))
    }

    fn name_cell(&self, index: usize, name: &ProfileName, context: &Context<Self>) -> AnyElement {
        if let Some(input) = self.inline_input(EditedField::Name, name) {
            return div().w(scaled(260.)).child(input).into_any_element();
        }

        let edited_name = name.clone();
        div()
            .id(("profile-name", index))
            .max_w(scaled(340.))
            .min_w_0()
            .padded(8., 6.)
            .control_corners()
            .outlined(transparent_black().into())
            .text_scaled(13.5)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette::ink())
            .truncate()
            .hover(|style| style.border_color(palette::line_soft()))
            .cursor_pointer()
            .on_click(
                context.callback(move |profiles: &mut Self, window, context| {
                    let name = edited_name.clone();
                    profiles.open_inline_edit(EditedField::Name, name, window, context);
                }),
            )
            .child(name.to_string())
            .into_any_element()
    }

    /// While auto-switching is off a link does nothing, so the cell is dimmed and a click
    /// turns auto-switching on.
    fn link_cell(
        &self,
        index: usize,
        name: &ProfileName,
        profile: &Profile,
        context: &Context<Self>,
    ) -> AnyElement {
        if let Some(input) = self.inline_input(EditedField::LinkedApp, name) {
            return div().child(input).into_any_element();
        }

        let profile_name = name.clone();
        let linked_app = profile.linked_app.as_ref();
        let auto_switch = self.store.read(context).config.auto_switch;
        let enable_auto_switch = context.callback(|profiles: &mut Self, _, context| {
            profiles.set_auto_switch(true, context);
        });
        let cell = match linked_app {
            Some(app_name) => linked_app_chip(index, app_name),
            None => add_link_button(index),
        };
        let cell = match (auto_switch, linked_app) {
            (false, _) => cell
                .opacity(0.45)
                .cursor_pointer()
                .on_click(enable_auto_switch),
            (true, Some(_)) => cell.child(
                remove_button(("profile-link-remove", index), "×", 14.).on_click(context.callback(
                    move |profiles: &mut Self, _, context| {
                        profiles.link_app(profile_name.clone(), None, context);
                    },
                )),
            ),
            (true, None) => cell
                .cursor_pointer()
                .hover(|style| {
                    style
                        .border_color(palette::rust())
                        .text_color(palette::ink())
                })
                .on_click(
                    context.callback(move |profiles: &mut Self, window, context| {
                        let name = profile_name.clone();
                        profiles.open_inline_edit(EditedField::LinkedApp, name, window, context);
                    }),
                ),
        };
        cell.into_any_element()
    }

    fn menu_cell(
        &self,
        index: usize,
        name: &ProfileName,
        status: ProfileStatus,
        is_default: bool,
        context: &Context<Self>,
    ) -> Div {
        let profile_name = name.clone();
        div()
            .relative()
            .flex_none()
            .child(
                glyph_button(("profile-menu", index), "⋮", palette::panel_2())
                    .size(scaled(30.))
                    .centered()
                    .text_scaled(16.)
                    .on_click(context.callback(move |profiles: &mut Self, _, context| {
                        profiles.toggle_menu(profile_name.clone(), context);
                    })),
            )
            .when(self.open_menu.as_ref() == Some(name), |cell| {
                cell.child(floating(
                    PopupLayer::Menu,
                    self.menu(name, status, is_default, context),
                ))
            })
    }

    fn menu(
        &self,
        name: &ProfileName,
        status: ProfileStatus,
        is_default: bool,
        context: &Context<Self>,
    ) -> Div {
        // The daemon refuses these too.
        let delete_refusal = if status == ProfileStatus::Active {
            Some("Can't delete the active profile — switch to another first")
        } else if is_default {
            Some("Can't delete the default profile — pick another default first")
        } else {
            None
        };
        let with_name = |action: fn(&mut Self, ProfileName, &mut Context<Self>)| {
            let name = name.clone();
            context.callback(move |profiles: &mut Self, _, context| {
                action(profiles, name.clone(), context);
            })
        };
        let (export_name, rename_name) = (name.clone(), name.clone());

        popup_panel()
            .top(scaled(36.))
            .right_0()
            .w(scaled(210.))
            .gap(scaled(1.))
            .p(scaled(5.))
            .when(status != ProfileStatus::Active, |menu| {
                menu.child(MenuItem::new(
                    "profile-activate",
                    "Set active",
                    with_name(Self::activate_profile),
                ))
            })
            .child(
                MenuItem::new(
                    "profile-default",
                    if is_default {
                        "Default ✓"
                    } else {
                        "Set as default"
                    },
                    with_name(Self::set_default_profile),
                )
                .enabled(!is_default),
            )
            .child(MenuItem::new(
                "profile-duplicate",
                "Duplicate",
                with_name(Self::duplicate_profile),
            ))
            .child(MenuItem::new(
                "profile-export",
                "Export…",
                context.callback(move |profiles: &mut Self, window, context| {
                    profiles.open_export(export_name.clone(), window, context);
                }),
            ))
            .child(MenuItem::new(
                "profile-rename",
                "Rename",
                context.callback(move |profiles: &mut Self, window, context| {
                    let name = rename_name.clone();
                    profiles.open_inline_edit(EditedField::Name, name, window, context);
                }),
            ))
            .child(divider().mx(scaled(6.)).my(scaled(4.)))
            .child(
                MenuItem::new("profile-delete", "Delete", with_name(Self::delete_profile))
                    .destructive()
                    .enabled(delete_refusal.is_none()),
            )
            .children(
                delete_refusal
                    .map(|reason| note(reason).px(scaled(10.)).pb(scaled(4.)).text_scaled(10.)),
            )
    }
}

fn status_badge(status: ProfileStatus) -> Div {
    let badge = |label: &'static str, color: Rgba, background: Rgba| {
        div()
            .flex_none()
            .centered()
            .padded(7., 3.)
            .rounded(scaled(3.))
            .bg(background)
            .monospace()
            .text_scaled(9.5)
            .text_color(color)
            .child(label)
    };
    match status {
        ProfileStatus::Active => badge("ACTIVE", palette::live(), palette::live_wash()),
        ProfileStatus::Default => badge("DEFAULT", palette::dim(), palette::panel_2()),
        ProfileStatus::Idle => div()
            .size(scaled(7.))
            .rounded_full()
            .bg(palette::mute())
            .opacity(0.6),
    }
}

fn linked_app_chip(index: usize, app_name: &WindowClass) -> Stateful<Div> {
    row()
        .id(("profile-link", index))
        .gap(scaled(6.))
        .padded(9., 4.)
        .control_corners()
        .bg(palette::panel_1())
        .outlined(palette::line())
        .monospace()
        .text_scaled(11.)
        .text_color(palette::dim())
        .child("◆")
        .child(div().truncate().child(app_name.to_string()))
}

fn add_link_button(index: usize) -> Stateful<Div> {
    row()
        .id(("profile-link-add", index))
        .padded(10., 4.)
        .control_corners()
        .outlined(palette::line())
        .border_dashed()
        .text_scaled(11.)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette::dim())
        .child("+ Link app…")
}
