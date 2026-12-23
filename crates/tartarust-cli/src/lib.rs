mod service;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use tartarust_ipc::bundle::{self, ImportSource};
use tartarust_ipc::client::Client;
use tartarust_ipc::{
    Config, DaemonState, Edit, Effect, MacroName, Problem, ProfileName, Refusal, Request, Rgb,
    ServerMessage, Settings,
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
    /// Show the state of the daemon and the keypad, problems and key delays.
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
    /// Set the device brightness (0–255).
    Brightness {
        /// Brightness level.
        level: u8,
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
    /// Import profiles from an export file — or a whole config file — and save.
    Import {
        /// A `tartarust profile export` file, or a full config.toml (e.g.
        /// `~/.config/rusty-tartarus/config.toml` to migrate an old install —
        /// every profile in it is imported). `-` reads stdin.
        file: PathBuf,
        /// Import under a different profile name (export files only).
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
    /// Show the active profile's lighting.
    Get,
    /// Set the active profile's lighting effect.
    Set {
        /// Effect: none, static, spectrum, wave, reactive, breathing, starlight.
        effect: String,
        /// Color as a hex string `RRGGBB` (for static/reactive/breathing/starlight).
        #[arg(long)]
        color: Option<String>,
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
            LightingOperation::Get => {
                let mut daemon = Daemon::connect()?;
                let (config, state) = daemon.settings()?;
                print_json(&config.profiles[&state.active_profile].lighting)
            }
            LightingOperation::Set { effect, color } => {
                let effect = build_effect(&effect, color.as_deref())?;
                let mut daemon = Daemon::connect()?;
                let profile = daemon.state()?.active_profile;
                daemon.edit(Edit::SetEffect { profile, effect })
            }
        },
        CliCommand::Brightness { level: brightness } => {
            let mut daemon = Daemon::connect()?;
            let profile = daemon.state()?.active_profile;
            daemon.edit(Edit::SetBrightness {
                profile,
                brightness,
            })
        }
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
        "active_profile": state.active_profile,
        "unsaved": state.unsaved,
        "config_error": config_error,
        "problems": problems,
        "key_delays": key_delays,
    }))
}

fn profile_command(operation: ProfileOperation) -> Result<()> {
    match operation {
        ProfileOperation::List => {
            let (config, state) = Daemon::connect()?.settings()?;
            let profiles: Vec<_> = config
                .profiles
                .values()
                .map(|profile| json!({ "name": profile.name, "linked_app": profile.linked_app }))
                .collect();
            print_json(&json!({
                "active": state.active_profile,
                "default": config.default_profile,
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
    let exported = bundle::export(&config, name)?;
    let toml = bundle::to_toml(&exported).map_err(anyhow::Error::msg)?;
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

    let entries = match bundle::parse(&text).map_err(anyhow::Error::msg)? {
        ImportSource::Bundle(mut bundle) => {
            if let Some(new_name) = rename {
                bundle.profile.name = new_name;
            }
            vec![(bundle.profile, bundle.macros)]
        }
        ImportSource::Config(entries) => {
            if rename.is_some() {
                bail!("--rename only applies to single-profile export files");
            }
            entries
        }
    };

    // A save writes the whole live config, including edits that the user has not saved.
    let mut daemon = Daemon::connect()?;
    let had_unsaved = daemon.state()?.unsaved;

    // One refused profile does not keep the others out.
    let total = entries.len();
    let mut failures = Vec::new();
    for (profile, macros) in entries {
        let name = profile.name.clone();
        let macro_count = macros.len();
        let import = Request::Edit(Edit::ImportProfile {
            profile,
            macros,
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
            failures
                .iter()
                .map(ProfileName::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    Ok(())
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
