use gpui::prelude::*;
use gpui::{App, Context, Entity, Subscription, Window};
use gpui_component::input::{InputEvent, InputState};

use tartarust_ipc::ProfileName;

use super::Profiles;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EditedField {
    Name,
    LinkedApp,
}

pub struct InlineEdit {
    pub field: EditedField,
    pub profile: ProfileName,
    pub original: Option<String>,
    pub input: Entity<InputState>,
    /// Ends with the edit, so a field that was already replaced cannot commit.
    _commit: Subscription,
}

impl InlineEdit {
    pub fn open(
        field: EditedField,
        profile: ProfileName,
        original: Option<String>,
        window: &mut Window,
        context: &mut Context<Profiles>,
    ) -> Self {
        let placeholder = match field {
            EditedField::Name => "",
            EditedField::LinkedApp => "app id / window class, e.g. cs2.exe",
        };
        let input = context.new(|context| {
            InputState::new(window, context)
                .placeholder(placeholder)
                .default_value(original.clone().unwrap_or_default())
        });
        let commit = context.subscribe(&input, |profiles, _, event: &InputEvent, context| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                profiles.commit_inline_edit(context);
            }
        });
        input.update(context, |input, context| input.focus(window, context));

        Self {
            field,
            profile,
            original,
            input,
            _commit: commit,
        }
    }

    pub fn text(&self, app_context: &App) -> String {
        self.input.read(app_context).value().trim().to_string()
    }
}
