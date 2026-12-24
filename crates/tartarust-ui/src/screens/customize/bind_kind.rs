use tartarust_ipc::{DeviceAction, ScrollMode};

use crate::model::BindAction;

/// Which editor the inspector shows. Kept apart from the bind itself, so that choosing
/// another kind changes nothing until a value is picked.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BindKind {
    Keyboard,
    Mouse,
    Device,
    Macro,
    Launch,
    Profile,
    Hypershift,
    Disable,
}

/// What a key can do to the wheel of the Naga.
pub const WHEEL_ACTIONS: [DeviceAction; 4] = [
    DeviceAction::NextScrollMode,
    DeviceAction::SetScrollMode {
        mode: ScrollMode::Tactile,
    },
    DeviceAction::SetScrollMode {
        mode: ScrollMode::FreeSpin,
    },
    DeviceAction::SetScrollMode {
        mode: ScrollMode::PrecisionTactile,
    },
];
/// And to its DPI, until it sleeps.
pub const DPI_ACTIONS: [DeviceAction; 3] = [
    DeviceAction::NextDpiStage,
    DeviceAction::DpiStageUp,
    DeviceAction::DpiStageDown,
];

impl BindKind {
    pub const ALL: [BindKind; 8] = [
        BindKind::Keyboard,
        BindKind::Mouse,
        BindKind::Device,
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
            Some(BindAction::Device(_)) => BindKind::Device,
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
            BindKind::Device => "Device",
            BindKind::Macro => "Macro",
            BindKind::Launch => "Launch",
            BindKind::Profile => "Switch Profile",
            BindKind::Hypershift => "Hypershift",
            BindKind::Disable => "Disable",
        }
    }

    /// The whole bind, for kinds that need no value.
    pub fn complete_action(self) -> Option<BindAction> {
        match self {
            BindKind::Hypershift => Some(BindAction::Hypershift),
            BindKind::Disable => Some(BindAction::Disable),
            BindKind::Keyboard
            | BindKind::Mouse
            | BindKind::Device
            | BindKind::Macro
            | BindKind::Launch
            | BindKind::Profile => None,
        }
    }
}
