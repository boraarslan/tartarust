//! Newline-delimited JSON over a Unix domain socket.
//!
//! A client sends [`Greeting::Hello`] first and gets a [`GreetingReply`]. After that every [`Request`]
//! ends with [`ServerMessage::Done`] or [`ServerMessage::Refused`], in the order of the requests. After
//! [`Request::Subscribe`] the whole [`DaemonState`] also arrives on its own after every change, and
//! always before the reply to the request that caused it.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub mod bundle;
pub mod client;
pub mod config;
pub mod edit;
mod key;
pub mod model;
pub mod names;
pub mod service;

pub use config::{
    Config, DEFAULT_ACTUATION_POINT, DEFAULT_RELEASE_POINT, KeyActuation, LiveLight, SecondStep,
    UnsavedPart,
};
pub use edit::{Edit, LiveLightTarget, ProfileChange, Refusal};
pub use evdev::KeyCode;
pub use key::{OutputKey, UnknownKey};
pub use model::{
    BindAction, DeviceAction, Effect, EffectSpeed, Layer, LightingState, Macro, MacroStep, Profile,
    Rgb, ThumbAxisMode, WaveDirection,
};
pub use names::{MacroName, ProfileName, WindowClass};
pub use tartarust_protocol::control::{
    ControlId, GridKey, NagaControl, RemappedDevice, ThumbDirection,
};
pub use tartarust_protocol::dock::{MouseProduct, PairedMouse};
pub use tartarust_protocol::naga::SidePlate;
pub use tartarust_protocol::stored::{
    DPI_RANGE, LANDING_STEPS, LIFT_STEPS, LOW_BATTERY_PERCENT, LiftOff, MAX_DPI_STAGES,
    POLLING_RATES, SLEEP_SECONDS, ScrollMode, StoredSetting,
};

/// The version and the commit it was built from.
pub const BUILD_VERSION: &str = env!("TARTARUST_BUILD_VERSION");

/// Raise it with every change to a message. `samples/` has the messages of this number.
pub const PROTOCOL_VERSION: u32 = 14;

/// Daemons from this number on keep unsaved edits over a restart.
const KEEPS_EDITS_SINCE: u32 = 10;

/// What the desktop calls the window of the UI.
pub const UI_WINDOW_CLASS: &str = "tartarust-ui";

pub const MAX_LINE_BYTES: usize = 1024 * 1024;

/// The daemon and every client have to find the socket through this. Only the user can enter the
/// directory it is in.
pub fn socket_path() -> io::Result<PathBuf> {
    let variable = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    if let Some(path) = variable("TARTARUST_SOCKET") {
        return Ok(path.into());
    }
    match variable("XDG_RUNTIME_DIR") {
        Some(directory) => Ok(PathBuf::from(directory).join("tartarust.sock")),
        None => Err(io::Error::new(
            io::ErrorKind::NotFound,
            "XDG_RUNTIME_DIR is not set",
        )),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Greeting {
    Hello { protocol: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GreetingReply {
    Welcome {
        protocol: u32,
        build: String,
    },
    /// The daemon closes the connection after this.
    VersionMismatch {
        protocol: u32,
        build: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    /// Sends the state now and after every change, until the connection ends.
    Subscribe,
    /// Sends [`ServerMessage::Pressure`] while the pressure of the grid keys changes.
    WatchPressure {
        enabled: bool,
    },
    GetState,
    GetKeyDelays,
    SelectProfile {
        device: RemappedDevice,
        profile: ProfileName,
    },
    Edit(Edit),
    /// Done as soon as the dock searches. [`DockState::pairing`] tells how it goes on.
    PairMouse,
    UnpairMouse {
        mouse: MouseProduct,
    },
    /// Changes what the mouse keeps itself. Waits for [`Request::Save`].
    SetStored(StoredSetting),
    /// Counted from 1. The mouse uses it until it sleeps.
    SelectDpiStage {
        stage: u8,
    },
    /// Writes the config file, and after that the waiting settings into the mouse.
    Save,
    /// Goes back to the last saved config and drops the waiting settings.
    Discard,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ServerMessage {
    State(Box<DaemonState>),
    /// Counted like [`GridKey::index`]: 0 is released, 255 fully pressed.
    Pressure {
        pressures: Vec<u8>,
    },
    KeyDelays(KeyDelays),
    Done,
    Refused {
        refusal: Refusal,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DaemonState {
    pub settings: Settings,
    /// What differs from the config file or waits to be written into the mouse.
    pub unsaved: BTreeSet<UnsavedPart>,
    /// Of the keypad.
    pub active_profile: ProfileName,
    pub focus: FocusState,
    pub keypad: KeypadState,
    pub naga: NagaState,
    /// `None` while no dock is plugged in.
    pub dock: Option<DockState>,
    pub problems: Vec<Problem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Settings {
    Loaded(Box<Config>),
    /// The file is broken. The daemon does not touch it, refuses every edit and leaves the keypad alone.
    Invalid {
        line: Option<usize>,
        reason: String,
    },
}

/// Decides which linked profile is active.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FocusState {
    /// The desktop does not tell which window has the focus, so no profile follows it.
    #[default]
    Unavailable,
    Watching {
        /// `None` if no window has the focus. The window of the UI is left out.
        last_window: Option<WindowClass>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeypadState {
    pub presence: KeypadPresence,
    pub firmware: Option<String>,
    pub serial: Option<String>,
    /// The grid sends pressure and not only presses.
    pub has_pressure: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeypadPresence {
    #[default]
    Absent,
    /// The daemon takes the keypad over as soon as no key is held.
    KeyHeld,
    Attached,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NagaState {
    pub active_profile: ProfileName,
    pub presence: NagaPresence,
    /// What the mouse told when it was online last.
    pub mouse: Option<MouseState>,
    /// Settings for the mouse to store, at most one of each kind.
    pub waiting: Vec<WaitingSetting>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaitingSetting {
    pub setting: StoredSetting,
    /// Why the last save did not write it.
    pub failure: Option<StoreFailure>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StoreFailure {
    /// The mouse was asleep, switched off or out of reach.
    NotOnline,
    /// The mouse does not take this value, or not over this connection.
    Refused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum NagaPresence {
    /// Nothing is plugged in through which the mouse could be reached.
    #[default]
    Absent,
    /// It sleeps, is switched off or out of reach.
    Asleep,
    Online {
        link: MouseLink,
    },
}

impl NagaPresence {
    /// Those that the mouse takes now. One that is not online uses the dock next if there is one.
    pub fn polling_rates(self, has_dock: bool) -> &'static [u16] {
        match self {
            NagaPresence::Online { link } => link.polling_rates(),
            NagaPresence::Asleep | NagaPresence::Absent if has_dock => {
                MouseLink::Dock.polling_rates()
            }
            NagaPresence::Asleep | NagaPresence::Absent => MouseLink::Dongle.polling_rates(),
        }
    }
}

/// In percent. The desktop tells the user once of each one that the battery of the mouse falls to. The
/// mouse has a level of its own for its light.
pub const LOW_BATTERY_LEVELS: [u8; 3] = [25, 10, 5];

/// Through what the computer reaches the mouse. The first one is used if there are several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseLink {
    Cable,
    Dongle,
    Dock,
}

impl MouseLink {
    pub fn polling_rates(self) -> &'static [u16] {
        match self {
            // The mouse refuses to tell it there, so nobody could check what it has.
            MouseLink::Cable => &[],
            // Up to 1000 Hz. The dock has a transceiver for the higher ones.
            MouseLink::Dongle => &POLLING_RATES[..4],
            MouseLink::Dock => &POLLING_RATES,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MouseState {
    pub firmware: Option<String>,
    pub battery_percent: Option<u8>,
    pub is_charging: bool,
    pub side_plate: Option<SidePlate>,
    /// The one in use, which can be another than the stored one.
    pub dpi: Option<u16>,
    /// What it keeps itself. Without what it does not tell over this connection.
    pub stored: Vec<StoredSetting>,
    /// What shows where the settings give no light.
    pub stored_light: LiveLight,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DockState {
    pub firmware: Option<String>,
    /// One entry for each mouse that the dock can remember.
    pub slots: Vec<Option<PairedMouse>>,
    pub pairing: Pairing,
    /// What shows where the settings give no light.
    pub stored_light: LiveLight,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Pairing {
    #[default]
    Idle,
    Searching,
    Connecting {
        mouse: MouseProduct,
    },
    Paired {
        mouse: MouseProduct,
    },
    /// No mouse in pairing mode was in reach.
    NotFound,
    /// The dock has found a mouse, but did not get it.
    Failed {
        mouse: MouseProduct,
    },
}

/// Something that does not work and that the user can do something about.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "problem", rename_all = "snake_case")]
pub enum Problem {
    NoVirtualKeyboard {
        reason: String,
    },
    KeypadUnusable {
        reason: String,
    },
    DockUnusable {
        reason: String,
    },
    /// The mouse is connected through this link, but the daemon cannot use it.
    MouseUnusable {
        link: MouseLink,
        reason: String,
    },
    /// Its light and its settings work, but no key of the side plate and no special button.
    MouseButtonsUnusable {
        reason: String,
    },
    /// Analog mode is on, but the keypad does not stay in the mode it needs.
    NoPressure,
    ProgramNotFound {
        name: String,
    },
    /// While something is unsaved. A save would replace what the user wrote.
    ConfigEditedByHand,
    /// The config file had changed when the daemon started with unsaved edits. Shows until the next
    /// save.
    EditsSetAside {
        /// The file they are in.
        copy: String,
    },
}

impl std::fmt::Display for Problem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::NoVirtualKeyboard { reason } => write!(
                formatter,
                "cannot create the virtual keyboard: {reason}. Run scripts/install-udev.sh"
            ),
            Problem::KeypadUnusable { reason } => {
                write!(formatter, "cannot use the keypad: {reason}")
            }
            Problem::DockUnusable { reason } => write!(formatter, "cannot use the dock: {reason}"),
            Problem::MouseUnusable { link, reason } => {
                let link = match link {
                    MouseLink::Cable => "cable",
                    MouseLink::Dongle => "dongle",
                    MouseLink::Dock => "dock",
                };
                write!(formatter, "cannot use the mouse over its {link}: {reason}")
            }
            Problem::MouseButtonsUnusable { reason } => {
                write!(formatter, "cannot bind the buttons of the mouse: {reason}")
            }
            Problem::NoPressure => formatter.write_str(
                "the keypad does not stay in analog mode, so its grid works without pressure",
            ),
            Problem::ProgramNotFound { name } => {
                write!(formatter, "the program “{name}” was not found")
            }
            Problem::ConfigEditedByHand => formatter.write_str(
                "the config file was changed by hand: restart the daemon to use it, or save to replace it",
            ),
            Problem::EditsSetAside { copy } => write!(
                formatter,
                "the config file was changed, so the unsaved edits are only in {copy}"
            ),
        }
    }
}

/// How long keys took from being read to being written to the virtual keyboard, since the daemon
/// started. The median and the percentile are upper bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyDelays {
    pub measured_keys: u64,
    pub median_microseconds: u64,
    pub percentile_99_microseconds: u64,
    pub slowest_microseconds: u64,
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_the_dock_takes_more_than_1000_hertz() {
        let highest =
            |presence: NagaPresence, has_dock| presence.polling_rates(has_dock).last().copied();
        let online = |link| NagaPresence::Online { link };
        assert_eq!(highest(online(MouseLink::Dock), true), Some(8000));
        assert_eq!(highest(online(MouseLink::Dongle), true), Some(1000));
        assert_eq!(highest(online(MouseLink::Cable), true), None);
        assert_eq!(highest(NagaPresence::Asleep, true), Some(8000));
        assert_eq!(highest(NagaPresence::Asleep, false), Some(1000));
    }

    use super::*;
    use crate::config::{InputMode, NagaConfig, TartarusConfig};
    use crate::model::NagaProfile;
    use serde::de::value::{MapDeserializer, StrDeserializer};
    use serde::de::{self, DeserializeOwned};
    use std::collections::BTreeMap;
    use std::fmt::{self, Debug};

    /// Writes the messages one per line and checks that they read back.
    fn render<Message>(messages: impl IntoIterator<Item = Message>) -> String
    where
        Message: Serialize + DeserializeOwned + PartialEq + Debug,
    {
        messages
            .into_iter()
            .map(|message| {
                let line = serde_json::to_string(&message).unwrap();
                assert!(!line.contains('\n'), "a newline ends a message: {line}");
                assert_eq!(serde_json::from_str::<Message>(&line).unwrap(), message);
                line + "\n"
            })
            .collect()
    }

    /// Keeps the names that serde lists when it does not know a variant.
    #[derive(Debug)]
    struct KnownVariants(&'static [&'static str]);

    impl fmt::Display for KnownVariants {
        fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "{:?}", self.0)
        }
    }

    impl std::error::Error for KnownVariants {}

    impl de::Error for KnownVariants {
        fn custom<Message: fmt::Display>(message: Message) -> Self {
            panic!("another error came first: {message}")
        }

        fn unknown_variant(_: &str, expected: &'static [&'static str]) -> Self {
            KnownVariants(expected)
        }
    }

    /// Finds the variants without a sample. `tag` is the field that names the variant, or `None` if a
    /// variant is only a text.
    fn missing_variants<Message: DeserializeOwned + Debug>(
        tag: Option<&'static str>,
        samples: &str,
    ) -> Vec<String> {
        let outcome = match tag {
            Some(tag) => Message::deserialize(MapDeserializer::new([(tag, "?")].into_iter())),
            None => Message::deserialize(StrDeserializer::new("?")),
        };
        let KnownVariants(names) = outcome.expect_err("no variant has this name");
        let written = |name: &&str| match tag {
            Some(tag) => format!(r#""{tag}":"{name}""#),
            None => format!(r#""{name}""#),
        };
        let has_sample = |text: &String| {
            let mut rests = samples.split(text).skip(1);
            // With a colon after it, the text is the name of a field.
            rests.any(|rest| !rest.starts_with(':'))
        };
        let written = names.iter().map(written);
        written.filter(|text| !has_sample(text)).collect()
    }

    /// Everything that a config can hold.
    fn full_config() -> Config {
        let binds = |device| {
            let controls = ControlId::all_of(device);
            BTreeMap::from_iter(controls.map(|control| (control, BindAction::Disable)))
        };
        let light = LiveLight {
            effect: Some(Effect::default()),
            brightness: Some(9),
        };
        let name = ProfileName::from("game");
        let keypad = Profile {
            linked_app: Some("cs2".into()),
            base: binds(RemappedDevice::Tartarus),
            hypershift: binds(RemappedDevice::Tartarus),
            ..Profile::default()
        };
        let naga = NagaProfile {
            linked_app: Some("cs2".into()),
            base: binds(RemappedDevice::Naga),
            hypershift: binds(RemappedDevice::Naga),
            lighting: light.clone(),
        };
        let click = Macro {
            steps: vec![MacroStep::Delay { milliseconds: 5 }],
        };
        Config {
            tartarus: TartarusConfig {
                input_mode: InputMode::Analog,
                default_profile: name.clone(),
                profiles: BTreeMap::from([(name.clone(), keypad)]),
            },
            naga: NagaConfig {
                default_profile: name.clone(),
                profiles: BTreeMap::from([(name, naga)]),
            },
            dock: light,
            macros: BTreeMap::from([("click".into(), click)]),
            ..Config::default_single()
        }
    }

    fn edits() -> Vec<Edit> {
        let profile = ProfileName::from("game");
        let name = MacroName::from("hi");
        let steps = vec![
            MacroStep::Press {
                key: KeyCode::KEY_H.into(),
            },
            MacroStep::Delay { milliseconds: 30 },
            MacroStep::Release {
                key: KeyCode::KEY_H.into(),
            },
        ];
        let deep_key = KeyActuation {
            actuation_point: 0x60,
            release_point: 0x50,
            second_step: Some(SecondStep {
                actuation_point: 0xC0,
                key: KeyCode::KEY_LEFTSHIFT.into(),
            }),
        };
        let keys = BTreeMap::from([(GridKey::at(5).unwrap(), deep_key)]);
        let color = Rgb::new(1, 2, 3);
        let mut edits = vec![
            Edit::ImportProfile {
                name: "new".into(),
                profile: Profile {
                    actuation: keys.clone(),
                    ..Profile::default()
                },
                macros: BTreeMap::from([(
                    name.clone(),
                    Macro {
                        steps: steps.clone(),
                    },
                )]),
                overwrite: false,
            },
            Edit::SetAutoSwitch { enabled: true },
            Edit::SetThumbAxisMode {
                profile: profile.clone(),
                mode: ThumbAxisMode::Four,
            },
            Edit::SetThumbAxisMode {
                profile: profile.clone(),
                mode: ThumbAxisMode::Eight,
            },
            Edit::SetBrightness {
                profile: profile.clone(),
                brightness: 200,
            },
            Edit::SetMacro {
                name: name.clone(),
                steps,
            },
            Edit::SetLiveEffect {
                target: LiveLightTarget::Dock,
                effect: None,
            },
            Edit::SetLiveEffect {
                target: LiveLightTarget::Naga {
                    profile: profile.clone(),
                },
                effect: Some(Effect::Static { color }),
            },
            Edit::SetLiveBrightness {
                target: LiveLightTarget::Dock,
                brightness: Some(9),
            },
            Edit::RenameMacro {
                name: name.clone(),
                new_name: "hello".into(),
            },
            Edit::DeleteMacro { name: name.clone() },
            Edit::SetBind {
                profile: profile.clone(),
                layer: Layer::Base,
                control: ControlId::ThumbButton,
                action: None,
            },
            Edit::SetActuation {
                profile: profile.clone(),
                keys,
            },
        ];
        let changes = [
            ProfileChange::Create {
                name: profile.clone(),
            },
            ProfileChange::Duplicate {
                source: profile.clone(),
                new_name: "copy".into(),
            },
            ProfileChange::Rename {
                name: profile.clone(),
                new_name: "play".into(),
            },
            ProfileChange::Delete {
                name: profile.clone(),
            },
            ProfileChange::LinkApp {
                name: profile.clone(),
                app: Some("cs2".into()),
            },
            ProfileChange::UseAtStart {
                name: profile.clone(),
            },
        ];
        edits.extend(changes.map(|change| Edit::Profile {
            device: RemappedDevice::Naga,
            change,
        }));
        let actions = [
            None,
            Some(BindAction::Key {
                keys: vec![KeyCode::KEY_LEFTCTRL.into(), KeyCode::KEY_C.into()],
            }),
            Some(BindAction::MouseButton {
                button: KeyCode::BTN_LEFT.into(),
            }),
            Some(BindAction::Macro { name }),
            Some(BindAction::SwitchProfile {
                name: profile.clone(),
            }),
            Some(BindAction::LaunchProgram {
                command: vec!["firefox".into(), "two words".into()],
            }),
            Some(BindAction::Device(DeviceAction::NextScrollMode)),
            Some(BindAction::Device(DeviceAction::SetScrollMode {
                mode: ScrollMode::FreeSpin,
            })),
            Some(BindAction::Device(DeviceAction::NextDpiStage)),
            Some(BindAction::Device(DeviceAction::DpiStageUp)),
            Some(BindAction::Device(DeviceAction::DpiStageDown)),
            Some(BindAction::Hypershift),
            Some(BindAction::Disable),
            Some(BindAction::Passthrough),
        ];
        edits.extend(actions.map(|action| Edit::SetBind {
            profile: profile.clone(),
            layer: Layer::Hypershift,
            control: ControlId::Thumb(ThumbDirection::UpLeft),
            action,
        }));
        let effects = [
            Effect::None,
            Effect::Static { color },
            Effect::Breathing {
                colors: vec![color, color],
                speed: EffectSpeed::SLOWEST,
            },
            Effect::default(),
            Effect::Spectrum {
                speed: EffectSpeed::FASTEST,
            },
            Effect::Wave {
                direction: WaveDirection::Left,
                speed: EffectSpeed::FASTEST,
            },
            Effect::Wave {
                direction: WaveDirection::Right,
                speed: EffectSpeed::default(),
            },
            Effect::Reactive { speed: 2, color },
            Effect::Starlight {
                speed: 1,
                colors: vec![],
            },
            Effect::Custom { frame: vec![color] },
        ];
        edits.extend(effects.map(|effect| Edit::SetEffect {
            profile: profile.clone(),
            effect,
        }));
        edits
    }

    fn stored_settings() -> Vec<StoredSetting> {
        let mode = |mode| StoredSetting::ScrollMode { mode };
        let lift_off = |distance| StoredSetting::LiftOff { distance };
        vec![
            StoredSetting::DpiStages {
                active: 1,
                stages: vec![800, 1600],
            },
            StoredSetting::PollingRate { hertz: 1000 },
            mode(ScrollMode::Tactile),
            mode(ScrollMode::FreeSpin),
            mode(ScrollMode::PrecisionTactile),
            StoredSetting::ScrollAcceleration { enabled: false },
            StoredSetting::SmartReel { enabled: true },
            StoredSetting::SleepAfter { seconds: 300 },
            StoredSetting::LowBattery { percent: 5 },
            lift_off(LiftOff::Low),
            lift_off(LiftOff::Medium),
            lift_off(LiftOff::High),
            lift_off(LiftOff::SEPARATE),
        ]
    }

    fn server_messages() -> Vec<ServerMessage> {
        let name = || ProfileName::from("x");
        let macro_name = || MacroName::from("x");
        let detail = String::from("why");
        let mouse = || "00e8".parse::<MouseProduct>().unwrap();
        let refusals = [
            Refusal::Malformed {
                detail: detail.clone(),
            },
            Refusal::SettingsInvalid,
            Refusal::EmptyName,
            Refusal::NoSuchProfile { name: name() },
            Refusal::ProfileExists { name: name() },
            Refusal::ActiveProfile { name: name() },
            Refusal::StartProfile { name: name() },
            Refusal::AppLinked {
                app: "cs2".into(),
                profile: name(),
            },
            Refusal::NoSuchMacro { name: macro_name() },
            Refusal::MacroExists { name: macro_name() },
            Refusal::MacroDiffers { name: macro_name() },
            Refusal::DelayTooLong {
                macro_name: macro_name(),
            },
            Refusal::BadEffect,
            Refusal::BadActuation {
                key: GridKey::at(9).unwrap(),
            },
            Refusal::NothingToLaunch,
            Refusal::ControlOfOtherDevice {
                control: ControlId::Naga(NagaControl::DpiUp),
            },
            Refusal::BadStoredSetting,
            Refusal::NoSuchDpiStage,
            Refusal::MouseNotOnline,
            Refusal::SettingsWait,
            Refusal::NoDock,
            Refusal::NoSuchMouse { mouse: mouse() },
            Refusal::DockFailed {
                detail: detail.clone(),
            },
            Refusal::SaveFailed {
                detail: detail.clone(),
            },
            Refusal::DaemonFailed,
        ];
        let dock = |pairing| {
            Some(DockState {
                firmware: Some("v2.02".into()),
                slots: vec![
                    Some(PairedMouse {
                        product: mouse(),
                        is_linked: true,
                    }),
                    None,
                ],
                pairing,
                stored_light: LiveLight {
                    effect: Some(Effect::default()),
                    brightness: Some(255),
                },
            })
        };
        let naga = NagaState {
            active_profile: "default".into(),
            presence: NagaPresence::Online {
                link: MouseLink::Dock,
            },
            mouse: Some(MouseState {
                firmware: Some("v1.00".into()),
                battery_percent: Some(87),
                is_charging: true,
                side_plate: Some(SidePlate::Twelve),
                dpi: Some(800),
                stored: stored_settings(),
                stored_light: LiveLight::default(),
            }),
            waiting: [
                None,
                Some(StoreFailure::NotOnline),
                Some(StoreFailure::Refused),
            ]
            .map(|failure| WaitingSetting {
                setting: StoredSetting::SleepAfter { seconds: 60 },
                failure,
            })
            .to_vec(),
        };
        let state = |settings, presence, dock, problems| {
            ServerMessage::State(Box::new(DaemonState {
                settings,
                unsaved: BTreeSet::from([
                    UnsavedPart::Keypad,
                    UnsavedPart::Naga,
                    UnsavedPart::MouseSettings,
                    UnsavedPart::Dock,
                    UnsavedPart::Macros,
                    UnsavedPart::General,
                ]),
                active_profile: "default".into(),
                focus: FocusState::Watching {
                    last_window: Some("game".into()),
                },
                keypad: KeypadState {
                    presence,
                    firmware: Some("v1.02".into()),
                    serial: None,
                    has_pressure: true,
                },
                naga: naga.clone(),
                dock,
                problems,
            }))
        };
        let mut messages = vec![
            state(
                Settings::Loaded(Box::new(full_config())),
                KeypadPresence::Attached,
                dock(Pairing::Idle),
                vec![
                    Problem::NoVirtualKeyboard {
                        reason: detail.clone(),
                    },
                    Problem::DockUnusable {
                        reason: detail.clone(),
                    },
                    Problem::MouseUnusable {
                        link: MouseLink::Cable,
                        reason: detail.clone(),
                    },
                    Problem::KeypadUnusable {
                        reason: detail.clone(),
                    },
                    Problem::MouseButtonsUnusable {
                        reason: detail.clone(),
                    },
                    Problem::NoPressure,
                    Problem::ProgramNotFound { name: "x".into() },
                    Problem::ConfigEditedByHand,
                    Problem::EditsSetAside { copy: "x".into() },
                ],
            ),
            state(
                Settings::Invalid {
                    line: Some(3),
                    reason: detail,
                },
                KeypadPresence::Absent,
                None,
                vec![],
            ),
            state(
                Settings::Loaded(Box::new(Config::default_single())),
                KeypadPresence::KeyHeld,
                dock(Pairing::Searching),
                vec![],
            ),
            ServerMessage::Pressure {
                pressures: vec![0, 255],
            },
            ServerMessage::KeyDelays(KeyDelays {
                measured_keys: 4,
                median_microseconds: 16,
                percentile_99_microseconds: 32,
                slowest_microseconds: 40,
            }),
            ServerMessage::Done,
        ];
        let pairings = [
            Pairing::Connecting { mouse: mouse() },
            Pairing::Paired { mouse: mouse() },
            Pairing::NotFound,
            Pairing::Failed { mouse: mouse() },
        ];
        let presences = [
            NagaPresence::Absent,
            NagaPresence::Asleep,
            NagaPresence::Online {
                link: MouseLink::Cable,
            },
            NagaPresence::Online {
                link: MouseLink::Dongle,
            },
        ];
        let side_plates = [
            None,
            Some(SidePlate::Two),
            Some(SidePlate::Six),
            Some(SidePlate::Twelve),
        ];
        messages.extend(pairings.into_iter().zip(presences).zip(side_plates).map(
            |((pairing, presence), side_plate)| {
                let settings = Settings::Loaded(Box::new(Config::default_single()));
                let mut message = state(settings, KeypadPresence::Absent, dock(pairing), vec![]);
                if let ServerMessage::State(state) = &mut message {
                    state.naga.presence = presence;
                    state.naga.mouse.as_mut().unwrap().side_plate = side_plate;
                    state.focus = FocusState::Unavailable;
                }
                message
            },
        ));
        messages.extend(refusals.map(|refusal| ServerMessage::Refused { refusal }));
        messages
    }

    /// A program with another idea of the messages has to notice it from the protocol number.
    #[test]
    fn the_messages_are_the_stored_ones() {
        let build = String::from("0.3.0 (abcdef012)");
        let protocol = PROTOCOL_VERSION;
        let mut requests = vec![
            Request::Subscribe,
            Request::WatchPressure { enabled: true },
            Request::GetState,
            Request::GetKeyDelays,
            Request::SelectProfile {
                device: RemappedDevice::Tartarus,
                profile: "game".into(),
            },
            Request::SelectDpiStage { stage: 2 },
            Request::PairMouse,
            Request::UnpairMouse {
                mouse: "00e8".parse().unwrap(),
            },
            Request::Save,
            Request::Discard,
        ];
        requests.extend(edits().into_iter().map(Request::Edit));
        requests.extend(stored_settings().into_iter().map(Request::SetStored));
        let rendered = [
            render([Greeting::Hello { protocol }]),
            render([
                GreetingReply::Welcome {
                    protocol,
                    build: build.clone(),
                },
                GreetingReply::VersionMismatch { protocol, build },
            ]),
            render(requests),
            render(server_messages()),
        ]
        .concat();
        let missing = [
            missing_variants::<Greeting>(Some("kind"), &rendered),
            missing_variants::<GreetingReply>(Some("kind"), &rendered),
            missing_variants::<Request>(Some("kind"), &rendered),
            missing_variants::<ServerMessage>(Some("kind"), &rendered),
            missing_variants::<Edit>(Some("edit"), &rendered),
            missing_variants::<ProfileChange>(Some("change"), &rendered),
            missing_variants::<LiveLightTarget>(Some("device"), &rendered),
            missing_variants::<Refusal>(Some("reason"), &rendered),
            missing_variants::<BindAction>(Some("type"), &rendered),
            missing_variants::<DeviceAction>(Some("action"), &rendered),
            missing_variants::<Effect>(Some("effect"), &rendered),
            missing_variants::<MacroStep>(Some("step"), &rendered),
            missing_variants::<StoredSetting>(Some("setting"), &rendered),
            missing_variants::<LiftOff>(Some("mode"), &rendered),
            missing_variants::<Settings>(Some("status"), &rendered),
            missing_variants::<FocusState>(Some("status"), &rendered),
            missing_variants::<NagaPresence>(Some("status"), &rendered),
            missing_variants::<Pairing>(Some("status"), &rendered),
            missing_variants::<Problem>(Some("problem"), &rendered),
            missing_variants::<KeypadPresence>(None, &rendered),
            missing_variants::<StoreFailure>(None, &rendered),
            missing_variants::<MouseLink>(None, &rendered),
            missing_variants::<SidePlate>(None, &rendered),
            missing_variants::<ScrollMode>(None, &rendered),
            missing_variants::<WaveDirection>(None, &rendered),
            missing_variants::<ThumbAxisMode>(None, &rendered),
            missing_variants::<Layer>(None, &rendered),
            missing_variants::<RemappedDevice>(None, &rendered),
            missing_variants::<InputMode>(None, &rendered),
            missing_variants::<UnsavedPart>(None, &rendered),
        ]
        .concat();
        assert!(missing.is_empty(), "no sample has {missing:?}");

        let path = format!(
            "{}/samples/protocol-{PROTOCOL_VERSION}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let stored = std::fs::read_to_string(&path).unwrap_or_default();
        if rendered != stored {
            let new_path = format!("{path}.new");
            std::fs::write(&new_path, rendered).unwrap();
            panic!(
                "a message has changed: raise PROTOCOL_VERSION and store {new_path} as the only samples"
            );
        }
    }

    #[test]
    fn unknown_fields_are_refused() {
        let lines = [
            r#"{"kind":"select_profile","profile":"a","device":"naga","extra":1}"#,
            r#"{"kind":"edit","edit":"set_auto_switch","enabled":true,"extra":1}"#,
        ];
        for line in lines {
            assert!(serde_json::from_str::<Request>(line).is_err(), "{line}");
        }
    }
}
