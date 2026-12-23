mod service;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use clap::{Parser, Subcommand};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use tartarust_ipc::bundle::ImportSource;
use tartarust_ipc::model::{Effect, LightingState, Rgb};
use tartarust_ipc::{Request, Response};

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

    /// Liveness check.
    Ping,
    /// Show daemon + device info (firmware, serial, connection, key delays).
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
        name: String,
    },
    /// Export a profile (and the macros it references) as portable TOML.
    Export {
        /// Profile name.
        name: String,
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
        rename: Option<String>,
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
        name: String,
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
    let command_line = CommandLine::parse();
    match command_line.command {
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
        other => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .context("building runtime")?
            .block_on(socket_command(other)),
    }
}

async fn socket_command(command: CliCommand) -> Result<()> {
    let socket = tartarust_ipc::socket_path();
    match command {
        CliCommand::Ping => {
            print_response(send(&socket, &Request::Ping).await?);
        }
        CliCommand::Service { command } => service::run(command, &socket).await?,
        CliCommand::Info => {
            print_response(send(&socket, &Request::GetDeviceInfo).await?);
            print_response(send(&socket, &Request::GetKeyDelays).await?);
        }
        CliCommand::Profile { operation } => match operation {
            ProfileOperation::List => print_response(send(&socket, &Request::ListProfiles).await?),
            ProfileOperation::Switch { name } => {
                print_response(send(&socket, &Request::SwitchProfile { name }).await?)
            }
            ProfileOperation::Export { name, output } => {
                export_profile(&socket, name, output).await?
            }
            ProfileOperation::Save => {
                print_response(send(&socket, &Request::SaveProfile { name: None }).await?)
            }
            ProfileOperation::Import {
                file,
                rename,
                force,
                no_save,
            } => import_profiles(&socket, &file, rename, force, no_save).await?,
        },
        CliCommand::Lighting { operation } => match operation {
            LightingOperation::Get => {
                print_response(send(&socket, &Request::GetLighting { profile: None }).await?)
            }
            LightingOperation::Set { effect, color } => {
                // Before any round-trip, so a bad --color errors even with no daemon running.
                let effect = build_effect(&effect, color.as_deref())?;
                let brightness = match send(&socket, &Request::GetLighting { profile: None })
                    .await?
                {
                    Response::Lighting(state) => state.brightness,
                    Response::Error { message } => bail!("querying current lighting: {message}"),
                    other => {
                        bail!("unexpected daemon reply: {other:?} — daemon/CLI version mismatch?")
                    }
                };
                print_response(
                    send(
                        &socket,
                        &Request::SetLighting {
                            profile: None,
                            lighting: LightingState { effect, brightness },
                        },
                    )
                    .await?,
                );
            }
        },
        CliCommand::Brightness { level } => {
            print_response(send(&socket, &Request::SetBrightness { level }).await?);
        }
        CliCommand::AutoSwitch { state } => {
            let enabled = state == "on";
            print_response(send(&socket, &Request::SetAutoSwitch { enabled }).await?);
        }
        CliCommand::Macro { operation } => match operation {
            MacroOperation::List => print_response(send(&socket, &Request::ListMacros).await?),
            MacroOperation::Get { name } => {
                print_response(send(&socket, &Request::GetMacro { name }).await?)
            }
        },
        CliCommand::Discover
        | CliCommand::DiscoverKeys
        | CliCommand::RestoreNormal
        | CliCommand::Run { .. } => unreachable!(),
    }
    Ok(())
}

/// Without `--output`, stdout carries only the TOML so it can be piped.
async fn export_profile(socket: &Path, name: String, output: Option<PathBuf>) -> Result<()> {
    match send(socket, &Request::ExportProfile { name: name.clone() }).await? {
        Response::ProfileExport(bundle) => {
            let toml = tartarust_ipc::bundle::to_toml(&bundle).map_err(anyhow::Error::msg)?;
            match output {
                Some(path) if path != Path::new("-") => {
                    std::fs::write(&path, &toml)
                        .with_context(|| format!("writing {}", path.display()))?;
                    println!(
                        "exported profile `{name}` ({} macro(s)) to {}",
                        bundle.macros.len(),
                        path.display()
                    );
                }
                _ => print!("{toml}"),
            }
            Ok(())
        }
        Response::Error { message } => {
            eprintln!("error: {message}");
            std::process::exit(1);
        }
        other => bail!("unexpected daemon reply: {other:?} — daemon/CLI version mismatch?"),
    }
}

async fn import_profiles(
    socket: &Path,
    file: &Path,
    rename: Option<String>,
    force: bool,
    no_save: bool,
) -> Result<()> {
    let text = if file == Path::new("-") {
        std::io::read_to_string(std::io::stdin()).context("reading stdin")?
    } else {
        std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?
    };

    let entries = match tartarust_ipc::bundle::parse(&text).map_err(anyhow::Error::msg)? {
        ImportSource::Bundle(bundle) => vec![(bundle.profile, bundle.macros)],
        ImportSource::Config(entries) => {
            if rename.is_some() {
                bail!("--rename only applies to single-profile export files");
            }
            entries
        }
    };

    // SaveProfile persists the whole live config, including session edits the user has not saved, so
    // record whether there were any before importing.
    let had_unsaved = match send(socket, &Request::GetStatus).await? {
        Response::Status(status) => status.unsaved_changes,
        Response::Error { message } => bail!("querying daemon status: {message}"),
        other => bail!("unexpected daemon reply: {other:?} — daemon/CLI version mismatch?"),
    };

    // A failure must not skip the save below: the profiles that did import are live but unsaved. So a
    // transport error breaks out of the loop instead of returning with `?`.
    let total = entries.len();
    let mut imported = 0usize;
    let mut failures = Vec::new();
    let mut remaining = entries.into_iter();
    for (profile, macros) in remaining.by_ref() {
        let shown = rename.clone().unwrap_or_else(|| profile.name.clone());
        let macro_count = macros.len();
        match send(
            socket,
            &Request::ImportProfile {
                profile,
                macros,
                rename: rename.clone(),
                overwrite: force,
            },
        )
        .await
        {
            Ok(Response::Ack) => {
                println!("imported profile `{shown}` ({macro_count} macro(s))");
                imported += 1;
            }
            Ok(Response::Error { message }) => {
                eprintln!("error: importing `{shown}`: {message}");
                failures.push(shown);
            }
            Ok(other) => {
                eprintln!(
                    "error: importing `{shown}`: unexpected daemon reply: {other:?} — \
                     daemon/CLI version mismatch?"
                );
                failures.push(shown);
                break;
            }
            Err(error) => {
                eprintln!("error: importing `{shown}`: {error:#}");
                failures.push(shown);
                break;
            }
        }
    }

    if imported > 0 {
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
            match send(socket, &Request::SaveProfile { name: None }).await {
                Ok(Response::Error { message }) => {
                    bail!("import applied but saving the config failed: {message}")
                }
                Ok(_) => println!("saved to the daemon's config"),
                Err(error) => bail!(
                    "import applied but saving failed: {error:#} — the imported profile(s) are \
                     live but unsaved"
                ),
            }
        }
    }

    let unattempted: Vec<String> = remaining.map(|(profile, _)| profile.name).collect();
    if !failures.is_empty() || !unattempted.is_empty() {
        let mut message = format!(
            "{} of {total} profile(s) failed to import: {}",
            failures.len(),
            failures.join(", ")
        );
        if !unattempted.is_empty() {
            message.push_str(&format!(
                "; {} profile(s) not attempted after the error: {}",
                unattempted.len(),
                unattempted.join(", ")
            ));
        }
        bail!(message);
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

fn print_response(response: Response) {
    match response {
        Response::Error { message } => {
            eprintln!("error: {message}");
            std::process::exit(1);
        }
        other => {
            println!(
                "{}",
                serde_json::to_string_pretty(&other).unwrap_or_else(|_| format!("{other:?}"))
            );
        }
    }
}

/// Generous because a degraded device can hold a reply for several seconds while the daemon retries
/// hidraw ioctls.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);

async fn send(socket: &Path, request: &Request) -> Result<Response> {
    tokio::time::timeout(SEND_TIMEOUT, async {
        let stream = UnixStream::connect(socket).await.with_context(|| {
            format!(
                "connecting to daemon at {} — is it running? (`tartarust run`)",
                socket.display()
            )
        })?;

        let (read_half, mut write_half) = stream.into_split();
        let mut line = serde_json::to_string(request)?;
        line.push('\n');
        write_half.write_all(line.as_bytes()).await?;
        write_half.flush().await?;

        let mut reader = BufReader::new(read_half).lines();
        match reader.next_line().await? {
            Some(reply) => Ok(serde_json::from_str(&reply)?),
            None => bail!("daemon closed the connection without replying"),
        }
    })
    .await
    .map_err(|_| {
        anyhow!(
            "daemon did not reply within {}s — is it wedged?",
            SEND_TIMEOUT.as_secs()
        )
    })?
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
