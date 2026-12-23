use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use crate::ipc_server::EngineMessage;

const DEBOUNCE: Duration = Duration::from_millis(75);

pub trait FocusSource {
    /// Blocks until there is a focus state to report. An empty class means no
    /// window is focused; `None` means the source is finished.
    fn next(&mut self) -> Option<String>;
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
    std::thread::Builder::new()
        .name("tartarust-appfocus".into())
        .spawn(move || match backend {
            Backend::Hyprland => run_loop(HyprlandSource::new(), &engine_sender),
            Backend::X11 => run_loop(X11Source::default(), &engine_sender),
            Backend::None => {}
        })
        .expect("spawning app-focus thread");
}

pub fn run_loop<Source: FocusSource + Send + 'static>(
    source: Source,
    engine_sender: &Sender<EngineMessage>,
) {
    let class_receiver = drain_source(source);
    let mut last_emitted: Option<String> = None;

    while let Ok(mut class) = class_receiver.recv() {
        let deadline = Instant::now() + DEBOUNCE;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match class_receiver.recv_timeout(remaining) {
                Ok(newer) => class = newer,
                Err(_) => break,
            }
        }

        if last_emitted.as_deref() == Some(class.as_str()) {
            continue;
        }
        last_emitted = Some(class.clone());
        if engine_sender
            .send(EngineMessage::FocusedApp(class))
            .is_err()
        {
            return;
        }
    }
}

/// Drains the source on a helper thread, so its blocking `next` does not stall
/// the debounce window.
fn drain_source<Source: FocusSource + Send + 'static>(
    mut source: Source,
) -> std::sync::mpsc::Receiver<String> {
    let (class_sender, class_receiver) = std::sync::mpsc::channel::<String>();
    std::thread::Builder::new()
        .name("tartarust-appfocus-src".into())
        .spawn(move || {
            while let Some(class) = source.next() {
                if class_sender.send(class).is_err() {
                    return;
                }
            }
        })
        .expect("spawning focus-source thread");
    class_receiver
}

pub struct HyprlandSource {
    reader: Option<BufReader<UnixStream>>,
    need_initial: bool,
}

impl HyprlandSource {
    pub fn new() -> Self {
        HyprlandSource {
            reader: None,
            need_initial: true,
        }
    }

    fn socket_path() -> Option<std::path::PathBuf> {
        let instance_signature = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
        let runtime_directory = std::env::var_os("XDG_RUNTIME_DIR")?;
        Some(
            std::path::Path::new(&runtime_directory)
                .join("hypr")
                .join(instance_signature)
                .join(".socket2.sock"),
        )
    }

    fn ensure_connected(&mut self) {
        while self.reader.is_none() {
            let Some(path) = Self::socket_path() else {
                std::thread::sleep(Duration::from_secs(2));
                continue;
            };
            match UnixStream::connect(&path) {
                Ok(stream) => {
                    tracing::debug!(path = %path.display(), "connected to Hyprland event socket");
                    self.reader = Some(BufReader::new(stream));
                    self.need_initial = true;
                }
                Err(error) => {
                    tracing::debug!(?error, "Hyprland socket connect failed; retrying");
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
    }
}

impl Default for HyprlandSource {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusSource for HyprlandSource {
    fn next(&mut self) -> Option<String> {
        loop {
            self.ensure_connected();

            // socket2 only delivers changes, so the current focus is sampled once
            // after every connect.
            if self.need_initial {
                self.need_initial = false;
                if let Some(class) = hyprctl_current_class() {
                    return Some(class);
                }
            }

            let reader = self.reader.as_mut().expect("connected above");
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => {
                    // A compositor restart closes the socket. Returning `None`
                    // would end auto-switching for the rest of the session.
                    tracing::debug!("Hyprland socket closed; reconnecting");
                    self.reader = None;
                    continue;
                }
                Ok(_) => {
                    if let Some(parsed) = parse_hyprland_line(line.trim_end()) {
                        return Some(parsed.unwrap_or_default());
                    }
                }
                Err(error) => {
                    tracing::debug!(?error, "Hyprland socket read error; reconnecting");
                    self.reader = None;
                    continue;
                }
            }
        }
    }
}

/// Line form is `activewindow>>CLASS,TITLE`, where only the title can contain a
/// comma. `Some(None)` means focus was cleared; `None` means another event.
pub fn parse_hyprland_line(line: &str) -> Option<Option<String>> {
    let rest = line.strip_prefix("activewindow>>")?;
    let class = rest.split(',').next().unwrap_or("");
    if class.is_empty() {
        Some(None)
    } else {
        Some(Some(class.to_string()))
    }
}

fn hyprctl_current_class() -> Option<String> {
    let output = std::process::Command::new("hyprctl")
        .args(["-j", "activewindow"])
        .output()
        .ok()?;
    parse_hyprctl_class(&String::from_utf8_lossy(&output.stdout))
}

/// Takes the whole quoted value, because a window class may contain `:`.
pub fn parse_hyprctl_class(json: &str) -> Option<String> {
    let after_key = json.split("\"class\"").nth(1)?;
    let open = after_key.find('"')?;
    let rest = &after_key[open + 1..];
    let close = rest.find('"')?;
    let value = &rest[..close];
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Under pure Wayland the X11 root may not track `_NET_ACTIVE_WINDOW`.
pub struct X11Source {
    interval: Duration,
    first: bool,
}

impl Default for X11Source {
    fn default() -> Self {
        X11Source {
            interval: Duration::from_secs(1),
            first: true,
        }
    }
}

impl FocusSource for X11Source {
    fn next(&mut self) -> Option<String> {
        if self.first {
            self.first = false;
        } else {
            std::thread::sleep(self.interval);
        }
        Some(x11_active_class().unwrap_or_default())
    }
}

fn x11_active_class() -> Option<String> {
    use std::process::Command;
    let output = Command::new("xprop")
        .args(["-root", "_NET_ACTIVE_WINDOW"])
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&output.stdout);
    let window_id = line.rsplit(' ').next()?.trim();
    if window_id.is_empty() || window_id == "0x0" {
        return None;
    }

    let output = Command::new("xprop")
        .args(["-id", window_id, "WM_CLASS"])
        .output()
        .ok()?;
    parse_xprop_wm_class(&String::from_utf8_lossy(&output.stdout))
}

/// Returns the instance name, the first of the two `WM_CLASS` strings.
pub fn parse_xprop_wm_class(xprop_output: &str) -> Option<String> {
    let after = xprop_output.split('=').nth(1)?;
    let first = after.split('"').nth(1)?;
    if first.is_empty() {
        None
    } else {
        Some(first.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn parses_hyprland_activewindow_class() {
        assert_eq!(
            parse_hyprland_line("activewindow>>brave-browser,Some Title - Brave"),
            Some(Some("brave-browser".to_string()))
        );
    }

    #[test]
    fn title_with_commas_does_not_break_class() {
        assert_eq!(
            parse_hyprland_line("activewindow>>code,file.rs, project, branch"),
            Some(Some("code".to_string()))
        );
    }

    #[test]
    fn empty_focus_clears() {
        assert_eq!(parse_hyprland_line("activewindow>>,"), Some(None));
    }

    #[test]
    fn ignores_non_activewindow_lines() {
        assert_eq!(parse_hyprland_line("workspace>>2"), None);
        assert_eq!(parse_hyprland_line("focusedmon>>DP-3,3"), None);
        assert_eq!(parse_hyprland_line("activewindowv2>>564139d5b0d0"), None);
    }

    #[test]
    fn parses_xprop_wm_class_instance() {
        assert_eq!(
            parse_xprop_wm_class(r#"WM_CLASS(STRING) = "brave-browser", "Brave-browser""#),
            Some("brave-browser".to_string())
        );
        assert_eq!(parse_xprop_wm_class("WM_CLASS:  not found."), None);
    }

    #[test]
    fn parses_hyprctl_json_class() {
        let json = r#"{"address":"0x1","class":"brave-browser","title":"x, y","focusHistoryID":0}"#;
        assert_eq!(parse_hyprctl_class(json), Some("brave-browser".to_string()));
        assert_eq!(parse_hyprctl_class(r#"{"class":"","title":""}"#), None);
        assert_eq!(parse_hyprctl_class("{}"), None);
    }

    #[test]
    fn hyprctl_and_socket2_agree_on_a_class_with_a_colon() {
        let class = "org.kde.foo:bar";
        let json = format!(r#"{{"class":"{class}","title":"t"}}"#);
        let from_hyprctl = parse_hyprctl_class(&json);
        let from_socket2 =
            parse_hyprland_line(&format!("activewindow>>{class},Some Title")).flatten();
        assert_eq!(from_hyprctl.as_deref(), Some(class));
        assert_eq!(from_socket2.as_deref(), Some(class));
        assert_eq!(from_hyprctl, from_socket2, "parsers must agree");
    }

    struct MockSource {
        items: std::vec::IntoIter<String>,
        delay: Duration,
    }

    impl MockSource {
        fn new(items: Vec<&str>, delay: Duration) -> Self {
            MockSource {
                items: items
                    .iter()
                    .map(|class| class.to_string())
                    .collect::<Vec<_>>()
                    .into_iter(),
                delay,
            }
        }
    }

    impl FocusSource for MockSource {
        fn next(&mut self) -> Option<String> {
            std::thread::sleep(self.delay);
            self.items.next()
        }
    }

    fn emitted_settled(script: Vec<&str>) -> Vec<String> {
        emitted(script, DEBOUNCE * 3)
    }

    fn emitted(script: Vec<&str>, delay: Duration) -> Vec<String> {
        let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
        let collector = std::thread::spawn(move || {
            engine_receiver
                .into_iter()
                .filter_map(|message| match message {
                    EngineMessage::FocusedApp(class) => Some(class),
                    _ => None,
                })
                .collect::<Vec<_>>()
        });
        run_loop(MockSource::new(script, delay), &engine_sender);
        drop(engine_sender);
        collector.join().unwrap()
    }

    #[test]
    fn loop_dedups_consecutive_same_class() {
        let emitted_classes = emitted_settled(vec!["game", "game", "game", "term"]);
        assert_eq!(
            emitted_classes,
            vec!["game".to_string(), "term".to_string()]
        );
    }

    #[test]
    fn loop_emits_each_distinct_settled_change() {
        let emitted_classes = emitted_settled(vec!["a", "b", "a", "c"]);
        assert_eq!(
            emitted_classes,
            vec![
                "a".to_string(),
                "b".to_string(),
                "a".to_string(),
                "c".to_string()
            ]
        );
    }

    #[test]
    fn loop_propagates_empty_class_as_no_focus() {
        let emitted_classes = emitted_settled(vec!["game", "", "game"]);
        assert_eq!(
            emitted_classes,
            vec!["game".to_string(), String::new(), "game".to_string()]
        );
    }

    #[test]
    fn loop_stops_when_source_ends() {
        assert!(emitted_settled(vec![]).is_empty());
    }

    #[test]
    fn loop_debounces_a_rapid_burst_to_the_last() {
        let emitted_classes = emitted(vec!["a", "b", "c", "final"], Duration::from_millis(1));
        assert_eq!(emitted_classes, vec!["final".to_string()]);
    }
}
