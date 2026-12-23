use std::fs::{File, TryLockError};
use std::path::Path;
use std::sync::mpsc::Sender as StdSender;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use evdev::KeyCode;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;

use tartarust_ipc::config::Config;
use tartarust_ipc::{Request, Response};

use crate::link::Attachment;
use crate::pipeline::WriteFrame;

/// Caps a client that never sends a newline: running out of memory would take
/// the device grab down with the daemon.
const MAX_REQUEST_BYTES: usize = 64 * 1024;

const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

pub enum EngineMessage {
    Input {
        code: KeyCode,
        /// As in evdev: 1 is a press, 0 a release and 2 a repeat.
        value: i32,
        read_at: Instant,
    },
    Ipc(Request, oneshot::Sender<Response>),
    /// The virtual keyboard exists.
    Output(WriteFrame),
    /// The keypad was taken over.
    Attached(Attachment),
    /// The focused window class; empty means no window has focus.
    FocusedApp(String),
    /// The keypad is gone, and with it the releases of the keys it held.
    Detached,
    /// The system is back from sleep, and every key counts as released.
    Resumed,
    SaveFinished {
        /// The config that is now on disk, or why it is not.
        outcome: Result<Box<Config>, String>,
        reply_sender: oneshot::Sender<Response>,
    },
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
        Err(TryLockError::WouldBlock) => anyhow::bail!(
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
                anyhow::bail!(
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
    tracing::info!(path = %path.display(), "IPC server listening");
    Ok((listener, lock))
}

pub async fn serve(
    listener: UnixListener,
    engine_sender: StdSender<EngineMessage>,
    quit_sender: UnboundedSender<()>,
) {
    loop {
        match listener.accept().await {
            Ok((stream, _address)) => {
                let connection =
                    handle_connection(stream, engine_sender.clone(), quit_sender.clone());
                tokio::spawn(async move {
                    if let Err(error) = connection.await {
                        tracing::debug!(?error, "IPC connection closed with error");
                    }
                });
            }
            Err(error) => {
                tracing::error!(?error, "IPC accept failed");
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

async fn handle_connection(
    stream: UnixStream,
    engine_sender: StdSender<EngineMessage>,
    quit_sender: UnboundedSender<()>,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = BufReader::new(read_half);
    let mut buffer = Vec::with_capacity(256);

    loop {
        buffer.clear();
        let line = match read_capped_line(&mut reader, &mut buffer).await {
            Frame::Eof | Frame::IdleTimeout => break,
            Frame::Line => &buffer[..],
            Frame::Overflow(message) => {
                let _ = write_response(&mut write_half, &Response::Error { message }).await;
                break;
            }
        };

        let text = String::from_utf8_lossy(line);
        if text.trim().is_empty() {
            continue;
        }

        let request = serde_json::from_str::<Request>(&text);
        let is_shutdown = matches!(request, Ok(Request::Shutdown));
        let response = match request {
            Ok(request) => dispatch(request, &engine_sender).await,
            Err(error) => Response::Error {
                message: format!("malformed request: {error}"),
            },
        };
        let written = write_response(&mut write_half, &response).await;
        if is_shutdown {
            // Only now, so that the client has its answer before the socket goes away.
            tracing::info!("shutdown requested over IPC");
            let _ = quit_sender.send(());
        }
        written?;
    }
    Ok(())
}

enum Frame {
    Eof,
    Line,
    Overflow(String),
    IdleTimeout,
}

/// Not `read_line`, which would buffer a newline-less flood without bound.
async fn read_capped_line<Reader>(reader: &mut Reader, buffer: &mut Vec<u8>) -> Frame
where
    Reader: AsyncBufReadExt + Unpin,
{
    tokio::time::timeout(IDLE_TIMEOUT, async {
        loop {
            let available = match reader.fill_buf().await {
                Ok(buffered) => buffered,
                Err(_) => return Frame::Eof,
            };
            if available.is_empty() {
                return if buffer.is_empty() {
                    Frame::Eof
                } else {
                    Frame::Line
                };
            }

            match available.iter().position(|&byte| byte == b'\n') {
                Some(newline_index) => {
                    let take = newline_index.min(MAX_REQUEST_BYTES.saturating_sub(buffer.len()));
                    buffer.extend_from_slice(&available[..take]);
                    reader.consume(newline_index + 1);
                    if buffer.len() >= MAX_REQUEST_BYTES && take < newline_index {
                        return Frame::Overflow(format!(
                            "request exceeds {MAX_REQUEST_BYTES} bytes; closing connection"
                        ));
                    }
                    return Frame::Line;
                }
                None => {
                    let room = MAX_REQUEST_BYTES.saturating_sub(buffer.len());
                    if room == 0 {
                        return Frame::Overflow(format!(
                            "request exceeds {MAX_REQUEST_BYTES} bytes; closing connection"
                        ));
                    }
                    let take = available.len().min(room);
                    buffer.extend_from_slice(&available[..take]);
                    let consumed = available.len();
                    reader.consume(consumed);
                }
            }
        }
    })
    .await
    .unwrap_or(Frame::IdleTimeout)
}

async fn write_response<Writer>(write_half: &mut Writer, response: &Response) -> Result<()>
where
    Writer: AsyncWriteExt + Unpin,
{
    let mut response_line = serde_json::to_string(response).expect("response serializes");
    response_line.push('\n');
    write_half.write_all(response_line.as_bytes()).await?;
    write_half.flush().await?;
    Ok(())
}

async fn dispatch(request: Request, engine_sender: &StdSender<EngineMessage>) -> Response {
    let (reply_sender, reply_receiver) = oneshot::channel();
    if engine_sender
        .send(EngineMessage::Ipc(request, reply_sender))
        .is_err()
    {
        return Response::Error {
            message: "daemon engine is not running".into(),
        };
    }
    match reply_receiver.await {
        Ok(response) => response,
        Err(_) => Response::Error {
            message: "daemon dropped the request without replying".into(),
        },
    }
}

pub fn cleanup(path: &Path) {
    if let Err(error) = std::fs::remove_file(path)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), ?error, "failed to remove socket on shutdown");
    }
}
