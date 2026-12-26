use std::fs::{File, TryLockError};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Sender as StdSender;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{oneshot, watch};

use tartarust_ipc::config::Config;
use tartarust_ipc::{
    BUILD_VERSION, DaemonState, Edit, FocusState, Greeting, GreetingReply, KeyDelays,
    MAX_LINE_BYTES, MouseLink, MouseProduct, PROTOCOL_VERSION, Problem, ProfileName, Refusal,
    RemappedDevice, Request, ServerMessage, StoreFailure, StoredSetting,
};
use tartarust_protocol::ANALOG_KEY_COUNT;

use crate::controls::{ControlEvent, LinkKind};
use crate::link::Attachment;
use crate::mouse_link::LinkEvent;
use crate::pipeline::WriteFrame;

/// For a client that did not subscribe.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
/// A client that does not read must not keep its connection.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// The keypad sends up to a thousand pressure reports a second.
const PRESSURE_PAUSE: Duration = Duration::from_millis(16);

pub type Reply = oneshot::Sender<Result<(), Refusal>>;
pub type Pressures = [u8; ANALOG_KEY_COUNT];

pub enum EngineMessage {
    Input {
        event: ControlEvent,
        read_at: Instant,
    },
    Edit(Edit, Reply),
    SelectProfile(RemappedDevice, ProfileName, Reply),
    Save(Reply),
    Discard(Reply),
    GetKeyDelays(oneshot::Sender<KeyDelays>),
    /// The virtual keyboard exists.
    Output(WriteFrame),
    /// The keypad is there, but it is taken over only when no key is held.
    KeyHeld,
    /// The keypad was taken over.
    Attached(Attachment),
    /// The grid sends normal keys instead of pressure.
    PressureLost,
    /// The keypad is gone, and with it the releases of the keys it held.
    Detached,
    /// The system is back from sleep, and every key of the link counts as released.
    Resumed(LinkKind),
    Focus(FocusState),
    SetStored(StoredSetting, Reply),
    SelectDpiStage(u8, Reply),
    /// What a save has written into the mouse, and what not.
    Stored {
        results: Vec<(StoredSetting, Result<(), StoreFailure>)>,
        /// `None` if the save had no light for it.
        light: Option<Result<(), StoreFailure>>,
        reply_sender: Reply,
    },
    PairMouse(Reply),
    UnpairMouse(MouseProduct, Reply),
    MouseLink(MouseLink, LinkEvent),
    /// The engine passes it on after it has published what has changed.
    LinkAnswer {
        outcome: Result<(), Refusal>,
        reply_sender: Reply,
    },
    SaveFinished {
        /// The config that is now on disk, or why it is not.
        outcome: Result<Box<Config>, String>,
        reply_sender: Reply,
    },
    Problem(Problem),
    /// Looking for the keypad found nothing to complain about.
    KeypadAbsent,
    ProgramStarted {
        name: String,
    },
    /// Whether someone else has changed the config file while something is unsaved.
    ConfigEditedByHand(bool),
}

/// Probing, unlinking and binding is check-then-act, so an flock on a sidecar
/// file serializes it: two daemons starting together could otherwise unlink each
/// other's live socket. Keep the returned [`File`] alive to hold the lock.
pub async fn bind(path: &Path) -> Result<(UnixListener, File)> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }

    let lock_path = path.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .with_context(|| format!("opening startup lock {}", lock_path.display()))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => bail!(
            "another tartarust-daemon is starting or already running (lock {} is held)",
            lock_path.display()
        ),
        Err(TryLockError::Error(error)) => {
            return Err(error)
                .with_context(|| format!("locking startup lock {}", lock_path.display()));
        }
    }

    // A socket that accepts a connection is live; one that refuses is a leftover
    // from a crashed daemon.
    if path.exists() {
        match UnixStream::connect(path).await {
            Ok(_) => {
                bail!(
                    "another tartarust-daemon is already running (socket {} is live)",
                    path.display()
                );
            }
            Err(_) => {
                tracing::warn!(path = %path.display(), "removing stale socket");
                std::fs::remove_file(path)
                    .with_context(|| format!("removing stale socket {}", path.display()))?;
            }
        }
    }

    let listener = UnixListener::bind(path)
        .with_context(|| format!("binding IPC socket {}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
        .with_context(|| format!("closing {} to other users", path.display()))?;
    tracing::info!(path = %path.display(), "IPC server listening");
    Ok((listener, lock))
}

/// What a connection can tell its client without asking the engine.
#[derive(Clone)]
pub struct Sources {
    pub engine_sender: StdSender<EngineMessage>,
    pub state: watch::Receiver<Arc<DaemonState>>,
    pub pressures: watch::Receiver<Pressures>,
}

pub async fn serve(listener: UnixListener, sources: Sources) {
    loop {
        match listener.accept().await {
            Ok((stream, _address)) => {
                let connection = Connection::new(stream, sources.clone());
                tokio::spawn(async move {
                    if let Err(error) = connection.run().await {
                        tracing::debug!(%error, "IPC connection closed with error");
                    }
                });
            }
            Err(error) => {
                tracing::error!(?error, "IPC accept failed");
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
    }
}

struct Connection {
    reader: LineReader,
    writer: OwnedWriteHalf,
    sources: Sources,
    is_subscribed: bool,
    /// When the next pressures may be sent. `None` while the client does not want them.
    next_pressures_at: Option<tokio::time::Instant>,
}

impl Connection {
    fn new(stream: UnixStream, sources: Sources) -> Self {
        let (read_half, writer) = stream.into_split();
        Connection {
            reader: LineReader {
                input: BufReader::new(read_half),
                line: Vec::new(),
            },
            writer,
            sources,
            is_subscribed: false,
            next_pressures_at: None,
        }
    }

    async fn run(mut self) -> Result<()> {
        if !self.greet().await? {
            return Ok(());
        }

        loop {
            let next_pressures_at = self.next_pressures_at;
            let pressures = &mut self.sources.pressures;
            let new_pressures = async {
                match next_pressures_at {
                    Some(send_at) => {
                        tokio::time::sleep_until(send_at).await;
                        pressures.changed().await
                    }
                    None => std::future::pending().await,
                }
            };

            tokio::select! {
                changed = self.sources.state.changed(), if self.is_subscribed => {
                    changed?;
                    self.send_state().await?;
                }
                changed = new_pressures => {
                    changed?;
                    self.send_pressures().await?;
                }
                line = self.reader.next_line() => match line? {
                    Some(line) => self.handle(&line).await?,
                    None => return Ok(()),
                },
                () = tokio::time::sleep(IDLE_TIMEOUT), if !self.is_subscribed => return Ok(()),
            }
        }
    }

    /// Returns whether the client speaks the same protocol. Anything but a greeting comes from a
    /// client that is too old to know one, and gets the same answer as one with another number.
    async fn greet(&mut self) -> Result<bool> {
        let line = tokio::time::timeout(IDLE_TIMEOUT, self.reader.next_line()).await??;
        let Some(line) = line else {
            return Ok(false);
        };
        let protocol = PROTOCOL_VERSION;
        let build = BUILD_VERSION.to_string();
        let is_match = matches!(
            serde_json::from_slice(&line),
            Ok(Greeting::Hello {
                protocol: PROTOCOL_VERSION
            })
        );
        let reply = match is_match {
            true => GreetingReply::Welcome { protocol, build },
            false => GreetingReply::VersionMismatch { protocol, build },
        };
        self.write(&reply).await?;
        Ok(is_match)
    }

    async fn handle(&mut self, line: &[u8]) -> Result<()> {
        let outcome = match serde_json::from_slice::<Request>(line) {
            Ok(request) => self.answer(request).await?,
            Err(error) => Err(Refusal::Malformed {
                detail: error.to_string(),
            }),
        };

        // The engine has published the state before it answered.
        if self.is_subscribed && self.sources.state.has_changed()? {
            self.send_state().await?;
        }
        let reply = match outcome {
            Ok(()) => ServerMessage::Done,
            Err(refusal) => ServerMessage::Refused { refusal },
        };
        self.write(&reply).await
    }

    async fn answer(&mut self, request: Request) -> Result<Result<(), Refusal>> {
        match request {
            Request::Subscribe => {
                self.is_subscribed = true;
                self.send_state().await?;
            }
            Request::GetState => self.send_state().await?,
            Request::WatchPressure { enabled } => {
                self.next_pressures_at = enabled.then(tokio::time::Instant::now);
                if enabled {
                    self.send_pressures().await?;
                }
            }
            Request::GetKeyDelays => {
                let (reply_sender, reply) = oneshot::channel();
                let message = EngineMessage::GetKeyDelays(reply_sender);
                let _ = self.sources.engine_sender.send(message);
                let Ok(delays) = reply.await else {
                    return Ok(Err(Refusal::DaemonFailed));
                };
                self.write(&ServerMessage::KeyDelays(delays)).await?;
            }
            Request::Edit(edit) => {
                return Ok(self
                    .ask_engine(|reply| EngineMessage::Edit(edit, reply))
                    .await);
            }
            Request::SelectProfile { device, profile } => {
                let message = |reply| EngineMessage::SelectProfile(device, profile, reply);
                return Ok(self.ask_engine(message).await);
            }
            Request::SetStored(setting) => {
                let to_message = |reply_sender| EngineMessage::SetStored(setting, reply_sender);
                return Ok(self.ask_engine(to_message).await);
            }
            Request::SelectDpiStage { stage } => {
                let to_message = |reply_sender| EngineMessage::SelectDpiStage(stage, reply_sender);
                return Ok(self.ask_engine(to_message).await);
            }
            Request::PairMouse => return Ok(self.ask_engine(EngineMessage::PairMouse).await),
            Request::UnpairMouse { mouse } => {
                let to_message = |reply_sender| EngineMessage::UnpairMouse(mouse, reply_sender);
                return Ok(self.ask_engine(to_message).await);
            }
            Request::Save => return Ok(self.ask_engine(EngineMessage::Save).await),
            Request::Discard => return Ok(self.ask_engine(EngineMessage::Discard).await),
        }
        Ok(Ok(()))
    }

    async fn ask_engine(
        &self,
        message: impl FnOnce(Reply) -> EngineMessage,
    ) -> Result<(), Refusal> {
        let (reply_sender, reply) = oneshot::channel();
        let _ = self.sources.engine_sender.send(message(reply_sender));
        reply.await.unwrap_or(Err(Refusal::DaemonFailed))
    }

    async fn send_state(&mut self) -> Result<()> {
        let state = self.sources.state.borrow_and_update().clone();
        // ponytail: every edit sends all settings, about 20 KB for ten profiles. If macros ever make
        // that slow, send their steps separately.
        self.write(&ServerMessage::State(Box::new((*state).clone())))
            .await
    }

    async fn send_pressures(&mut self) -> Result<()> {
        let pressures = self.sources.pressures.borrow_and_update().to_vec();
        self.next_pressures_at = Some(tokio::time::Instant::now() + PRESSURE_PAUSE);
        self.write(&ServerMessage::Pressure { pressures }).await
    }

    async fn write(&mut self, message: &impl Serialize) -> Result<()> {
        let mut line = serde_json::to_vec(message).expect("messages serialize");
        line.push(b'\n');
        tokio::time::timeout(WRITE_TIMEOUT, self.writer.write_all(&line)).await??;
        Ok(())
    }
}

struct LineReader {
    input: BufReader<OwnedReadHalf>,
    /// What has arrived of the next line. Kept here, so that waiting can be interrupted.
    line: Vec<u8>,
}

impl LineReader {
    /// Returns `None` at the end. Not `read_until`, which would keep a line of any length: running
    /// out of memory would take the keypad down with the daemon.
    async fn next_line(&mut self) -> Result<Option<Vec<u8>>> {
        loop {
            let available = self.input.fill_buf().await?;
            if available.is_empty() {
                return Ok(None);
            }

            let end = available.iter().position(|byte| *byte == b'\n');
            let part = &available[..end.unwrap_or(available.len())];
            if self.line.len() + part.len() > MAX_LINE_BYTES {
                bail!("a message is longer than {MAX_LINE_BYTES} bytes");
            }
            self.line.extend_from_slice(part);
            let consumed = part.len() + usize::from(end.is_some());
            self.input.consume(consumed);
            if end.is_some() {
                return Ok(Some(std::mem::take(&mut self.line)));
            }
        }
    }
}

pub fn cleanup(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), ?error, "failed to remove socket on shutdown");
    }
}
