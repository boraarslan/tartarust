use tartarust_ipc::Profile;

use super::{AppState, DeviceInfo, Effect, Layer, LightingState, Macro, MacroStep, ProfileSummary};

pub fn mock_state() -> AppState {
    let mut profile = Profile::new("default");
    profile.lighting = LightingState {
        effect: Effect::Spectrum,
        brightness: 191,
    };

    let macros = vec![
        mock_macro(
            "Reload + Aim",
            [
                press("KEY_R"),
                delay(40),
                release("KEY_R"),
                delay(120),
                press("BTN_RIGHT"),
            ],
        ),
        mock_macro(
            "Build Wall",
            [
                press("KEY_Q"),
                delay(20),
                release("KEY_Q"),
                press("BTN_LEFT"),
                delay(20),
                release("BTN_LEFT"),
            ],
        ),
        mock_macro("Spam F", [press("KEY_F"), delay(30), release("KEY_F")]),
    ];

    let profiles = [
        ("default", None),
        ("test", Some("cs2.exe")),
        ("MMO Grind", Some("wow.exe")),
        ("Desktop", None),
    ]
    .map(|(name, linked_app)| ProfileSummary {
        name: name.into(),
        linked_app: linked_app.map(Into::into),
    })
    .into();

    AppState {
        offline: true,
        status: None,
        start_failure: None,
        device: DeviceInfo {
            firmware: Some("1.05".into()),
            serial: Some("PM2148E000000".into()),
            connected: false,
        },
        profiles,
        active_profile: 0,
        profile,
        macros_loaded: macros.iter().map(|listed| listed.name.clone()).collect(),
        macros,
        edit_layer: Layer::Base,
        selected_key: None,
        selected_macro: 0,
        switching: false,
        switch_generation: 0,
        unsaved: false,
    }
}

fn mock_macro(name: &str, steps: impl Into<Vec<MacroStep>>) -> Macro {
    Macro {
        name: name.into(),
        steps: steps.into(),
    }
}

fn press(key_name: &str) -> MacroStep {
    MacroStep::Press {
        key_name: key_name.into(),
    }
}

fn release(key_name: &str) -> MacroStep {
    MacroStep::Release {
        key_name: key_name.into(),
    }
}

fn delay(milliseconds: u64) -> MacroStep {
    MacroStep::Delay { milliseconds }
}
