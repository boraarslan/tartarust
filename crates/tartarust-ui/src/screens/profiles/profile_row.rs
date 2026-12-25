use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Context, Div, ElementId, FontWeight, Rgba, SharedString, Stateful, div,
    transparent_black,
};
use gpui_component::input::Input;

use tartarust_ipc::{ProfileName, RemappedDevice, WindowClass};

use super::{EditedField, Profiles};
use crate::elements::{
    InstrumentStyle, MenuItem, ViewCallback, divider, glyph_button, popup, popup_panel,
    remove_button, row, spacer,
};
use crate::theme::{palette, scaled};

#[derive(Clone, Copy)]
struct ProfileStatus {
    is_active: bool,
    is_default: bool,
}

impl Profiles {
    pub(super) fn profile_row(
        &self,
        index: usize,
        name: &ProfileName,
        linked_app: Option<&WindowClass>,
        context: &Context<Self>,
    ) -> Div {
        let state = self.store.read(context);
        let status = ProfileStatus {
            is_active: state.view(self.device).active_profile == *name,
            is_default: state.config.default_profile(self.device) == name,
        };

        let profile_row = row()
            .gap(scaled(12.))
            .h(scaled(44.))
            .pl(scaled(10.))
            .pr(scaled(8.))
            .control_corners()
            .child(self.name_cell(index, name, context))
            .when(status.is_active, |row| {
                row.child(badge("ACTIVE", palette::live(), palette::live_wash()))
            })
            .when(status.is_default, |row| {
                row.child(badge("DEFAULT", palette::dim(), palette::panel_2()))
            })
            .child(spacer())
            .child(
                div()
                    .flex_none()
                    .w(scaled(220.))
                    .child(self.link_cell(index, name, linked_app, context)),
            )
            .child(self.menu_cell(index, name, status, context));
        if status.is_active {
            profile_row
                .outlined(palette::rust())
                .bg(palette::rust_wash())
        } else {
            profile_row
                .outlined(palette::line_soft())
                .bg(palette::panel_0())
                .hover(|style| style.border_color(palette::line()))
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
            return div().w(scaled(220.)).child(input).into_any_element();
        }

        let edited_name = name.clone();
        div()
            .id(("profile-name", index))
            .flex_none()
            .w(scaled(220.))
            .padded(6., 4.)
            .control_corners()
            .outlined(transparent_black().into())
            .text_scaled(14.)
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
        linked_app: Option<&WindowClass>,
        context: &Context<Self>,
    ) -> AnyElement {
        if let Some(input) = self.inline_input(EditedField::LinkedApp, name) {
            return div().child(input).into_any_element();
        }

        let profile_name = name.clone();
        let state = self.store.read(context);
        let auto_switch = state.config.auto_switch;
        let last_app = state.linkable_app(self.device).cloned();
        let enable_auto_switch = context.callback(|profiles: &mut Self, _, context| {
            profiles.set_auto_switch(true, context);
        });
        let cell = match linked_app {
            Some(app_name) => linked_app_chip(index, app_name),
            None => add_link_button(("profile-link-add", index), "+ Link app".into()),
        };
        let cell = match (auto_switch, linked_app) {
            (false, _) => cell
                .opacity(0.45)
                .cursor_pointer()
                .on_click(enable_auto_switch),
            (true, Some(_)) => cell.child(
                remove_button(("profile-link-remove", index), "×", 17.).on_click(context.callback(
                    move |profiles: &mut Self, _, context| {
                        profiles.link_app(profile_name.clone(), None, context);
                    },
                )),
            ),
            (true, None) => {
                let last_app = last_app.map(|app| {
                    let name = profile_name.clone();
                    let label = format!("+ {app}").into();
                    add_link_button(("profile-link-last", index), label).on_click(context.callback(
                        move |profiles: &mut Self, _, context| {
                            profiles.link_app(name.clone(), Some(app.clone()), context);
                        },
                    ))
                });
                let by_name = cell.on_click(context.callback(
                    move |profiles: &mut Self, window, context| {
                        let name = profile_name.clone();
                        profiles.open_inline_edit(EditedField::LinkedApp, name, window, context);
                    },
                ));
                return row()
                    .gap(scaled(6.))
                    .child(by_name)
                    .children(last_app)
                    .into_any_element();
            }
        };
        cell.into_any_element()
    }

    fn menu_cell(
        &self,
        index: usize,
        name: &ProfileName,
        status: ProfileStatus,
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
                let place = div().top(scaled(36.)).right_0();
                cell.child(popup(
                    place,
                    Anchor::TopRight,
                    self.menu(name, status, context),
                ))
            })
    }

    fn menu(&self, name: &ProfileName, status: ProfileStatus, context: &Context<Self>) -> Div {
        // The daemon refuses these too.
        let (delete_label, can_delete) = match (status.is_active, status.is_default) {
            (true, _) => ("Delete (active)", false),
            (false, true) => ("Delete (default)", false),
            (false, false) => ("Delete", true),
        };
        let with_name = |action: fn(&mut Self, ProfileName, &mut Context<Self>)| {
            let name = name.clone();
            context.callback(move |profiles: &mut Self, _, context| {
                action(profiles, name.clone(), context);
            })
        };
        let (export_name, rename_name) = (name.clone(), name.clone());

        popup_panel()
            .w(scaled(210.))
            .gap(scaled(1.))
            .p(scaled(5.))
            .when(!status.is_active, |menu| {
                menu.child(MenuItem::new(
                    "profile-activate",
                    "Set active",
                    with_name(Self::activate_profile),
                ))
            })
            .when(!status.is_default, |menu| {
                menu.child(MenuItem::new(
                    "profile-default",
                    "Set as default",
                    with_name(Self::set_default_profile),
                ))
            })
            .child(MenuItem::new(
                "profile-duplicate",
                "Duplicate",
                with_name(Self::duplicate_profile),
            ))
            // Bundles hold profiles of the keypad only.
            .when(self.device == RemappedDevice::Tartarus, |menu| {
                menu.child(MenuItem::new(
                    "profile-export",
                    "Export…",
                    context.callback(move |profiles: &mut Self, window, context| {
                        profiles.open_export(export_name.clone(), window, context);
                    }),
                ))
            })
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
                MenuItem::new(
                    "profile-delete",
                    delete_label,
                    with_name(Self::delete_profile),
                )
                .destructive()
                .enabled(can_delete),
            )
    }
}

fn badge(label: &'static str, color: Rgba, background: Rgba) -> Div {
    div()
        .flex_none()
        .padded(8., 3.)
        .rounded(scaled(3.))
        .bg(background)
        .monospace()
        .text_scaled(10.)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color)
        .child(label)
}

fn linked_app_chip(index: usize, app_name: &WindowClass) -> Stateful<Div> {
    row()
        .id(("profile-link", index))
        .justify_between()
        .gap(scaled(7.))
        .h(scaled(28.))
        .pl(scaled(10.))
        .pr(scaled(6.))
        .control_corners()
        .bg(palette::panel_1())
        .outlined(palette::line())
        .monospace()
        .text_scaled(11.)
        .text_color(palette::dim())
        .child(div().min_w_0().truncate().child(app_name.to_string()))
}

fn add_link_button(element_id: impl Into<ElementId>, label: SharedString) -> Stateful<Div> {
    row()
        .id(element_id)
        .h(scaled(28.))
        .px(scaled(10.))
        .control_corners()
        .outlined(palette::line())
        .border_dashed()
        .text_scaled(11.)
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette::dim())
        .cursor_pointer()
        .hover(|style| {
            style
                .border_color(palette::rust())
                .text_color(palette::ink())
        })
        .child(div().min_w_0().truncate().child(label))
}
