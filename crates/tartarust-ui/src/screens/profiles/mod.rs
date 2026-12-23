mod dialog;
mod inline_edit;
mod profile_row;
mod transfer;

use gpui::prelude::*;
use gpui::{Context, Div, Entity, Window, div};
use tartarust_ipc::Request;

use self::dialog::TransferDialog;
use self::inline_edit::{EditedField, InlineEdit};
use crate::elements::{
    Button, PopupLayer, ViewCallback, column, dismiss_layer, floating, mono_note, row,
    screen_frame, spacer, switch_row,
};
use crate::model::{AppState, ProfileSummary, adjust_index_after_remove, unique_name};
use crate::store;
use crate::theme::scaled;

pub struct Profiles {
    store: Entity<AppState>,
    open_menu_index: Option<usize>,
    inline_edit: Option<InlineEdit>,
    dialog: Option<Entity<TransferDialog>>,
    transfer_note: Option<String>,
}

impl Profiles {
    pub fn new(store: Entity<AppState>, _window: &mut Window, context: &mut Context<Self>) -> Self {
        context
            .observe(&store, |_, _, context| context.notify())
            .detach();
        Self {
            store,
            open_menu_index: None,
            inline_edit: None,
            dialog: None,
            transfer_note: None,
        }
    }

    fn close_menu(&mut self, context: &mut Context<Self>) {
        self.open_menu_index = None;
        context.notify();
    }

    fn toggle_menu(&mut self, index: usize, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        self.open_menu_index = (self.open_menu_index != Some(index)).then_some(index);
        context.notify();
    }

    fn set_auto_switch(&mut self, enabled: bool, context: &mut Context<Self>) {
        self.store.update(context, |state, context| {
            if let Some(status) = state.status.as_mut() {
                status.auto_switch = enabled;
            }
            context.notify();
        });
        store::submit(&self.store, Request::SetAutoSwitch { enabled }, context);
    }

    fn add_profile(&mut self, base_name: &str, context: &mut Context<Self>) -> String {
        self.commit_inline_edit(context);
        self.close_menu(context);
        self.store.update(context, |state, context| {
            let name = unique_name(base_name, |name| state.has_profile_named(name));
            state.profiles.push(ProfileSummary {
                name: name.clone(),
                linked_app: None,
            });
            context.notify();
            name
        })
    }

    fn create_profile(&mut self, _window: &mut Window, context: &mut Context<Self>) {
        let name = self.add_profile("New Profile", context);
        store::submit(&self.store, Request::CreateProfile { name }, context);
    }

    /// The app link stays with the original, because two profiles for one app would make
    /// auto-switching ambiguous.
    fn duplicate_profile(&mut self, source_name: String, context: &mut Context<Self>) {
        let new_name = self.add_profile(&format!("{source_name} (copy)"), context);
        let request = Request::DuplicateProfile {
            source_name,
            new_name,
        };
        store::submit(&self.store, request, context);
    }

    fn delete_profile(&mut self, index: usize, context: &mut Context<Self>) {
        self.close_menu(context);
        let deleted_name = self.store.update(context, |state, context| {
            if state.profiles.len() <= 1 || index >= state.profiles.len() {
                return None;
            }

            let deleted = state.profiles.remove(index);
            let remaining = state.profiles.len();
            adjust_index_after_remove(&mut state.active_profile, index, remaining);
            context.notify();
            Some(deleted.name)
        });
        if let Some(name) = deleted_name {
            store::submit(&self.store, Request::DeleteProfile { name }, context);
        }
    }

    fn activate_profile(&mut self, name: String, context: &mut Context<Self>) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        store::switch_profile(&self.store, name, context);
    }

    fn set_default_profile(&mut self, name: String, context: &mut Context<Self>) {
        self.close_menu(context);
        store::submit(&self.store, Request::SetDefaultProfile { name }, context);
    }

    fn rename_profile(&mut self, index: usize, new_name: String, context: &mut Context<Self>) {
        let current_name = self.store.update(context, |state, context| {
            let is_active = index == state.active_profile;
            let profile = state.profiles.get_mut(index)?;
            let current_name = std::mem::replace(&mut profile.name, new_name.clone());
            if is_active {
                state.profile.name = new_name.clone();
            }

            // The daemon renames these along with the profile.
            if let Some(status) = state.status.as_mut() {
                for name in [&mut status.default_profile, &mut status.active_profile] {
                    if *name == current_name {
                        *name = new_name.clone();
                    }
                }
            }
            context.notify();
            Some(current_name)
        });
        if let Some(current_name) = current_name {
            let request = Request::RenameProfile {
                current_name,
                new_name,
            };
            store::submit(&self.store, request, context);
        }
    }

    fn link_app(&mut self, index: usize, linked_app: Option<String>, context: &mut Context<Self>) {
        let name = self.store.update(context, |state, context| {
            let profile = state.profiles.get_mut(index)?;
            profile.linked_app = linked_app.clone();
            context.notify();
            Some(profile.name.clone())
        });
        if let Some(name) = name {
            let request = Request::SetProfileLinkedApp { name, linked_app };
            store::submit(&self.store, request, context);
        }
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
                self.rename_profile(edit.index, new_name, context);
            }
            (EditedField::Name, None) => {}
            (EditedField::LinkedApp, linked_app) => {
                self.link_app(edit.index, linked_app, context);
            }
        }
    }

    fn open_inline_edit(
        &mut self,
        field: EditedField,
        index: usize,
        window: &mut Window,
        context: &mut Context<Self>,
    ) {
        self.commit_inline_edit(context);
        self.close_menu(context);
        let Some(profile) = self.store.read(context).profiles.get(index) else {
            return;
        };
        let original = match field {
            EditedField::Name => Some(profile.name.clone()),
            EditedField::LinkedApp => profile.linked_app.clone(),
        };
        self.inline_edit = Some(InlineEdit::open(field, index, original, window, context));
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

    fn open_export(&mut self, name: String, window: &mut Window, context: &mut Context<Self>) {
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
            .gap(scaled(14.))
            .min_h(scaled(44.))
            .px(scaled(4.))
            .child(
                switch_row(
                    "profiles-auto-switch",
                    "Auto-switch by focused app",
                    state.auto_switch(),
                    context.listener(|profiles, enabled: &bool, _, context| {
                        profiles.set_auto_switch(*enabled, context);
                    }),
                )
                .flex_none(),
            )
            .when(state.offline, |toolbar| {
                toolbar.child(mono_note("Daemon offline — last-known state shown."))
            })
            .children(self.transfer_note.clone().map(mono_note))
            .child(spacer())
            .when(!state.offline, |toolbar| {
                toolbar.child(
                    Button::ghost("profiles-import", "Import…")
                        .on_click(context.callback(Self::open_import)),
                )
            })
            .child(
                Button::primary("profiles-new", "New profile")
                    .on_click(context.callback(Self::create_profile)),
            )
    }
}

impl Render for Profiles {
    fn render(&mut self, _window: &mut Window, context: &mut Context<Self>) -> impl IntoElement {
        let profile_count = self.store.read(context).profiles.len();
        let list = column()
            .id("profile-list")
            .gap(scaled(8.))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children((0..profile_count).filter_map(|index| self.profile_row(index, context)));

        screen_frame(
            "Per-profile key bindings, calibration, and lighting. A profile activates \
             automatically when its linked application comes into focus.",
        )
        .child(self.toolbar(context))
        .child(div().h(scaled(14.)).flex_none())
        .child(list)
        .when(self.open_menu_index.is_some(), |screen| {
            screen.child(floating(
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
