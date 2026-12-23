use tartarust_ipc::{
    Config, DaemonState, Effect, FocusState, KeypadPresence, KeypadState, LightingState, Macro,
    MacroStep, NagaPresence, NagaState, Profile, Settings,
};

/// For the screenshot harness.
pub fn sample_state() -> DaemonState {
    let mut config = Config::default_single();
    let linked_apps = [
        ("default", None),
        ("test", Some("cs2.exe")),
        ("MMO Grind", Some("wow.exe")),
        ("Desktop", None),
    ];
    for (name, linked_app) in linked_apps {
        let profile = Profile {
            linked_app: linked_app.map(Into::into),
            lighting: LightingState {
                effect: Effect::Spectrum,
                brightness: 191,
            },
            ..Profile::default()
        };
        config.tartarus.profiles.insert(name.into(), profile);
    }

    let macros = [
        (
            "Reload + Aim",
            vec![
                press("KEY_R"),
                delay(40),
                release("KEY_R"),
                delay(120),
                press("BTN_RIGHT"),
            ],
        ),
        (
            "Build Wall",
            vec![
                press("KEY_Q"),
                delay(20),
                release("KEY_Q"),
                press("BTN_LEFT"),
                delay(20),
                release("BTN_LEFT"),
            ],
        ),
        ("Spam F", vec![press("KEY_F"), delay(30), release("KEY_F")]),
    ];
    for (name, steps) in macros {
        config.macros.insert(name.into(), Macro { steps });
    }

    DaemonState {
        settings: Settings::Loaded(Box::new(config)),
        unsaved: false,
        active_profile: "default".into(),
        focus: FocusState::default(),
        keypad: KeypadState {
            presence: KeypadPresence::Attached,
            firmware: Some("v1.02".into()),
            serial: Some("PM2148E000000".into()),
            has_pressure: true,
        },
        naga: NagaState {
            active_profile: "default".into(),
            presence: NagaPresence::Absent,
            mouse: None,
            waiting: Vec::new(),
        },
        dock: None,
        problems: Vec::new(),
    }
}

fn press(name: &str) -> MacroStep {
    MacroStep::Press {
        key: name.parse().expect("a key"),
    }
}

fn release(name: &str) -> MacroStep {
    MacroStep::Release {
        key: name.parse().expect("a key"),
    }
}

fn delay(milliseconds: u64) -> MacroStep {
    MacroStep::Delay { milliseconds }
}
