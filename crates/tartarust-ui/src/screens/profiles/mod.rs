mod dialog;
mod inline_edit;
mod profile_row;
mod transfer;

use gpui::prelude::*;
use gpui::{App, Context, Div, Entity, Window, div};
use gpui_component::switch::Switch;
use tartarust_ipc::{Edit, FocusState, ProfileChange, ProfileName, RemappedDevice, WindowClass};

use self::dialog::TransferDialog;
use self::inline_edit::{EditedField, InlineEdit};
use super::PageView;
use crate::elements::{
    Button, PopupLayer, ViewCallback, column, dismiss_layer, floating, page_frame, row, spacer,
};
use crate::model::{AppState, unique_name};
use crate::store;
use crate::theme::{palette, scaled};

pub struct Profiles {
    store: Entity<AppState>,
    device: RemappedDevice,
    /// The profile whose menu is open.
    open_menu: Option<ProfileName>,
    inline_edit: Option<InlineEdit>,
    dialog: Option<Entity<TransferDialog>>,
    transfer_note: Option<String>,
}

impl Profiles {
    pub fn new(
        store: Entity<AppState>,
        device: RemappedDevice,
        context: &mut Context<Self>,
    ) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();
        Self {
            store,
            device,
            open_menu: None,
            inline_edit: None,
            dialog: None,
            transfer_note: None,
        }
    }

    fn close_menu(&mut self, context: &mut Context<Self>) {
        self.open_menu = None;
        context.notify();
    }

    fn toggle_menu(&mut self, profile: ProfileName, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        let is_open = self.open_menu.as_ref() == Some(&profile);
        self.open_menu = (!is_open).then_some(profile);
        context.notify();
    }

    fn set_auto_switch(&mut self, enabled: bool, context: &mut Context<Self>) {
        store::edit(&self.store, Edit::SetAutoSwitch { enabled }, context);
    }

    fn free_name(&self, base_name: &str, app_context: &App) -> ProfileName {
        let config = &self.store.read(app_context).config;
        unique_name(base_name, |name| {
            config.has_profile(self.device, &name.into())
        })
        .into()
    }

    fn create_profile(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        let name = self.free_name("Profile", context);
        store::change_profiles(
            &self.store,
            self.device,
            ProfileChange::Create { name },
            context,
        );
    }

    fn duplicate_profile(&mut self, source: ProfileName, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        let new_name = self.free_name(&format!("{source} (copy)"), context);
        let duplicate = ProfileChange::Duplicate { source, new_name };
        store::change_profiles(&self.store, self.device, duplicate, context);
    }

    fn delete_profile(&mut self, name: ProfileName, context: &mut Context<Self>) {
        self.close_menu(context);
        store::change_profiles(
            &self.store,
            self.device,
            ProfileChange::Delete { name },
            context,
        );
    }

    fn activate_profile(&mut self, name: ProfileName, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        store::switch_profile(&self.store, self.device, name, context);
    }

    fn set_default_profile(&mut self, name: ProfileName, context: &mut Context<Self>) {
        self.close_menu(context);
        store::change_profiles(
            &self.store,
            self.device,
            ProfileChange::UseAtStart { name },
            context,
        );
    }

    fn link_app(
        &mut self,
        name: ProfileName,
        app: Option<WindowClass>,
        context: &mut Context<Self>,
    ) {
        store::change_profiles(
            &self.store,
            self.device,
            ProfileChange::LinkApp { name, app },
            context,
        );
    }

    /// Call before opening another editor, a menu or a dialog: the blur of the old field
    /// only arrives after the new one is in place.
    fn commit_inline_edit(&mut self, context: &mut Context<Self>) {
        let Some(edit) = self.inline_edit.take() else {
            return;
        };
        context.notify();

        let entered = edit.text(context);
        let entered = (!entered.is_empty()).then_some(entered);
        if entered == edit.original {
            return;
        }
        match (edit.field, entered) {
            (EditedField::Name, Some(new_name)) => {
                let rename = ProfileChange::Rename {
                    name: edit.profile,
                    new_name: new_name.into(),
                };
                store::change_profiles(&self.store, self.device, rename, context);
            }
            (EditedField::Name, None) => {}
            (EditedField::LinkedApp, linked_app) => {
                self.link_app(edit.profile, linked_app.map(Into::into), context);
            }
        }
    }

    fn open_inline_edit(
        &mut self,
        field: EditedField,
        profile_name: ProfileName,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        let profiles = self.store.read(context).profiles(self.device);
        let mut profiles = profiles.into_iter();
        let Some((_, linked_app)) = profiles.find(|(name, _)| **name == profile_name) else {
            return;
        };
        let original = match field {
            EditedField::Name => Some(profile_name.to_string()),
            EditedField::LinkedApp => linked_app.map(ToString::to_string),
        };
        self.inline_edit = Some(InlineEdit::open(
            field,
            profile_name,
            original,
            window,
            context,
        ));
    }

    fn open_dialog(&mut self, dialog: Entity<TransferDialog>, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        self.transfer_note = None;
        context
            .subscribe(&dialog, |profiles, _, event, context| {
                profiles.dialog = None;
                if let dialog::TransferDialogEvent::Finished { note } = event {
                    profiles.transfer_note = Some(note.clone());
                }
                context.notify();
            })
            .detach();
        self.dialog = Some(dialog);
    }

    fn open_export(&mut self, name: ProfileName, window: &mut Window, context: &mut Context<Self>) {
        let store = self.store.clone();
        let dialog =
            context.new(|context| TransferDialog::for_export(store, name, window, context));
        self.open_dialog(dialog, context);
    }

    fn open_import(&mut self, window: &mut Window, context: &mut Context<Self>) {
        let store = self.store.clone();
        let dialog = context.new(|context| TransferDialog::for_import(store, window, context));
        self.open_dialog(dialog, context);
    }

    fn toolbar(&self, context: &Context<Self>) -> Div {
        let state = self.store.read(context);
        row()
            .flex_none()
            .gap(scaled(9.))
            .pb(scaled(6.))
            .child(
                Switch::new("profiles-auto-switch")
                    .checked(state.config.auto_switch)
                    .on_click(context.listener(|profiles, enabled: &bool, _, context| {
                        profiles.set_auto_switch(*enabled, context);
                    })),
            )
            .child("Auto-switch by focused app")
            .when(state.focus == FocusState::Unavailable, |toolbar| {
                let reason = "This desktop does not tell which app has the focus";
                toolbar.child(div().text_color(palette::amber()).child(reason))
            })
            .children(self.transfer_note.clone().map(|note| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(palette::dim())
                    .child(note)
            }))
            .child(spacer())
            .when(self.device == RemappedDevice::Tartarus, |toolbar| {
                toolbar.child(
                    Button::quiet("profiles-import", "Import…")
                        .on_click(context.callback(Self::open_import)),
                )
            })
            .child(
                Button::primary("profiles-new", "New profile")
                    .on_click(context.callback(Self::create_profile)),
            )
    }
}

impl PageView for Profiles {
    fn dismiss(&mut self, window: &mut Window, context: &mut Context<Self>) {
        self.inline_edit = None;
        self.close_menu(context);
        if let Some(dialog) = self.dialog.clone() {
            dialog.update(context, |dialog, context| dialog.cancel(window, context));
        }
    }

    fn confirm(&mut self, window: &mut Window, context: &mut Context<Self>) {
        if let Some(dialog) = self.dialog.clone() {
            dialog.update(context, |dialog, context| dialog.confirm(window, context));
        }
    }
}

impl Render for Profiles {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let profiles = self.store.read(context).profiles(self.device);
        let rows = profiles.into_iter().enumerate();
        let rows = rows
            .map(|(index, (name, linked_app))| self.profile_row(index, name, linked_app, context));
        let list = column()
            .w_full()
            .max_w(scaled(1040.))
            .gap(scaled(8.))
            .child(self.toolbar(context))
            .children(rows);

        page_frame()
            .id("profiles-page")
            .overflow_y_scroll()
            .child(list)
            .when(self.open_menu.is_some(), |page| {
                page.child(floating(
                    PopupLayer::Dismiss,
                    dismiss_layer(
                        "profile-menu-dismiss",
                        context.callback(|profiles: &mut Self, _, context| {
                            profiles.close_menu(context);
                        }),
                    ),
                ))
            })
            .children(self.dialog.clone())
    }
}
