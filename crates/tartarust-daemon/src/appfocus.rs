//! Watches which window has the focus.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tartarust_ipc::{FocusState, WindowClass};

use crate::ipc_server::EngineMessage;

const DEBOUNCE: Duration = Duration::from_millis(75);
const RECONNECT_DELAY: Duration = Duration::from_secs(2);
const REPLY_TIMEOUT: Duration = Duration::from_secs(1);
const X11_INTERVAL: Duration = Duration::from_secs(1);

pub trait FocusSource {
    /// Blocks until there is something to report. `None` means that the source is finished.
    fn next(&mut self) -> Option<FocusState>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    Hyprland,
    X11,
    None,
}

pub fn detect_backend() -> Backend {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        Backend::Hyprland
    } else if std::env::var_os("DISPLAY").is_some() {
        Backend::X11
    } else {
        Backend::None
    }
}

pub fn spawn(engine_sender: Sender<EngineMessage>) {
    let backend = detect_backend();
    tracing::info!(?backend, "app-focus watcher backend");
    thread::Builder::new()
        .name("tartarust-appfocus".into())
        .spawn(move || match backend {
            Backend::Hyprland => {
                let variable = |name| std::env::var_os(name).unwrap_or_default();
                let instance = Path::new(&variable("XDG_RUNTIME_DIR"))
                    .join("hypr")
                    .join(variable("HYPRLAND_INSTANCE_SIGNATURE"));
                run_loop(HyprlandSource::new(instance), &engine_sender);
            }
            Backend::X11 => run_loop(X11Source::default(), &engine_sender),
            Backend::None => {}
        })
        .expect("spawning app-focus thread");
}

pub fn run_loop<Source: FocusSource + Send + 'static>(
    source: Source,
    engine_sender: &Sender<EngineMessage>,
) {
    let focus_receiver = drain_source(source);
    let mut last_emitted = FocusState::default();

    while let Ok(mut focus) = focus_receiver.recv() {
        let deadline = Instant::now() + DEBOUNCE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match focus_receiver.recv_timeout(remaining) {
                Ok(newer) => focus = newer,
                Err(_) => break,
            }
        }

        if last_emitted == focus {
            continue;
        }
        last_emitted = focus.clone();
        if engine_sender.send(EngineMessage::Focus(focus)).is_err() {
            return;
        }
    }
}

/// Drains the source on a helper thread, so its blocking `next` does not stall
/// the debounce window.
fn drain_source<Source: FocusSource + Send + 'static>(
    mut source: Source,
) -> std::sync::mpsc::Receiver<FocusState> {
    let (focus_sender, focus_receiver) = std::sync::mpsc::channel();
    thread::Builder::new()
        .name("tartarust-appfocus-src".into())
        .spawn(move || {
            while let Some(focus) = source.next() {
                if focus_sender.send(focus).is_err() {
                    return;
                }
            }
        })
        .expect("spawning focus-source thread");
    focus_receiver
}

pub struct HyprlandSource {
    /// The directory with the sockets of the instance that the daemon was started in.
    instance: PathBuf,
    events: Option<BufReader<UnixStream>>,
}

impl HyprlandSource {
    pub fn new(instance: PathBuf) -> Self {
        HyprlandSource {
            instance,
            events: None,
        }
    }

    /// Every start of Hyprland makes a new instance next to the others. Without the daemon's own one
    /// the newest that answers is taken.
    fn connect(&mut self) -> Option<FocusState> {
        let entries = fs::read_dir(self.instance.parent()?).ok()?;
        let mut others: Vec<_> = entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                Some((entry.metadata().ok()?.modified().ok()?, entry.path()))
            })
            .collect();
        others.sort();
        let newest_first = others.into_iter().rev().map(|(_, instance)| instance);

        let (instance, events) = [self.instance.clone()]
            .into_iter()
            .chain(newest_first)
            .find_map(|instance| {
                let events = UnixStream::connect(instance.join(".socket2.sock")).ok()?;
                Some((instance, events))
            })?;
        tracing::debug!(instance = %instance.display(), "connected to Hyprland");
        self.events = Some(BufReader::new(events));

        // The event socket only tells changes. This comes after connecting, so that none is missed.
        let last_window = hyprland_window(&instance).unwrap_or_else(|error| {
            tracing::warn!(%error, "Hyprland does not tell which window has the focus");
            None
        });
        Some(FocusState::Watching { last_window })
    }
}

impl FocusSource for HyprlandSource {
    fn next(&mut self) -> Option<FocusState> {
        loop {
            let Some(events) = &mut self.events else {
                if let Some(focus) = self.connect() {
                    return Some(focus);
                }
                thread::sleep(RECONNECT_DELAY);
                continue;
            };

            let mut line = String::new();
            match events.read_line(&mut line) {
                Ok(length) if length > 0 => {
                    if let Some(last_window) = parse_hyprland_line(line.trim_end()) {
                        return Some(FocusState::Watching { last_window });
                    }
                }
                outcome => {
                    tracing::debug!(?outcome, "lost the connection to Hyprland");
                    self.events = None;
                    return Some(FocusState::Unavailable);
                }
            }
        }
    }
}

/// Line form is `activewindow>>CLASS,TITLE`, where only the title can contain a
/// comma. `Some(None)` means focus was cleared; `None` means another event.
fn parse_hyprland_line(line: &str) -> Option<Option<WindowClass>> {
    let (class, _title) = line.strip_prefix("activewindow>>")?.split_once(',')?;
    Some(
        Some(class)
            .filter(|class| !class.is_empty())
            .map(Into::into),
    )
}

/// What `hyprctl -j activewindow` does, but for a given instance.
fn hyprland_window(instance: &Path) -> io::Result<Option<WindowClass>> {
    #[derive(Deserialize)]
    struct Window {
        /// Missing if no window has the focus.
        class: Option<WindowClass>,
    }

    let mut connection = UnixStream::connect(instance.join(".socket.sock"))?;
    connection.set_read_timeout(Some(REPLY_TIMEOUT))?;
    connection.write_all(b"j/activewindow")?;
    let mut reply = Vec::new();
    connection.read_to_end(&mut reply)?;
    let window: Window = serde_json::from_str(&String::from_utf8_lossy(&reply))?;
    Ok(window.class.filter(|class| !class.is_empty()))
}

/// Under pure Wayland the X11 root may not track `_NET_ACTIVE_WINDOW`.
#[derive(Default)]
pub struct X11Source {
    is_started: bool,
}

impl FocusSource for X11Source {
    fn next(&mut self) -> Option<FocusState> {
        if self.is_started {
            thread::sleep(X11_INTERVAL);
        }
        self.is_started = true;

        let Some(root) = xprop(&["-root", "_NET_ACTIVE_WINDOW"]) else {
            return Some(FocusState::Unavailable);
        };
        let window_id = root.rsplit(' ').next().unwrap_or_default().trim();
        let last_window = Some(window_id)
            .filter(|window_id| !matches!(*window_id, "" | "0x0"))
            .and_then(|window_id| xprop(&["-id", window_id, "WM_CLASS"]))
            .and_then(|properties| parse_xprop_wm_class(&properties));
        Some(FocusState::Watching { last_window })
    }
}

/// `None` if `xprop` is missing or cannot reach the X server.
fn xprop(arguments: &[&str]) -> Option<String> {
    let output = Command::new("xprop").args(arguments).output().ok()?;
    let is_answer = output.status.success();
    is_answer.then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Returns the instance name, the first of the two `WM_CLASS` strings.
fn parse_xprop_wm_class(xprop_output: &str) -> Option<WindowClass> {
    let after = xprop_output.split('=').nth(1)?;
    let first = after.split('"').nth(1)?;
    if first.is_empty() {
        None
    } else {
        Some(first.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::mpsc;

    fn window(class: &str) -> FocusState {
        FocusState::Watching {
            last_window: Some(class.into()),
        }
    }

    const NO_WINDOW: FocusState = FocusState::Watching { last_window: None };

    #[test]
    fn hyprland_events_are_read() {
        let class =
            |line| parse_hyprland_line(line).map(|class| class.map(|class| class.to_string()));
        let window = |class: &str| Some(Some(class.to_string()));
        assert_eq!(class("activewindow>>code,file.rs, project"), window("code"));
        assert_eq!(
            class("activewindow>>org.kde.foo:bar,t"),
            window("org.kde.foo:bar")
        );
        assert_eq!(class("activewindow>>,"), Some(None));
        for other in [
            "workspace>>2",
            "focusedmon>>DP-3,3",
            "activewindowv2>>564139d5b0d0",
        ] {
            assert_eq!(class(other), None);
        }
    }

    #[test]
    fn parses_xprop_wm_class_instance() {
        assert_eq!(
            parse_xprop_wm_class(r#"WM_CLASS(STRING) = "brave-browser", "Brave-browser""#),
            Some("brave-browser".into())
        );
        assert_eq!(parse_xprop_wm_class("WM_CLASS:  not found."), None);
    }

    /// Hyprland's directory, removed at the end.
    struct Runtime(PathBuf);

    impl Runtime {
        fn new(test_name: &str) -> Self {
            let name = format!("tartarust-focus-{}-{test_name}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        /// Starts an instance that tells `window` when it is asked. Its events go to the listener.
        fn start(&self, name: &str, window: &'static str) -> UnixListener {
            let instance = self.0.join(name);
            fs::create_dir(&instance).unwrap();
            let requests = UnixListener::bind(instance.join(".socket.sock")).unwrap();
            thread::spawn(move || {
                let (mut connection, _) = requests.accept().unwrap();
                let mut request = [0; 14];
                connection.read_exact(&mut request).unwrap();
                assert_eq!(&request, b"j/activewindow");
                connection.write_all(window.as_bytes()).unwrap();
            });
            UnixListener::bind(instance.join(".socket2.sock")).unwrap()
        }
    }

    impl Drop for Runtime {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Fails instead of waiting forever, because the source never gives up.
    fn next(focus_receiver: &mpsc::Receiver<FocusState>) -> FocusState {
        let time_limit = Duration::from_secs(5);
        focus_receiver.recv_timeout(time_limit).expect("a report")
    }

    #[test]
    fn a_new_hyprland_is_found_after_the_old_one_has_ended() {
        let runtime = Runtime::new("restart");
        let first = runtime.start(
            "first",
            r#"{"address": "0x1", "class": "game", "title": "x, y"}"#,
        );
        let focus = drain_source(HyprlandSource::new(runtime.0.join("first")));
        assert_eq!(next(&focus), window("game"), "had the focus already");
        let (mut events, _) = first.accept().unwrap();
        events
            .write_all(b"workspace>>2\nactivewindow>>,\nactivewindow>>term,~\n")
            .unwrap();
        assert_eq!(next(&focus), NO_WINDOW);
        assert_eq!(next(&focus), window("term"));

        // The sockets of the old one stay behind, as after a crash.
        let second = runtime.start("second", "{}");
        drop(first);
        drop(events);
        assert_eq!(next(&focus), FocusState::Unavailable);
        assert_eq!(next(&focus), NO_WINDOW);
        let (mut events, _) = second.accept().unwrap();
        events.write_all(b"activewindow>>game,Level 2\n").unwrap();
        assert_eq!(next(&focus), window("game"));
    }

    #[test]
    fn the_instance_of_the_daemon_comes_before_newer_ones() {
        let runtime = Runtime::new("nested");
        let _own = runtime.start("own", r#"{"class": "game"}"#);
        // The name decides if both were made within one tick of the clock.
        let _newer = runtime.start("own-nested", r#"{"class": "test"}"#);
        let focus = drain_source(HyprlandSource::new(runtime.0.join("own")));
        assert_eq!(next(&focus), window("game"));
    }

    struct ScriptedSource {
        script: std::vec::IntoIter<FocusState>,
        delay: Duration,
    }

    impl FocusSource for ScriptedSource {
        fn next(&mut self) -> Option<FocusState> {
            thread::sleep(self.delay);
            self.script.next()
        }
    }

    fn emitted(script: Vec<FocusState>, delay: Duration) -> Vec<FocusState> {
        let (engine_sender, engine_receiver) = mpsc::channel();
        let script = script.into_iter();
        run_loop(ScriptedSource { script, delay }, &engine_sender);
        drop(engine_sender);
        engine_receiver
            .into_iter()
            .map(|message| match message {
                EngineMessage::Focus(focus) => focus,
                _ => panic!("the watcher only tells the focus"),
            })
            .collect()
    }

    #[test]
    fn every_settled_change_is_told_once() {
        let lost = || FocusState::Unavailable;
        let script = vec![
            window("game"),
            window("game"),
            NO_WINDOW,
            window("game"),
            lost(),
            lost(),
            window("game"),
        ];
        let expected = vec![
            window("game"),
            NO_WINDOW,
            window("game"),
            lost(),
            window("game"),
        ];
        assert_eq!(emitted(script, DEBOUNCE * 3), expected);
        assert!(emitted(vec![], DEBOUNCE).is_empty());
    }

    /// Hyprland tells every window that has the focus for a moment.
    #[test]
    fn of_a_burst_only_the_last_is_told() {
        let script = vec![
            window("a"),
            NO_WINDOW,
            FocusState::Unavailable,
            window("final"),
        ];
        assert_eq!(emitted(script, Duration::from_millis(1)), [window("final")]);
    }
}
