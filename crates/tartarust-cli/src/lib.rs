mod service;

use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;

use tartarust_ipc::bundle::{self, Bundle, Import};
use tartarust_ipc::client::Client;
use tartarust_ipc::{
    BindAction, Config, ControlId, DaemonState, Edit, Effect, EffectSpeed, Layer, LiftOff,
    LiveLightTarget, MacroName, MouseProduct, OutputKey, Pairing, Problem, ProfileChange,
    ProfileName, Refusal, RemappedDevice, Request, Rgb, ScrollMode, ServerMessage, Settings,
    StoredSetting, WindowClass,
};

use crate::service::ServiceCommand;

/// Command-line client for the Razer Tartarus Pro daemon.
#[derive(Debug, Parser)]
#[command(name = "tartarust", version = tartarust_ipc::BUILD_VERSION, about)]
struct CommandLine {
    #[command(subcommand)]
    command: CliCommand,
}

#[derive(Debug, Subcommand)]
enum CliCommand {
    /// List the Tartarus Pro input nodes (does not grab; safe while in use).
    Discover,
    /// Print each key event from the keypad (for building your config).
    DiscoverKeys,
    /// Make the keypad type again if a killed daemon left it silent.
    RestoreNormal,
    /// Manage the daemon as a systemd user service.
    Service {
        #[command(subcommand)]
        command: ServiceCommand,
    },
    /// Run the remap engine + IPC server in this terminal (grabs the device; needs udev rule).
    Run {
        /// Path to the config file (defaults to the XDG config location).
        #[arg(short, long)]
        config: Option<PathBuf>,
    },

    /// Print the version of the running daemon.
    Ping,
    /// Show the state of the daemon, the keypad and the dock, problems and key delays.
    Info,
    /// Profile operations.
    Profile {
        #[command(subcommand)]
        operation: ProfileOperation,
    },
    /// Lighting operations.
    Lighting {
        #[command(subcommand)]
        operation: LightingOperation,
    },
    /// Set the brightness (0–255).
    Brightness {
        /// Brightness level.
        level: u8,
        /// The keypad's brightness belongs to the active profile.
        #[arg(long, value_enum, default_value_t)]
        device: LitDevice,
    },
    /// The Naga V3 Pro, and what it keeps itself.
    Mouse {
        #[command(subcommand)]
        operation: MouseOperation,
    },
    /// The Mouse Dock Pro and the mice paired to it.
    Dock {
        #[command(subcommand)]
        operation: DockOperation,
    },
    /// Give a control something to do.
    Bind {
        #[command(flatten)]
        place: BindPlace,
        /// Keys that are pressed together, or one mouse button: KEY_LEFTCTRL KEY_C.
        #[arg(required_unless_present = "action")]
        keys: Vec<OutputKey>,
        /// Anything else, as in the config file: '{ type = "macro", name = "hello" }'.
        #[arg(long, conflicts_with = "keys")]
        action: Option<BindAction>,
    },
    /// Let a control do again what it does by itself.
    Unbind {
        #[command(flatten)]
        place: BindPlace,
    },
    /// Enable or disable per-application auto-switch.
    AutoSwitch {
        /// `on` or `off`.
        #[arg(value_parser = ["on", "off"])]
        state: String,
    },
    /// Macro operations.
    Macro {
        #[command(subcommand)]
        operation: MacroOperation,
    },
}

#[derive(Debug, Subcommand)]
enum ProfileOperation {
    /// List all profiles and which is active.
    List {
        #[arg(long, value_enum, default_value_t)]
        device: BoundDevice,
    },
    /// Switch the active profile.
    Switch {
        /// Profile name.
        name: ProfileName,
        #[arg(long, value_enum, default_value_t)]
        device: BoundDevice,
    },
    /// Create a profile without any binds.
    Create {
        name: ProfileName,
        #[arg(long, value_enum, default_value_t)]
        device: BoundDevice,
    },
    /// Make a profile active while a window of this class has the focus. Without a class, end that.
    Link {
        name: ProfileName,
        class: Option<WindowClass>,
        #[arg(long, value_enum, default_value_t)]
        device: BoundDevice,
    },
    /// Export a keypad profile (and the macros it references) as portable TOML.
    Export {
        /// Profile name.
        name: ProfileName,
        /// Write to this file instead of stdout (`-` also means stdout).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Commit the daemon's pending session edits to its config file.
    Save,
    /// Import an exported profile, or every keypad profile of a config file, and save. Asks first if keys
    /// of it start programs.
    Import {
        /// A file from `tartarust profile export` or a config.toml. `-` reads stdin.
        file: PathBuf,
        /// Import under a different name (files with a single profile only).
        #[arg(long)]
        rename: Option<ProfileName>,
        /// Overwrite existing same-name profiles/macros instead of failing.
        #[arg(long)]
        force: bool,
        /// Apply for this session only; skip the daemon's save-to-disk step.
        #[arg(long)]
        no_save: bool,
        /// Do not ask about programs that keys of the file start.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Debug, Subcommand)]
enum MacroOperation {
    /// List all macro names.
    List,
    /// Show one macro's full body (its steps).
    Get {
        /// Macro name.
        name: MacroName,
    },
}

#[derive(Debug, Subcommand)]
enum LightingOperation {
    /// Show the lighting of the active profile or the dock.
    Get {
        #[arg(long, value_enum, default_value_t)]
        device: LitDevice,
    },
    /// Set the lighting effect of the active profile or the dock.
    Set {
        /// Effect: none, static, spectrum, wave, reactive, breathing, starlight. The mouse does not know
        /// starlight, and the dock neither starlight nor reactive.
        effect: String,
        #[arg(long, value_enum, default_value_t)]
        device: LitDevice,
        /// Color as a hex string `RRGGBB` (for static/reactive/breathing/starlight).
        #[arg(long)]
        color: Option<String>,
        /// From 1 (slow) to 9 (fast), for breathing, spectrum and wave. 5 is normal.
        #[arg(long)]
        speed: Option<u8>,
    },
    /// Leave the light to the mouse or the dock, which then shows the one it has stored.
    Reset {
        #[arg(long, value_enum)]
        device: LitDevice,
    },
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum LitDevice {
    #[default]
    Keypad,
    /// The Naga V3 Pro.
    Mouse,
    Dock,
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum BoundDevice {
    #[default]
    Keypad,
    /// The Naga V3 Pro.
    Mouse,
}

impl From<BoundDevice> for RemappedDevice {
    fn from(device: BoundDevice) -> Self {
        match device {
            BoundDevice::Keypad => RemappedDevice::Tartarus,
            BoundDevice::Mouse => RemappedDevice::Naga,
        }
    }
}

#[derive(Debug, Args)]
struct BindPlace {
    /// Such as key-01, thumb-up or, on the mouse, plate12-01 and dpi-up.
    control: ControlId,
    /// Only while a Hypershift key is held.
    #[arg(long)]
    hypershift: bool,
    /// The active profile if not given.
    #[arg(long)]
    profile: Option<ProfileName>,
}

/// All but `dpi-stage` change what the mouse has stored, for every computer, and wait for
/// `tartarust profile save`.
#[derive(Debug, Subcommand)]
enum MouseOperation {
    /// Show the mouse, what it has stored, and what waits for the next save.
    Get,
    /// Use one of the DPI stages until the mouse sleeps.
    DpiStage {
        /// Counted from 1.
        stage: u8,
    },
    /// Set the DPI stages that the DPI buttons go through, up to five.
    Dpi {
        #[arg(required = true)]
        stages: Vec<u16>,
        /// The one to start with, counted from 1.
        #[arg(long, default_value_t = 1)]
        active: u8,
    },
    /// 125, 250, 500, 1000, 2000, 4000 or 8000 times per second.
    PollingRate { hertz: u16 },
    /// How the wheel turns. The mouse also stores it with every press of its own button.
    ScrollMode {
        #[arg(value_enum)]
        mode: ScrollModeName,
    },
    /// Scroll further when the wheel turns fast.
    ScrollAcceleration {
        #[arg(value_enum)]
        state: Switch,
    },
    /// Changes to free spin by itself while the wheel turns fast.
    SmartReel {
        #[arg(value_enum)]
        state: Switch,
    },
    /// The time without movement until the mouse sleeps, from 60 to 900 seconds.
    SleepAfter { seconds: u16 },
    /// The charge below which the mouse counts its battery as low, from 5 to 25 percent.
    LowBattery { percent: u8 },
    /// How high the mouse is lifted when it stops tracking.
    LiftOff {
        #[arg(value_enum)]
        distance: LiftOffName,
        /// Only for `custom`: stop tracking here, from 2 to 26.
        #[arg(long)]
        lift: Option<u8>,
        /// Only for `custom`: track again here, from 1 to 25 and below --lift.
        #[arg(long)]
        landing: Option<u8>,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum LiftOffName {
    Low,
    Medium,
    High,
    Custom,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum ScrollModeName {
    Tactile,
    FreeSpin,
    PrecisionTactile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Switch {
    On,
    Off,
}

#[derive(Debug, Subcommand)]
enum DockOperation {
    /// Pair the mouse next to the dock. Switch it to 2.4 GHz and hold one of its buttons.
    Pair,
    /// Make the dock forget a mouse.
    Unpair {
        /// Its number from `tartarust info`. Not needed for the only one.
        mouse: Option<MouseProduct>,
    },
}

pub fn main() -> Result<()> {
    match CommandLine::parse().command {
        CliCommand::Discover => run_daemon(&["discover".into()]),
        CliCommand::DiscoverKeys => run_daemon(&["discover-keys".into()]),
        CliCommand::RestoreNormal => run_daemon(&["restore-normal".into()]),
        CliCommand::Run { config } => {
            let mut arguments = vec![OsString::from("run")];
            if let Some(path) = config {
                arguments.push("--config".into());
                // Not lossy: paths are arbitrary bytes on Linux.
                arguments.push(path.into_os_string());
            }
            run_daemon(&arguments)
        }
        CliCommand::Service { command } => service::run(command),
        CliCommand::Ping => {
            println!("{}", Daemon::connect()?.0.daemon_build);
            Ok(())
        }
        CliCommand::Info => print_info(),
        CliCommand::Profile { operation } => profile_command(operation),
        CliCommand::Lighting { operation } => match operation {
            LightingOperation::Get { device } => {
                let (config, state) = Daemon::connect()?.settings()?;
                match device {
                    LitDevice::Keypad => {
                        print_json(&config.tartarus.profiles[&state.active_profile].lighting)
                    }
                    LitDevice::Mouse => {
                        print_json(&config.naga.profiles[&state.naga.active_profile].lighting)
                    }
                    LitDevice::Dock => print_json(&config.dock),
                }
            }
            LightingOperation::Set {
                effect,
                device,
                color,
                speed,
            } => {
                let effect = build_effect(&effect, color.as_deref(), speed)?;
                let mut daemon = Daemon::connect()?;
                let target = daemon.live_light(device)?;
                let (config, state) = daemon.settings()?;
                let Some(target) = target else {
                    let profile = state.active_profile;
                    let shown = config.tartarus.profiles[&profile].lighting.brightness;
                    let needed = effect.needed_brightness(Some(shown));
                    daemon.edit(Edit::SetEffect {
                        profile: profile.clone(),
                        effect,
                    })?;
                    return match needed {
                        Some(brightness) => daemon.edit(Edit::SetBrightness {
                            profile,
                            brightness,
                        }),
                        None => Ok(()),
                    };
                };

                let (own, stored) = match &target {
                    LiveLightTarget::Dock => {
                        (&config.dock, state.dock.map(|dock| dock.stored_light))
                    }
                    LiveLightTarget::Naga { profile } => (
                        &config.naga.profiles[profile].lighting,
                        state.naga.mouse.map(|mouse| mouse.stored_light),
                    ),
                };
                let shown = own.brightness.or_else(|| stored?.brightness);
                let needed = effect.needed_brightness(shown);
                daemon.edit(Edit::SetLiveEffect {
                    target: target.clone(),
                    effect: Some(effect),
                })?;
                match needed {
                    Some(_) => daemon.edit(Edit::SetLiveBrightness {
                        target,
                        brightness: needed,
                    }),
                    None => Ok(()),
                }
            }
            LightingOperation::Reset { device } => {
                let mut daemon = Daemon::connect()?;
                let Some(target) = daemon.live_light(device)? else {
                    bail!("the keypad has stored no light of its own");
                };
                daemon.edit(Edit::SetLiveEffect {
                    target: target.clone(),
                    effect: None,
                })?;
                daemon.edit(Edit::SetLiveBrightness {
                    target,
                    brightness: None,
                })
            }
        },
        CliCommand::Brightness {
            level: brightness,
            device,
        } => {
            let mut daemon = Daemon::connect()?;
            let edit = match daemon.live_light(device)? {
                None => Edit::SetBrightness {
                    profile: daemon.state()?.active_profile,
                    brightness,
                },
                Some(target) => Edit::SetLiveBrightness {
                    target,
                    brightness: Some(brightness),
                },
            };
            daemon.edit(edit)
        }
        CliCommand::Bind {
            place,
            keys,
            action,
        } => {
            let action = match (&keys[..], action) {
                (_, Some(action)) => action,
                ([button], None) if button.is_mouse_button() => {
                    BindAction::MouseButton { button: *button }
                }
                _ => BindAction::Key { keys },
            };
            set_bind(place, Some(action))
        }
        CliCommand::Unbind { place } => set_bind(place, None),
        CliCommand::Mouse { operation } => mouse_command(operation),
        CliCommand::Dock { operation } => match operation {
            DockOperation::Pair => pair_mouse(),
            DockOperation::Unpair { mouse } => unpair_mouse(mouse),
        },
        CliCommand::AutoSwitch { state } => {
            let enabled = state == "on";
            Daemon::connect()?.edit(Edit::SetAutoSwitch { enabled })
        }
        CliCommand::Macro { operation } => {
            let (config, _) = Daemon::connect()?.settings()?;
            match operation {
                MacroOperation::List => print_json(&config.macros.keys().collect::<Vec<_>>()),
                MacroOperation::Get { name } => match config.macros.get(&name) {
                    Some(found) => print_json(found),
                    None => bail!(Refusal::NoSuchMacro { name }),
                },
            }
        }
    }
}

struct Daemon(Client);

impl Daemon {
    fn connect() -> Result<Self> {
        let socket = tartarust_ipc::socket_path().context("finding the daemon's socket")?;
        Ok(Self(Client::connect(&socket)?))
    }

    fn request(&mut self, request: &Request) -> Result<Vec<ServerMessage>> {
        let outcome = self.0.request(request);
        Ok(outcome.context("the daemon did not answer")??)
    }

    fn edit(&mut self, edit: Edit) -> Result<()> {
        self.request(&Request::Edit(edit)).map(drop)
    }

    /// `None` for the keypad, whose light the driver always sets.
    fn live_light(&mut self, device: LitDevice) -> Result<Option<LiveLightTarget>> {
        Ok(match device {
            LitDevice::Keypad => None,
            LitDevice::Mouse => Some(LiveLightTarget::Naga {
                profile: self.state()?.naga.active_profile,
            }),
            LitDevice::Dock => Some(LiveLightTarget::Dock),
        })
    }

    fn state(&mut self) -> Result<DaemonState> {
        let messages = self.request(&Request::GetState)?;
        messages
            .into_iter()
            .find_map(|message| match message {
                ServerMessage::State(state) => Some(*state),
                _ => None,
            })
            .context("the daemon did not send its state")
    }

    fn settings(&mut self) -> Result<(Config, DaemonState)> {
        let state = self.state()?;
        match &state.settings {
            Settings::Loaded(config) => Ok((config.as_ref().clone(), state)),
            Settings::Invalid { line, reason } => {
                let place = line.map_or(String::new(), |line| format!(" in line {line}"));
                bail!("the config file is broken{place}: {reason}")
            }
        }
    }
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn print_info() -> Result<()> {
    let mut daemon = Daemon::connect()?;
    let state = daemon.state()?;
    let messages = daemon.request(&Request::GetKeyDelays)?;
    let key_delays = messages.into_iter().find_map(|message| match message {
        ServerMessage::KeyDelays(delays) => Some(delays),
        _ => None,
    });
    let config_error = match &state.settings {
        Settings::Loaded(_) => None,
        Settings::Invalid { line, reason } => Some(json!({ "line": line, "reason": reason })),
    };
    let problems: Vec<String> = state.problems.iter().map(Problem::to_string).collect();
    print_json(&json!({
        "daemon": daemon.0.daemon_build,
        "program": tartarust_ipc::BUILD_VERSION,
        "keypad": state.keypad,
        "naga": state.naga,
        "dock": state.dock,
        "active_profile": state.active_profile,
        "focus": state.focus,
        "unsaved": !state.unsaved.is_empty(),
        "config_error": config_error,
        "problems": problems,
        "key_delays": key_delays,
    }))
}

fn mouse_command(operation: MouseOperation) -> Result<()> {
    let mut daemon = Daemon::connect()?;
    let setting = match operation {
        MouseOperation::Get => return print_json(&daemon.state()?.naga),
        MouseOperation::DpiStage { stage } => {
            let request = Request::SelectDpiStage { stage };
            return daemon.request(&request).map(drop);
        }
        MouseOperation::Dpi { stages, active } => StoredSetting::DpiStages { active, stages },
        MouseOperation::PollingRate { hertz } => StoredSetting::PollingRate { hertz },
        MouseOperation::ScrollMode { mode } => StoredSetting::ScrollMode {
            mode: match mode {
                ScrollModeName::Tactile => ScrollMode::Tactile,
                ScrollModeName::FreeSpin => ScrollMode::FreeSpin,
                ScrollModeName::PrecisionTactile => ScrollMode::PrecisionTactile,
            },
        },
        MouseOperation::ScrollAcceleration { state } => StoredSetting::ScrollAcceleration {
            enabled: state == Switch::On,
        },
        MouseOperation::SmartReel { state } => StoredSetting::SmartReel {
            enabled: state == Switch::On,
        },
        MouseOperation::SleepAfter { seconds } => StoredSetting::SleepAfter { seconds },
        MouseOperation::LowBattery { percent } => StoredSetting::LowBattery { percent },
        MouseOperation::LiftOff {
            distance,
            lift,
            landing,
        } => StoredSetting::LiftOff {
            distance: match (distance, lift, landing) {
                (LiftOffName::Low, None, None) => LiftOff::Low,
                (LiftOffName::Medium, None, None) => LiftOff::Medium,
                (LiftOffName::High, None, None) => LiftOff::High,
                (LiftOffName::Custom, Some(lift), Some(landing)) => {
                    LiftOff::Separate { lift, landing }
                }
                _ => bail!("`custom` needs --lift and --landing, and the others take neither"),
            },
        },
    };
    daemon.request(&Request::SetStored(setting))?;
    if !daemon.state()?.naga.waiting.is_empty() {
        println!("Not in the mouse yet: `tartarust profile save` writes it there.");
    }
    Ok(())
}

/// Follows the state until the dock is done, which takes at most 40 seconds.
fn pair_mouse() -> Result<()> {
    let mut daemon = Daemon::connect()?;
    daemon.request(&Request::Subscribe)?;
    // The last one, because an earlier one can still tell how the pairing before this one ended.
    let mut newest = daemon.request(&Request::PairMouse)?.pop();
    println!("Searching for 30 seconds. Switch the mouse to 2.4 GHz and hold one of its buttons.");
    daemon.0.reader.wait_without_limit()?;

    loop {
        let message = match newest.take() {
            Some(message) => message,
            None => daemon.0.reader.read().context("the daemon has ended")?,
        };
        let ServerMessage::State(state) = message else {
            continue;
        };
        match state.dock.map(|dock| dock.pairing) {
            None => bail!("the dock was unplugged"),
            Some(Pairing::Searching | Pairing::Connecting { .. }) => {}
            Some(Pairing::Paired { mouse }) => {
                println!("Paired {} ({mouse}).", mouse.name());
                return Ok(());
            }
            Some(Pairing::Idle | Pairing::NotFound) => bail!("the dock has found no mouse"),
            Some(Pairing::Failed { mouse }) => {
                bail!(
                    "the dock has found {} ({mouse}), but did not pair it",
                    mouse.name()
                )
            }
        }
    }
}

fn unpair_mouse(mouse: Option<MouseProduct>) -> Result<()> {
    let mut daemon = Daemon::connect()?;
    let dock = daemon.state()?.dock.context(Refusal::NoDock)?;
    let paired: Vec<MouseProduct> = dock
        .slots
        .iter()
        .flatten()
        .map(|slot| slot.product)
        .collect();
    let mouse = match (mouse, &paired[..]) {
        (Some(mouse), _) => mouse,
        (None, [mouse]) => *mouse,
        (None, []) => bail!("no mouse is paired to the dock"),
        (None, _) => bail!(
            "more than one mouse is paired: name one of {}",
            join(&paired)
        ),
    };
    daemon.request(&Request::UnpairMouse { mouse })?;
    println!("Unpaired {} ({mouse}).", mouse.name());
    Ok(())
}

fn set_bind(place: BindPlace, action: Option<BindAction>) -> Result<()> {
    let mut daemon = Daemon::connect()?;
    let state = daemon.state()?;
    let active_profile = match place.control.device() {
        RemappedDevice::Tartarus => state.active_profile,
        RemappedDevice::Naga => state.naga.active_profile,
    };
    daemon.edit(Edit::SetBind {
        profile: place.profile.unwrap_or(active_profile),
        layer: match place.hypershift {
            true => Layer::Hypershift,
            false => Layer::Base,
        },
        control: place.control,
        action,
    })
}

fn profile_command(operation: ProfileOperation) -> Result<()> {
    match operation {
        ProfileOperation::List { device } => {
            let (config, state) = Daemon::connect()?.settings()?;
            let to_json = |(name, linked_app): (&ProfileName, &Option<WindowClass>)| json!({ "name": name, "linked_app": linked_app });
            let (active, profiles): (_, Vec<_>) = match device {
                BoundDevice::Keypad => {
                    let profiles = config.tartarus.profiles.iter();
                    let profiles = profiles.map(|(name, profile)| (name, &profile.linked_app));
                    (state.active_profile, profiles.map(to_json).collect())
                }
                BoundDevice::Mouse => {
                    let profiles = config.naga.profiles.iter();
                    let profiles = profiles.map(|(name, profile)| (name, &profile.linked_app));
                    (state.naga.active_profile, profiles.map(to_json).collect())
                }
            };
            print_json(&json!({
                "active": active,
                "default": config.default_profile(device.into()),
                "profiles": profiles,
            }))
        }
        ProfileOperation::Switch { name, device } => {
            let request = Request::SelectProfile {
                device: device.into(),
                profile: name,
            };
            Daemon::connect()?.request(&request).map(drop)
        }
        ProfileOperation::Create { name, device } => Daemon::connect()?.edit(Edit::Profile {
            device: device.into(),
            change: ProfileChange::Create { name },
        }),
        ProfileOperation::Link {
            name,
            class,
            device,
        } => Daemon::connect()?.edit(Edit::Profile {
            device: device.into(),
            change: ProfileChange::LinkApp { name, app: class },
        }),
        ProfileOperation::Export { name, output } => export_profile(&name, output),
        ProfileOperation::Save => {
            let mut daemon = Daemon::connect()?;
            daemon.request(&Request::Save)?;
            // Everything else that waits is an error of the save.
            if !daemon.state()?.naga.waiting.is_empty() {
                println!(
                    "The mouse does not take the polling rate over this connection. It waits."
                );
            }
            Ok(())
        }
        ProfileOperation::Import {
            file,
            rename,
            force,
            no_save,
            yes,
        } => import_profiles(&file, rename, force, no_save, yes),
    }
}

/// Without `--output`, stdout carries only the TOML so it can be piped.
fn export_profile(name: &ProfileName, output: Option<PathBuf>) -> Result<()> {
    let (config, _) = Daemon::connect()?.settings()?;
    let exported = Bundle::of(&config, name)?;
    let toml = exported.to_toml();
    match output {
        Some(path) if path != Path::new("-") => {
            std::fs::write(&path, &toml).with_context(|| format!("writing {}", path.display()))?;
            println!(
                "exported profile `{name}` ({} macro(s)) to {}",
                exported.macros.len(),
                path.display()
            );
        }
        _ => print!("{toml}"),
    }
    Ok(())
}

/// Whether the user agrees with the programs that keys of an imported file start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Approval {
    Given,
    Asked,
    Missing,
}

impl Approval {
    fn of(has_commands: bool, is_given: bool, can_ask: bool) -> Self {
        match (has_commands && !is_given, can_ask) {
            (false, _) => Approval::Given,
            (true, true) => Approval::Asked,
            (true, false) => Approval::Missing,
        }
    }
}

/// Tells what the file brings along, and fails if the user does not want it.
fn check_import(import: &Import, is_given: bool, can_ask: bool) -> Result<()> {
    // Quoted, because a name with a control sequence could wipe the commands from the terminal.
    let macro_names = import.macro_names().into_iter();
    let macro_names: Vec<_> = macro_names
        .map(|name| format!("{:?}", name.as_str()))
        .collect();
    if !macro_names.is_empty() {
        println!("macros of this file type keys: {}", join(&macro_names));
    }
    let left_out = import.left_out.iter();
    let left_out: Vec<_> = left_out
        .map(|name| format!("{:?}", name.as_str()))
        .collect();
    if !left_out.is_empty() {
        println!(
            "left out, because they are for the Naga: {}",
            join(&left_out)
        );
    }
    let commands = import.commands();
    if !commands.is_empty() {
        println!("keys of this file start programs:");
        for command in &commands {
            println!("  {command}");
        }
    }

    match Approval::of(!commands.is_empty(), is_given, can_ask) {
        Approval::Given => Ok(()),
        Approval::Missing => bail!("nothing was imported: add --yes if these programs are fine"),
        Approval::Asked => {
            print!("Import it? [y/N] ");
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            if !["y", "yes"].contains(&answer.trim().to_lowercase().as_str()) {
                bail!("nothing was imported");
            }
            Ok(())
        }
    }
}

fn import_profiles(
    file: &Path,
    rename: Option<ProfileName>,
    force: bool,
    no_save: bool,
    is_approved: bool,
) -> Result<()> {
    let is_from_stdin = file == Path::new("-");
    let text = if is_from_stdin {
        std::io::read_to_string(std::io::stdin()).context("reading stdin")?
    } else {
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?
    };

    let mut import = bundle::parse(&text).map_err(anyhow::Error::msg)?;
    if let Some(new_name) = rename {
        let [bundle] = &mut import.bundles[..] else {
            bail!("--rename needs a file with a single profile");
        };
        bundle.name = new_name;
    }
    let can_ask = !is_from_stdin && std::io::stdin().is_terminal();
    check_import(&import, is_approved, can_ask)?;

    // A save writes the whole live config, including edits that the user has not saved.
    let mut daemon = Daemon::connect()?;
    let had_unsaved = !daemon.state()?.unsaved.is_empty();

    // One refused profile does not keep the others out.
    let total = import.bundles.len();
    let mut failures = Vec::new();
    for bundle in import.bundles {
        let name = bundle.name.clone();
        let macro_count = bundle.macros.len();
        let import = Request::Edit(Edit::ImportProfile {
            name: bundle.name,
            profile: bundle.profile,
            macros: bundle.macros,
            overwrite: force,
        });
        match daemon
            .0
            .request(&import)
            .context("the daemon did not answer, so the imported profiles are not saved")?
        {
            Ok(_) => println!("imported profile `{name}` ({macro_count} macro(s))"),
            Err(refusal) => {
                eprintln!("error: importing `{name}`: {refusal}");
                failures.push(name);
            }
        }
    }

    if failures.len() < total {
        if no_save {
            println!(
                "session-only (--no-save): `tartarust profile save` or the UI's Save keeps it"
            );
        } else if had_unsaved {
            println!(
                "NOT auto-saving: the daemon already holds unsaved session edits, and a save \
                 commits the whole config. Run `tartarust profile save` to persist everything, \
                 or press Save in the UI."
            );
        } else {
            daemon
                .request(&Request::Save)
                .context("the imported profiles are live but not saved")?;
            println!("saved to the daemon's config");
        }
    }

    if !failures.is_empty() {
        bail!(
            "{} of {total} profile(s) failed to import: {}",
            failures.len(),
            join(&failures)
        );
    }
    Ok(())
}

fn join(names: &[impl ToString]) -> String {
    let names: Vec<String> = names.iter().map(ToString::to_string).collect();
    names.join(", ")
}

fn build_effect(effect: &str, color: Option<&str>, speed: Option<u8>) -> Result<Effect> {
    let parsed_color = color.map(parse_color).transpose()?;
    let need_color = || parsed_color.unwrap_or(Rgb::new(0, 255, 0));
    let has_speed = matches!(effect, "breathing" | "spectrum" | "wave");
    if speed.is_some() && !has_speed {
        bail!("--speed has no effect for `{effect}` (only breathing, spectrum, wave have a speed)");
    }
    let speed = speed.map(EffectSpeed::try_from).transpose()?;
    let speed = speed.unwrap_or_default();
    Ok(match effect {
        "none" | "spectrum" | "wave" if parsed_color.is_some() => bail!(
            "--color has no effect for `{effect}` (only static, reactive, breathing, starlight take a color)"
        ),
        "none" => Effect::None,
        "spectrum" => Effect::Spectrum { speed },
        "static" => Effect::Static {
            color: need_color(),
        },
        "wave" => Effect::Wave {
            direction: tartarust_ipc::model::WaveDirection::Left,
            speed,
        },
        "reactive" => Effect::Reactive {
            speed: 2,
            color: need_color(),
        },
        "breathing" => Effect::Breathing {
            colors: parsed_color.map(|parsed| vec![parsed]).unwrap_or_default(),
            speed,
        },
        "starlight" => Effect::Starlight {
            speed: 2,
            colors: parsed_color.map(|parsed| vec![parsed]).unwrap_or_default(),
        },
        other => bail!(
            "unknown effect `{other}` (try: none, static, spectrum, wave, reactive, breathing, starlight)"
        ),
    })
}

fn parse_color(text: &str) -> Result<Rgb> {
    let text = text.strip_prefix('#').unwrap_or(text);

    // `from_str_radix` alone also accepts a leading `+`.
    if text.len() != 6 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("color must be 6 hex digits (RRGGBB), got `{text}`");
    }

    let channel_at = |offset: usize| u8::from_str_radix(&text[offset..offset + 2], 16);
    Ok(Rgb::new(
        channel_at(0).context("bad red")?,
        channel_at(2).context("bad green")?,
        channel_at(4).context("bad blue")?,
    ))
}

fn run_daemon(arguments: &[OsString]) -> Result<()> {
    let program = sibling_daemon().unwrap_or_else(|| PathBuf::from("tartarust-daemon"));
    let status = ProcessCommand::new(&program)
        .args(arguments)
        .status()
        .with_context(|| {
            format!(
                "running `{}` — is tartarust-daemon installed / on PATH?",
                program.display()
            )
        })?;
    std::process::exit(status.code().unwrap_or(1));
}

fn sibling_daemon() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    let directory = executable.parent()?;
    let candidate = directory.join("tartarust-daemon");
    candidate.exists().then_some(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_color_accepts_plain_and_hash_prefixed() {
        assert_eq!(parse_color("a0b0c0").unwrap(), Rgb::new(0xA0, 0xB0, 0xC0));
        assert_eq!(parse_color("#FF0000").unwrap(), Rgb::new(0xFF, 0x00, 0x00));
    }

    #[test]
    fn parse_color_rejects_signs_and_non_hexadecimal() {
        assert!(parse_color("+1+2+3").is_err());
        assert!(parse_color("+A0B0C").is_err());
        assert!(parse_color("gg0000").is_err());
        assert!(parse_color("12345").is_err());
        assert!(parse_color("1234567").is_err());
    }

    #[test]
    fn only_a_file_with_commands_needs_an_approval() {
        for (is_given, can_ask) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(Approval::of(false, is_given, can_ask), Approval::Given);
        }
        assert_eq!(Approval::of(true, true, false), Approval::Given);
        assert_eq!(Approval::of(true, false, true), Approval::Asked);
        assert_eq!(Approval::of(true, false, false), Approval::Missing);
    }

    #[test]
    fn build_effect_rejects_color_for_colorless_effects() {
        for effect in ["none", "spectrum", "wave"] {
            assert!(
                build_effect(effect, Some("ff0000"), None).is_err(),
                "{effect}"
            );
            assert!(build_effect(effect, None, None).is_ok(), "{effect}");
        }
    }

    #[test]
    fn build_effect_consumes_color_where_it_applies() {
        for effect in ["static", "reactive", "breathing", "starlight"] {
            assert!(
                build_effect(effect, Some("ff0000"), None).is_ok(),
                "{effect}"
            );
        }
        assert!(build_effect("bogus", None, None).is_err());
    }

    #[test]
    fn build_effect_takes_a_speed_where_it_applies() {
        for effect in ["breathing", "spectrum", "wave"] {
            assert!(build_effect(effect, None, Some(9)).is_ok(), "{effect}");
            assert!(build_effect(effect, None, Some(10)).is_err(), "{effect}");
        }
        assert!(build_effect("static", None, Some(5)).is_err());
    }
}
