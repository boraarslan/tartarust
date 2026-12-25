//! A blocking connection to the daemon.

use std::fmt;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use crate::{
    Greeting, GreetingReply, KEEPS_EDITS_SINCE, PROTOCOL_VERSION, Refusal, Request, ServerMessage,
};

/// A daemon that accepts a connection and then hangs must not hold its client.
pub const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub enum ConnectError {
    Unreachable(io::Error),
    /// The running daemon is older than this program.
    OutdatedDaemon {
        /// Whether a restart brings its unsaved edits back.
        keeps_edits: bool,
    },
    /// This program is older than the running daemon.
    OutdatedClient,
}

impl fmt::Display for ConnectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::Unreachable(error) => {
                write!(formatter, "cannot reach the daemon: {error}")
            }
            ConnectError::OutdatedDaemon { .. } => formatter.write_str(
                "the running daemon is older than this program: run `tartarust service restart`",
            ),
            ConnectError::OutdatedClient => {
                formatter.write_str("this program is older than the running daemon: start it again")
            }
        }
    }
}

impl std::error::Error for ConnectError {}

pub struct Client {
    pub reader: MessageReader,
    pub writer: RequestWriter,
    /// The version and the commit of the daemon.
    pub daemon_build: String,
}

pub struct MessageReader(BufReader<UnixStream>);

pub struct RequestWriter(UnixStream);

impl Client {
    pub fn connect(socket: &Path) -> Result<Self, ConnectError> {
        let connect = || {
            let stream = UnixStream::connect(socket)?;
            stream.set_read_timeout(Some(REPLY_TIMEOUT))?;
            stream.set_write_timeout(Some(REPLY_TIMEOUT))?;
            let writer = RequestWriter(stream.try_clone()?);
            writer.send_line(&Greeting::Hello {
                protocol: PROTOCOL_VERSION,
            })?;
            let mut reader = MessageReader(BufReader::new(stream));
            let reply = reader.read_line()?;
            Ok((reader, writer, reply))
        };
        let (reader, writer, reply) = connect().map_err(ConnectError::Unreachable)?;

        // A daemon from before the greeting answers with something else.
        match serde_json::from_str(&reply) {
            Ok(GreetingReply::Welcome { build, .. }) => Ok(Client {
                reader,
                writer,
                daemon_build: build,
            }),
            Ok(GreetingReply::VersionMismatch { protocol, .. }) if protocol > PROTOCOL_VERSION => {
                Err(ConnectError::OutdatedClient)
            }
            Ok(GreetingReply::VersionMismatch { protocol, .. }) => {
                Err(ConnectError::OutdatedDaemon {
                    keeps_edits: protocol >= KEEPS_EDITS_SINCE,
                })
            }
            Err(_) => Err(ConnectError::OutdatedDaemon { keeps_edits: false }),
        }
    }

    /// Returns what the daemon sent before it was done.
    pub fn request(
        &mut self,
        request: &Request,
    ) -> io::Result<Result<Vec<ServerMessage>, Refusal>> {
        self.writer.send(request)?;
        let mut messages = Vec::new();
        loop {
            match self.reader.read()? {
                ServerMessage::Done => return Ok(Ok(messages)),
                ServerMessage::Refused { refusal } => return Ok(Err(refusal)),
                message => messages.push(message),
            }
        }
    }
}

impl RequestWriter {
    pub fn send(&self, request: &Request) -> io::Result<()> {
        self.send_line(request)
    }

    /// Ends the connection for the reader, too.
    pub fn close(&self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }

    fn send_line(&self, message: &impl Serialize) -> io::Result<()> {
        let mut line = serde_json::to_string(message)?;
        line.push('\n');
        (&self.0).write_all(line.as_bytes())
    }
}

impl MessageReader {
    /// A subscribed client may hear nothing for hours.
    pub fn wait_without_limit(&self) -> io::Result<()> {
        self.0.get_ref().set_read_timeout(None)
    }

    pub fn read(&mut self) -> io::Result<ServerMessage> {
        serde_json::from_str(&self.read_line()?).map_err(io::Error::from)
    }

    fn read_line(&mut self) -> io::Result<String> {
        let mut line = String::new();
        if self.0.read_line(&mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    /// Connects to a daemon that answers the greeting with `reply`.
    fn connect_to_daemon_with(test_name: &str, reply: &str) -> Result<Client, ConnectError> {
        let name = format!("tartarust-client-{}-{test_name}", std::process::id());
        let socket = std::env::temp_dir().join(name);
        let listener = UnixListener::bind(&socket).unwrap();
        let reply = format!("{reply}\n");
        let daemon = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .unwrap();
            stream.write_all(reply.as_bytes()).unwrap();
        });

        let outcome = Client::connect(&socket);
        daemon.join().unwrap();
        std::fs::remove_file(&socket).unwrap();
        outcome
    }

    #[test]
    fn the_older_side_is_named() {
        let mismatch = |protocol: u32| {
            serde_json::to_string(&GreetingReply::VersionMismatch {
                protocol,
                build: "x".into(),
            })
            .unwrap()
        };
        assert!(matches!(
            connect_to_daemon_with("newer", &mismatch(PROTOCOL_VERSION + 1)),
            Err(ConnectError::OutdatedClient)
        ));
        assert!(matches!(
            connect_to_daemon_with("older", &mismatch(KEEPS_EDITS_SINCE - 1)),
            Err(ConnectError::OutdatedDaemon { keeps_edits: false })
        ));
        let before_the_greeting = r#"{"kind":"error","message":"malformed request"}"#;
        assert!(matches!(
            connect_to_daemon_with("ancient", before_the_greeting),
            Err(ConnectError::OutdatedDaemon { keeps_edits: false })
        ));
    }
}
