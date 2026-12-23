use crate::model::BindAction;

/// Which editor the inspector shows. Kept apart from the bind itself, so that choosing
/// another kind changes nothing until a value is picked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BindKind {
    Keyboard,
    Mouse,
    Macro,
    Launch,
    Profile,
    Hypershift,
    Disable,
}

impl BindKind {
    pub const ALL: [BindKind; 7] = [
        BindKind::Keyboard,
        BindKind::Mouse,
        BindKind::Macro,
        BindKind::Launch,
        BindKind::Profile,
        BindKind::Hypershift,
        BindKind::Disable,
    ];

    pub fn from_bind(action: Option<&BindAction>) -> BindKind {
        match action {
            None | Some(BindAction::Key { .. } | BindAction::Passthrough) => BindKind::Keyboard,
            Some(BindAction::MouseButton { .. }) => BindKind::Mouse,
            Some(BindAction::Macro { .. }) => BindKind::Macro,
            Some(BindAction::LaunchProgram { .. }) => BindKind::Launch,
            Some(BindAction::SwitchProfile { .. }) => BindKind::Profile,
            Some(BindAction::Hypershift) => BindKind::Hypershift,
            Some(BindAction::Disable) => BindKind::Disable,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            BindKind::Keyboard => "Keyboard",
            BindKind::Mouse => "Mouse",
            BindKind::Macro => "Macro",
            BindKind::Launch => "Launch",
            BindKind::Profile => "Switch Profile",
            BindKind::Hypershift => "Hypershift",
            BindKind::Disable => "Disable",
        }
    }

    pub fn value_label(self) -> &'static str {
        match self {
            BindKind::Keyboard => "Keys (chord)",
            BindKind::Mouse => "Mouse button",
            BindKind::Macro => "Macro",
            BindKind::Launch => "Command",
            BindKind::Profile => "Profile",
            BindKind::Hypershift => "Hypershift",
            BindKind::Disable => "Disabled",
        }
    }

    /// The whole bind, for kinds that need no value.
    pub fn complete_action(self) -> Option<BindAction> {
        match self {
            BindKind::Hypershift => Some(BindAction::Hypershift),
            BindKind::Disable => Some(BindAction::Disable),
            BindKind::Keyboard
            | BindKind::Mouse
            | BindKind::Macro
            | BindKind::Launch
            | BindKind::Profile => None,
        }
    }
}
