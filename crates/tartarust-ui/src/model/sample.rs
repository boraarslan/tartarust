use std::collections::BTreeSet;

use tartarust_ipc::{
    Config, DaemonState, DockState, Effect, FocusState, KeypadPresence, KeypadState, LiftOff,
    LiveLight, MouseLink, MouseProduct, MouseState, NagaPresence, NagaState, PairedMouse, Pairing,
    ScrollMode, Settings, SidePlate, StoredSetting,
};

/// For the screenshot harness.
pub fn sample_state() -> DaemonState {
    let config = Config::from_toml(include_str!("sample.toml")).expect("a valid config");
    let mouse = MouseState {
        firmware: Some("v1.00".into()),
        battery_percent: Some(100),
        is_charging: false,
        side_plate: Some(SidePlate::Twelve),
        dpi: Some(800),
        stored: vec![
            StoredSetting::DpiStages {
                active: 1,
                stages: vec![800, 1600],
            },
            StoredSetting::PollingRate { hertz: 1000 },
            StoredSetting::ScrollMode {
                mode: ScrollMode::Tactile,
            },
            StoredSetting::ScrollAcceleration { enabled: false },
            StoredSetting::SmartReel { enabled: false },
            StoredSetting::SleepAfter { seconds: 300 },
            StoredSetting::LowBattery { percent: 5 },
            StoredSetting::LiftOff {
                distance: LiftOff::Medium,
            },
        ],
        stored_light: LiveLight {
            effect: Some(Effect::default()),
            brightness: Some(0),
        },
    };
    let paired = PairedMouse {
        product: MouseProduct::NAGA_V3_PRO,
        is_linked: true,
    };

    DaemonState {
        settings: Settings::Loaded(Box::new(config)),
        unsaved: BTreeSet::new(),
        active_profile: "Shooter".into(),
        focus: FocusState::Watching {
            last_window: Some("cs2".into()),
        },
        keypad: KeypadState {
            presence: KeypadPresence::Attached,
            firmware: Some("v1.02".into()),
            serial: Some("PM2148E000000".into()),
            has_pressure: true,
        },
        naga: NagaState {
            active_profile: "Default".into(),
            presence: NagaPresence::Online {
                link: MouseLink::Dock,
            },
            mouse: Some(mouse),
            waiting: Vec::new(),
        },
        dock: Some(DockState {
            firmware: Some("v2.02".into()),
            slots: vec![Some(paired), None],
            pairing: Pairing::Idle,
            stored_light: LiveLight {
                effect: Some(Effect::default()),
                brightness: Some(255),
            },
        }),
        problems: Vec::new(),
    }
}
