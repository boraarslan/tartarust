//! Starts a link when the keypad is there and starts it again when it ends.

use std::convert::Infallible;
use std::io;
use std::sync::mpsc::Sender;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::io::unix::AsyncFd;
use tokio::sync::watch;
use tokio::time::Instant;
use udev::{EventType, MonitorBuilder, MonitorSocket};

use tartarust_hid::{AnalogReader, ControlNode, HidError, HidrawNode, Transport};
use tartarust_ipc::Problem;
use tartarust_ipc::config::InputMode;

use crate::input::{self, BOOT_INTERFACE, NKRO_INTERFACE};
use crate::ipc_server::{EngineMessage, Pressures};
use crate::link::{Link, LinkEnd, LinkParts};

/// How long the end of the daemon waits for the keypad.
const STOP_DEADLINE: Duration = Duration::from_secs(2);

/// Returns `None` as long as not every node of the keypad is there.
pub fn find_keypad(
    mode: InputMode,
    pressures: &watch::Sender<Pressures>,
) -> Result<Option<LinkParts<HidrawNode>>> {
    let nodes = input::find_keyboards()?;
    let is_complete = [BOOT_INTERFACE, NKRO_INTERFACE]
        .iter()
        .all(|interface| nodes.iter().any(|node| node.interface == Some(*interface)));
    if !is_complete {
        return Ok(None);
    }

    // Opened before the mode is set, or the first reports are lost.
    let reader = match mode {
        InputMode::Digital => None,
        InputMode::Analog => match AnalogReader::open() {
            Ok(reader) => Some(reader),
            Err(HidError::DeviceNotFound) => return Ok(None),
            Err(error) => return Err(error).context("opening the pressure reports"),
        },
    };
    let transport = match Transport::open() {
        Ok(transport) => transport,
        Err(HidError::DeviceNotFound) => return Ok(None),
        Err(error) => return Err(error).context("opening the control node"),
    };
    Ok(Some(LinkParts {
        transport,
        nodes,
        reader,
        pressures: pressures.clone(),
        grab: input::grab,
    }))
}

/// Tells when device nodes appear, after udev has set their access rights.
pub struct Hotplug {
    /// `None` without udev. Then only the retries find a keypad.
    monitor: Option<AsyncFd<MonitorSocket>>,
}

impl Hotplug {
    /// Needs a tokio runtime.
    // The replacement of `AsyncFd::new` is `unsafe`, which this crate forbids. What it asks for holds: the
    // socket keeps its file descriptor open until it is dropped.
    #[expect(deprecated)]
    pub fn listen() -> Self {
        let monitor = MonitorBuilder::new()
            .and_then(|builder| builder.match_subsystem("hidraw"))
            .and_then(|builder| builder.match_subsystem("input"))
            // For /dev/uinput.
            .and_then(|builder| builder.match_subsystem("misc"))
            .and_then(MonitorBuilder::listen)
            .and_then(AsyncFd::new);
        if let Err(error) = &monitor {
            tracing::error!(%error, "cannot watch for devices; a replug will not be noticed");
        }
        Hotplug {
            monitor: monitor.ok(),
        }
    }

    /// Has to be waited for all the time. When too many events lie unread, the kernel drops every new
    /// one, also after this has read some of them.
    pub async fn wait(&mut self) {
        let Some(monitor) = &self.monitor else {
            return std::future::pending().await;
        };
        loop {
            let mut ready = match monitor.readable().await {
                Ok(ready) => ready,
                Err(error) => {
                    tracing::error!(%error, "cannot watch for devices any more");
                    return std::future::pending().await;
                }
            };
            let has_new_node = monitor
                .get_ref()
                .iter()
                .filter(|event| matches!(event.event_type(), EventType::Add | EventType::Change))
                .count()
                > 0;
            ready.clear_ready();
            if has_new_node {
                return;
            }
        }
    }
}

pub struct Supervisor<Node, Find>
where
    Node: ControlNode + Send + 'static,
    Find: FnMut(InputMode) -> Result<Option<LinkParts<Node>>>,
{
    find: Find,
    mode: InputMode,
    engine_sender: Sender<EngineMessage>,
    link: Option<(Link, Instant)>,
    retry_at: Option<Instant>,
    history: LinkHistory,
    last_failure: Option<String>,
}

impl<Node, Find> Supervisor<Node, Find>
where
    Node: ControlNode + Send + 'static,
    Find: FnMut(InputMode) -> Result<Option<LinkParts<Node>>>,
{
    pub fn new(find: Find, mode: InputMode, engine_sender: Sender<EngineMessage>) -> Self {
        Supervisor {
            find,
            mode,
            engine_sender,
            link: None,
            retry_at: None,
            history: LinkHistory::default(),
            last_failure: None,
        }
    }

    /// Start it only when the virtual keyboard exists, or keys are lost.
    pub async fn run(&mut self, mut hotplug: impl AsyncFnMut()) -> Infallible {
        self.try_start_and_report();
        loop {
            let link_ended = async {
                match &mut self.link {
                    Some((link, _)) => link.ended().await,
                    None => std::future::pending().await,
                }
            };
            let retry_is_due = async {
                match self.retry_at {
                    Some(retry_at) => tokio::time::sleep_until(retry_at).await,
                    None => std::future::pending().await,
                }
            };

            tokio::select! {
                end = link_ended => self.on_link_end(end),
                () = retry_is_due => self.try_start_and_report(),
                () = hotplug() => {
                    if self.link.is_none() && let Err(error) = self.try_start() {
                        // Normal while the other nodes of the keypad are still being set up.
                        tracing::debug!("cannot use the keypad yet: {error:#}");
                    }
                }
            }
        }
    }

    pub async fn stop(&mut self) {
        let Some((link, _)) = &mut self.link else {
            return;
        };
        link.request_stop();
        if tokio::time::timeout(STOP_DEADLINE, link.ended())
            .await
            .is_err()
        {
            tracing::error!("the keypad did not answer in time; it may be silent until a replug");
        }
    }

    fn try_start_and_report(&mut self) {
        let Err(error) = self.try_start() else {
            self.last_failure = None;
            return;
        };
        let reason = format!("{error:#}");
        // It tries again every second, for hours if another program has the keypad.
        if self.last_failure.as_ref() != Some(&reason) {
            tracing::warn!("cannot use the keypad yet: {reason}");
            self.report(reason.clone());
        }
        self.last_failure = Some(reason);
    }

    fn report(&self, reason: String) {
        let problem = Problem::KeypadUnusable { reason };
        let _ = self.engine_sender.send(EngineMessage::Problem(problem));
    }

    fn try_start(&mut self) -> Result<()> {
        self.retry_at = None;
        let mode = match self.history.keeps_driver_mode() {
            true => self.mode,
            false => InputMode::Digital,
        };
        match (self.find)(mode) {
            Ok(Some(parts)) => {
                let link = Link::spawn(parts, self.engine_sender.clone());
                self.link = Some((link, Instant::now()));
                Ok(())
            }
            Ok(None) => {
                let _ = self.engine_sender.send(EngineMessage::KeypadAbsent);
                Ok(())
            }
            Err(error) => {
                self.retry_at = Some(Instant::now() + self.history.pause());
                Err(error)
            }
        }
    }

    fn on_link_end(&mut self, end: LinkEnd) {
        let Some((_, started_at)) = self.link.take() else {
            return;
        };
        let kept_driver_mode = self.history.keeps_driver_mode();
        self.history
            .on_link_end(started_at.elapsed(), end.was_in_driver_mode);
        if let Err(error) = end.outcome {
            tracing::warn!("the keypad's link ended: {error:#}");
            // The first time it is most likely an unplug.
            if self.history.short_links > 1 {
                self.report(format!("{error:#}"));
            }
        }
        if kept_driver_mode && !self.history.keeps_driver_mode() {
            tracing::error!(
                "the keypad disconnects in DRIVER mode; its grid now works without pressure"
            );
        }
        self.retry_at = Some(Instant::now() + self.history.pause());
    }
}

/// Keeps a link that fails at once from being started without a pause.
#[derive(Default)]
pub struct LinkHistory {
    short_links: u32,
    /// OpenRazer users report keypads that reconnect whenever DRIVER mode is set.
    losses_after_driver_mode: u32,
}

impl LinkHistory {
    const GOOD_LINK: Duration = Duration::from_secs(10);
    /// Short, so that a loose cable does not count.
    const LOSS_AFTER_DRIVER_MODE: Duration = Duration::from_secs(1);
    const DRIVER_MODE_ATTEMPTS: u32 = 3;
    const LONGEST_PAUSE: Duration = Duration::from_secs(30);

    pub fn on_link_end(&mut self, lasted: Duration, was_in_driver_mode: bool) {
        self.short_links = match lasted < Self::GOOD_LINK {
            true => self.short_links.saturating_add(1),
            false => 0,
        };
        if was_in_driver_mode && lasted < Self::LOSS_AFTER_DRIVER_MODE {
            self.losses_after_driver_mode += 1;
        } else if lasted >= Self::GOOD_LINK {
            self.losses_after_driver_mode = 0;
        }
    }

    pub fn pause(&self) -> Duration {
        let doublings = self.short_links.saturating_sub(1).min(5);
        Duration::from_secs(1 << doublings).min(Self::LONGEST_PAUSE)
    }

    fn keeps_driver_mode(&self) -> bool {
        self.losses_after_driver_mode < Self::DRIVER_MODE_ATTEMPTS
    }
}

/// Tries again until `/dev/uinput` can be used, for example after the udev rule was installed.
pub async fn create_virtual_keyboard<Keyboard>(
    mut create: impl FnMut() -> io::Result<Keyboard>,
    mut hotplug: impl AsyncFnMut(),
    engine_sender: &Sender<EngineMessage>,
) -> Keyboard {
    const RETRY_PAUSE: Duration = Duration::from_secs(10);
    let mut is_first_failure = true;
    loop {
        match create() {
            Ok(keyboard) => return keyboard,
            Err(error) if is_first_failure => {
                tracing::error!(%error, "cannot create the virtual keyboard; is the udev rule installed?");
                is_first_failure = false;
                let reason = error.to_string();
                let problem = Problem::NoVirtualKeyboard { reason };
                let _ = engine_sender.send(EngineMessage::Problem(problem));
            }
            Err(_) => {}
        }
        let _ = tokio::time::timeout(RETRY_PAUSE, hotplug()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seconds(count: u64) -> Duration {
        Duration::from_secs(count)
    }

    #[test]
    fn the_pause_grows_until_a_link_lasts() {
        let mut history = LinkHistory::default();
        let mut pauses = Vec::new();
        for _ in 0..7 {
            history.on_link_end(seconds(1), false);
            pauses.push(history.pause().as_secs());
        }
        assert_eq!(pauses, [1, 2, 4, 8, 16, 30, 30]);

        history.on_link_end(seconds(10), false);
        assert_eq!(history.pause(), seconds(1));
    }

    #[test]
    fn driver_mode_is_given_up_after_three_quick_losses_in_a_row() {
        let quick = Duration::from_millis(300);
        let mut history = LinkHistory::default();
        history.on_link_end(quick, true);
        history.on_link_end(quick, true);
        history.on_link_end(seconds(60), true);
        history.on_link_end(quick, true);
        history.on_link_end(quick, true);
        history.on_link_end(seconds(2), true);
        assert!(history.keeps_driver_mode());
        history.on_link_end(quick, true);
        assert!(!history.keeps_driver_mode());

        // A normal unplug later is a reason to try again.
        history.on_link_end(seconds(60), false);
        assert!(history.keeps_driver_mode());
    }
}
