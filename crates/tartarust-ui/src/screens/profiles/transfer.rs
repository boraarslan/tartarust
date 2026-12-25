use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use gpui::{AsyncApp, Entity};
use tartarust_ipc::bundle::{self, Bundle, Import};
use tartarust_ipc::{Edit, MacroName, ProfileName};

use crate::model::AppState;
use crate::store;

pub const OVERWRITE_LABEL: &str = "Overwrite existing";

const FILE_TIMEOUT: Duration = Duration::from_secs(10);
const FILE_POLL_INTERVAL: Duration = Duration::from_millis(20);

pub struct ImportOptions {
    /// Only allowed for a file with a single profile.
    pub rename: Option<ProfileName>,
    pub overwrite: bool,
}

pub async fn export_profile(
    store: &Entity<AppState>,
    name: ProfileName,
    file_path: &str,
    overwrite: bool,
    context: &mut AsyncApp,
) -> Result<String, String> {
    let path = parse_path(file_path).ok_or("enter a destination path")?;
    let exported = store
        .read_with(context, |state, _| Bundle::of(&state.config, &name))
        .map_err(|refusal| refusal.to_string())?;
    let contents = exported.to_toml();

    let target = path.clone();
    run_file_operation("writing the bundle", context, move || {
        write_bundle(&target, &contents, overwrite)
    })
    .await??;
    Ok(format!(
        "Exported “{name}” ({} macro(s)) to {}",
        exported.macros.len(),
        path.display()
    ))
}

pub async fn read_import(file_path: &str, context: &mut AsyncApp) -> Result<Import, String> {
    let path = parse_path(file_path).ok_or("enter a file path")?;
    let source = path.clone();
    let contents = run_file_operation("reading the file", context, move || {
        fs::read_to_string(&source)
    })
    .await?
    .map_err(|error| format!("reading {}: {error}", path.display()))?;

    bundle::parse(&contents)
}

pub async fn import_profiles(
    store: &Entity<AppState>,
    mut import: Import,
    options: ImportOptions,
    context: &mut AsyncApp,
) -> Result<String, String> {
    if let Some(new_name) = options.rename {
        let [bundle] = &mut import.bundles[..] else {
            return Err("another name needs a file with a single profile".into());
        };
        bundle.name = new_name;
    }
    let additions = additions(&import);
    let imported = send_imports(store, import.bundles, options.overwrite, context).await?;
    let mut note = format!("Imported {imported} profile(s) — press Save to keep");
    for addition in additions {
        note = format!("{note}. {addition}");
    }
    Ok(note)
}

/// What else the user should know about a file.
pub fn additions(import: &Import) -> Vec<String> {
    let macro_names: Vec<_> = import
        .macro_names()
        .into_iter()
        .map(MacroName::as_str)
        .collect();
    let left_out: Vec<_> = import.left_out.iter().map(ProfileName::as_str).collect();
    let additions = [
        ("Macros that type keys", macro_names),
        ("Left out, because they are for the Naga", left_out),
    ];
    let additions = additions.into_iter().filter(|(_, names)| !names.is_empty());
    additions
        .map(|(label, names)| format!("{label}: {}", names.join(", ")))
        .collect()
}

/// A refused profile does not stop the ones after it. Returns how many were imported.
async fn send_imports(
    store: &Entity<AppState>,
    bundles: Vec<Bundle>,
    overwrite: bool,
    context: &mut AsyncApp,
) -> Result<usize, String> {
    let mut imported = 0;
    let mut failures = Vec::new();
    for bundle in bundles {
        let name = bundle.name.clone();
        let import = Edit::ImportProfile {
            name: bundle.name,
            profile: bundle.profile,
            macros: bundle.macros,
            overwrite,
        };
        match store::edit_and_wait(store, import, context).await {
            Ok(Ok(())) => imported += 1,
            Ok(Err(refusal)) => failures.push(format!("“{name}”: {refusal}")),
            Err(_) => {
                failures.push(format!("“{name}”: the daemon is offline — import aborted"));
                break;
            }
        }
    }

    if failures.is_empty() {
        Ok(imported)
    } else if imported > 0 {
        Err(format!(
            "imported {imported}, but {} failed — {} (press Save to keep the imported ones)",
            failures.len(),
            failures.join("; ")
        ))
    } else {
        Err(failures.join("; "))
    }
}

/// Set for as long as a file operation runs, even one whose caller stopped waiting.
static FILE_OPERATION_RUNNING: AtomicBool = AtomicBool::new(false);

/// Clears the flag on a panic as well, which would otherwise block every later attempt.
struct FileOperationGuard;

impl Drop for FileOperationGuard {
    fn drop(&mut self) {
        FILE_OPERATION_RUNNING.store(false, Ordering::Release);
    }
}

/// Runs a blocking operation and stops waiting for it after [`FILE_TIMEOUT`], because a
/// dead network mount can block forever.
///
/// It gets its own thread, since GPUI's background pool is small and shared with the
/// IPC. GPUI has no timeout helper, so the result is polled for.
async fn run_file_operation<Output: Send + 'static>(
    description: &'static str,
    context: &AsyncApp,
    operation: impl FnOnce() -> Output + Send + 'static,
) -> Result<Output, String> {
    if FILE_OPERATION_RUNNING.swap(true, Ordering::AcqRel) {
        return Err(format!(
            "cannot start {description}: an earlier file operation is still blocked — \
             the path may be on a hung mount, so wait for it or restart the app"
        ));
    }

    let (output_sender, output_receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let output = {
            let _guard = FileOperationGuard;
            operation()
        };
        // After the guard is gone, or the next attempt could still be refused.
        let _ = output_sender.send(output);
    });

    let started = Instant::now();
    loop {
        if let Ok(output) = output_receiver.try_recv() {
            return Ok(output);
        }
        if started.elapsed() >= FILE_TIMEOUT {
            return Err(format!(
                "{description} timed out after {}s",
                FILE_TIMEOUT.as_secs()
            ));
        }
        context
            .background_executor()
            .timer(FILE_POLL_INTERVAL)
            .await;
    }
}

fn write_bundle(path: &Path, contents: &str, overwrite: bool) -> Result<(), String> {
    let describe = |error| format!("writing {}: {error}", path.display());
    if overwrite {
        return fs::write(path, contents).map_err(describe);
    }

    // `create_new` cannot race with another program, unlike checking first.
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file.write_all(contents.as_bytes()).map_err(describe),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Err(format!(
            "{} already exists — toggle “{OVERWRITE_LABEL}” to replace it",
            path.display()
        )),
        Err(error) => Err(describe(error)),
    }
}

fn parse_path(entered: &str) -> Option<PathBuf> {
    let entered = entered.trim();
    (!entered.is_empty()).then(|| expand_tilde(entered))
}

fn expand_tilde(path: &str) -> PathBuf {
    // An empty HOME would make the path relative to the working directory.
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    match (home, path.strip_prefix('~')) {
        (Some(home), Some("")) => PathBuf::from(home),
        // `join` drops the base when the other side starts with a slash.
        (Some(home), Some(rest)) if rest.starts_with('/') => {
            Path::new(&home).join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(path),
    }
}

pub fn default_export_path(profile_name: &ProfileName) -> String {
    let file_name = profile_name.as_str().replace('/', "-");
    let file_name = match file_name.trim() {
        "" => "profile",
        trimmed => trimmed,
    };
    format!("~/{file_name}.tartarust.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_leading_tilde_expands() {
        let home = PathBuf::from(std::env::var_os("HOME").expect("tests need HOME"));
        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/x/y.toml"), home.join("x/y.toml"));
        assert_eq!(expand_tilde("~//x/y.toml"), home.join("x/y.toml"));
        for unchanged in ["/tmp/~/x.toml", "~user/x.toml", "x.toml"] {
            assert_eq!(expand_tilde(unchanged), PathBuf::from(unchanged));
        }
    }

    #[test]
    fn the_suggested_export_path_is_a_single_file_in_home() {
        assert_eq!(
            default_export_path(&"MMO Grind".into()),
            "~/MMO Grind.tartarust.toml"
        );
        assert_eq!(default_export_path(&"a/b".into()), "~/a-b.tartarust.toml");
        assert_eq!(
            default_export_path(&"  ".into()),
            "~/profile.tartarust.toml"
        );
    }
}
