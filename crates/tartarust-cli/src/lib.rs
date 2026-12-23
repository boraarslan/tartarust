mod service;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;

use tartarust_ipc::bundle::{self, Bundle};
use tartarust_ipc::client::Client;
use tartarust_ipc::{
    Config, DaemonState, Edit, Effect, MacroName, MouseProduct, Pairing, Problem, ProfileName,
    Refusal, Request, Rgb, ServerMessage, Settings,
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
    /// The Mouse Dock Pro and the mice paired to it.
    Dock {
        #[command(subcommand)]
        operation: DockOperation,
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
    List,
    /// Switch the active profile.
    Switch {
        /// Profile name.
        name: ProfileName,
    },
    /// Export a profile (and the macros it references) as portable TOML.
    Export {
        /// Profile name.
        name: ProfileName,
        /// Write to this file instead of stdout (`-` also means stdout).
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Commit the daemon's pending session edits to its config file.
    Save,
    /// Import an exported profile, or every profile of a config file, and save.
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
        /// Effect: none, static, spectrum, wave, reactive, breathing, starlight. The dock does not know
        /// reactive and starlight.
        effect: String,
        #[arg(long, value_enum, default_value_t)]
        device: LitDevice,
        /// Color as a hex string `RRGGBB` (for static/reactive/breathing/starlight).
        #[arg(long)]
        color: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Default, ValueEnum)]
enum LitDevice {
    #[default]
    Keypad,
    Dock,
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
    /// Leave the light to the dock, which shows the one it has stored.
    ResetLight,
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
                let mut daemon = Daemon::connect()?;
                let (config, state) = daemon.settings()?;
                match device {
                    LitDevice::Keypad => {
                        print_json(&config.tartarus.profiles[&state.active_profile].lighting)
                    }
                    LitDevice::Dock => print_json(&config.dock),
                }
            }
            LightingOperation::Set {
                effect,
                device,
                color,
            } => {
                let effect = build_effect(&effect, color.as_deref())?;
                let mut daemon = Daemon::connect()?;
                let edit = match device {
                    LitDevice::Keypad => Edit::SetEffect {
                        profile: daemon.state()?.active_profile,
                        effect,
                    },
                    LitDevice::Dock => Edit::SetDockEffect {
                        effect: Some(effect),
                    },
                };
                daemon.edit(edit)
            }
        },
        CliCommand::Brightness {
            level: brightness,
            device,
        } => {
            let mut daemon = Daemon::connect()?;
            let edit = match device {
                LitDevice::Keypad => Edit::SetBrightness {
                    profile: daemon.state()?.active_profile,
                    brightness,
                },
                LitDevice::Dock => Edit::SetDockBrightness {
                    brightness: Some(brightness),
                },
            };
            daemon.edit(edit)
        }
        CliCommand::Dock { operation } => match operation {
            DockOperation::Pair => pair_mouse(),
            DockOperation::Unpair { mouse } => unpair_mouse(mouse),
            DockOperation::ResetLight => {
                let mut daemon = Daemon::connect()?;
                daemon.edit(Edit::SetDockEffect { effect: None })?;
                daemon.edit(Edit::SetDockBrightness { brightness: None })
            }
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
        "keypad": state.keypad,
        "dock": state.dock,
        "active_profile": state.active_profile,
        "focus": state.focus,
        "unsaved": state.unsaved,
        "config_error": config_error,
        "problems": problems,
        "key_delays": key_delays,
    }))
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

fn profile_command(operation: ProfileOperation) -> Result<()> {
    match operation {
        ProfileOperation::List => {
            let (config, state) = Daemon::connect()?.settings()?;
            let profiles: Vec<_> = config
                .tartarus
                .profiles
                .iter()
                .map(|(name, profile)| json!({ "name": name, "linked_app": profile.linked_app }))
                .collect();
            print_json(&json!({
                "active": state.active_profile,
                "default": config.tartarus.default_profile,
                "profiles": profiles,
            }))
        }
        ProfileOperation::Switch { name: profile } => Daemon::connect()?
            .request(&Request::SelectProfile { profile })
            .map(drop),
        ProfileOperation::Export { name, output } => export_profile(&name, output),
        ProfileOperation::Save => Daemon::connect()?.request(&Request::Save).map(drop),
        ProfileOperation::Import {
            file,
            rename,
            force,
            no_save,
        } => import_profiles(&file, rename, force, no_save),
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

fn import_profiles(
    file: &Path,
    rename: Option<ProfileName>,
    force: bool,
    no_save: bool,
) -> Result<()> {
    let text = if file == Path::new("-") {
        std::io::read_to_string(std::io::stdin()).context("reading stdin")?
    } else {
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?
    };

    let mut bundles = bundle::parse(&text).map_err(anyhow::Error::msg)?;
    if let Some(new_name) = rename {
        let [bundle] = &mut bundles[..] else {
            bail!("--rename needs a file with a single profile");
        };
        bundle.name = new_name;
    }

    // A save writes the whole live config, including edits that the user has not saved.
    let mut daemon = Daemon::connect()?;
    let had_unsaved = daemon.state()?.unsaved;

    // One refused profile does not keep the others out.
    let total = bundles.len();
    let mut failures = Vec::new();
    for bundle in bundles {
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

fn build_effect(effect: &str, color: Option<&str>) -> Result<Effect> {
    let parsed_color = color.map(parse_color).transpose()?;
    let need_color = || parsed_color.unwrap_or(Rgb::new(0, 255, 0));
    Ok(match effect {
        "none" | "spectrum" | "wave" if parsed_color.is_some() => bail!(
            "--color has no effect for `{effect}` (only static, reactive, breathing, starlight take a color)"
        ),
        "none" => Effect::None,
        "spectrum" => Effect::Spectrum,
        "static" => Effect::Static {
            color: need_color(),
        },
        "wave" => Effect::Wave {
            direction: tartarust_ipc::model::WaveDirection::Left,
        },
        "reactive" => Effect::Reactive {
            speed: 2,
            color: need_color(),
        },
        "breathing" => Effect::Breathing {
            colors: parsed_color.map(|parsed| vec![parsed]).unwrap_or_default(),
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
    fn build_effect_rejects_color_for_colorless_effects() {
        for effect in ["none", "spectrum", "wave"] {
            assert!(build_effect(effect, Some("ff0000")).is_err(), "{effect}");
            assert!(build_effect(effect, None).is_ok(), "{effect}");
        }
    }

    #[test]
    fn build_effect_consumes_color_where_it_applies() {
        for effect in ["static", "reactive", "breathing", "starlight"] {
            assert!(build_effect(effect, Some("ff0000")).is_ok(), "{effect}");
        }
        assert!(build_effect("bogus", None).is_err());
    }
}
