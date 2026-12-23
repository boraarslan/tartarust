mod calibration;
mod customize;
mod gallery;
mod lighting;
mod macros;
mod profiles;

use std::str::FromStr;

use gpui::{AnyView, App, AppContext, Entity, Window};

use crate::model::AppState;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Screen {
    Customize,
    Lighting,
    Calibration,
    Macros,
    Profiles,
    /// Shows every shared element at once. Only reachable through `TARTARUST_SCREEN`.
    Gallery,
}

impl Screen {
    pub const TABS: [Screen; 5] = [
        Screen::Customize,
        Screen::Lighting,
        Screen::Calibration,
        Screen::Macros,
        Screen::Profiles,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Screen::Customize => "Customize",
            Screen::Lighting => "Lighting",
            Screen::Calibration => "Calibration",
            Screen::Macros => "Macros",
            Screen::Profiles => "Profiles",
            Screen::Gallery => "Gallery",
        }
    }

    pub fn create_view(
        self,
        store: Entity<AppState>,
        window: &mut Window,
        app_context: &mut App,
    ) -> AnyView {
        match self {
            Screen::Customize => app_context
                .new(|context| customize::Customize::new(store, window, context))
                .into(),
            Screen::Lighting => app_context
                .new(|context| lighting::Lighting::new(store, window, context))
                .into(),
            Screen::Calibration => app_context
                .new(|context| calibration::Calibration::new(store, window, context))
                .into(),
            Screen::Macros => app_context
                .new(|context| macros::Macros::new(store, window, context))
                .into(),
            Screen::Profiles => app_context
                .new(|context| profiles::Profiles::new(store, window, context))
                .into(),
            Screen::Gallery => app_context
                .new(|context| gallery::Gallery::new(window, context))
                .into(),
        }
    }
}

pub struct UnknownScreen;

impl FromStr for Screen {
    type Err = UnknownScreen;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name {
            "customize" => Ok(Screen::Customize),
            "lighting" => Ok(Screen::Lighting),
            "calibration" => Ok(Screen::Calibration),
            "macros" => Ok(Screen::Macros),
            "profiles" => Ok(Screen::Profiles),
            "gallery" => Ok(Screen::Gallery),
            _ => Err(UnknownScreen),
        }
    }
}
