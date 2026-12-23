use std::sync::mpsc;
use std::thread;

use tartarust_daemon::engine::Engine;
use tartarust_daemon::ipc_server::{self, EngineMessage};
use tartarust_daemon::state::Config;
use tartarust_ipc::{Request, Response};

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

async fn roundtrip(socket: &std::path::Path, line: &str) -> String {
    let stream = UnixStream::connect(socket).await.expect("connect");
    let (read_half, mut write_half) = stream.into_split();
    let mut request_line = line.to_string();
    request_line.push('\n');
    write_half
        .write_all(request_line.as_bytes())
        .await
        .expect("write");
    write_half.flush().await.expect("flush");
    let mut reader = BufReader::new(read_half).lines();
    reader.next_line().await.expect("read").expect("a line")
}

#[test]
fn ipc_server_handles_requests_over_a_real_socket() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let socket =
        std::env::temp_dir().join(format!("tartarust-ipc-test-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(socket.with_extension("lock"));

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let mut engine = Engine::new(Config::default_single());
    let engine_thread = thread::spawn(move || {
        for message in engine_receiver {
            if let EngineMessage::Ipc(request, reply) = message {
                let (response, _commands) = engine.apply(request, "test");
                let _ = reply.send(response);
            }
        }
    });

    runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let (listener, _lock) = ipc_server::bind(&socket).await.expect("bind");
            let serve_sender = engine_sender.clone();
            let server =
                tokio::spawn(async move { ipc_server::serve(listener, serve_sender).await });

            let pong = roundtrip(&socket, r#"{"kind":"ping"}"#).await;
            assert_eq!(
                serde_json::from_str::<Response>(&pong).unwrap(),
                Response::Pong
            );

            let listing = roundtrip(&socket, r#"{"kind":"list_profiles"}"#).await;
            match serde_json::from_str::<Response>(&listing).unwrap() {
                Response::Profiles(profile_list) => {
                    assert_eq!(profile_list.active, "default");
                    assert_eq!(profile_list.profiles.len(), 1);
                }
                other => panic!("expected Profiles, got {other:?}"),
            }

            let request = serde_json::to_string(&Request::GetStatus).unwrap();
            let status = roundtrip(&socket, &request).await;
            assert!(matches!(
                serde_json::from_str::<Response>(&status).unwrap(),
                Response::Status(_)
            ));

            let rejection = roundtrip(&socket, "{ this is not json").await;
            assert!(matches!(
                serde_json::from_str::<Response>(&rejection).unwrap(),
                Response::Error { .. }
            ));

            server.abort();
        })
        .await
        .expect("IPC integration timed out (deadlock?)");
    });

    drop(engine_sender);
    let _ = engine_thread.join();
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(socket.with_extension("lock"));
}

#[test]
fn ipc_server_rejects_oversized_request_line() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();

    let socket = std::env::temp_dir().join(format!(
        "tartarust-ipc-oversize-{}.sock",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(socket.with_extension("lock"));

    let (engine_sender, engine_receiver) = mpsc::channel::<EngineMessage>();
    let mut engine = Engine::new(Config::default_single());
    let engine_thread = thread::spawn(move || {
        for message in engine_receiver {
            if let EngineMessage::Ipc(request, reply) = message {
                let (response, _commands) = engine.apply(request, "test");
                let _ = reply.send(response);
            }
        }
    });

    runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            let (listener, _lock) = ipc_server::bind(&socket).await.expect("bind");
            let serve_sender = engine_sender.clone();
            let server =
                tokio::spawn(async move { ipc_server::serve(listener, serve_sender).await });

            let stream = UnixStream::connect(&socket).await.expect("connect");
            let (read_half, mut write_half) = stream.into_split();
            let flood = vec![b'x'; 256 * 1024];
            // The server may close mid-flood, so these can fail.
            let _ = write_half.write_all(&flood).await;
            let _ = write_half.flush().await;

            let mut reader = BufReader::new(read_half).lines();
            let line = reader.next_line().await.expect("read");
            let reply = line
                .expect("server must reply with an Error before closing the oversized connection");
            assert!(
                matches!(
                    serde_json::from_str::<Response>(&reply).unwrap(),
                    Response::Error { .. }
                ),
                "expected an Error reply for the oversized line, got: {reply}"
            );

            let pong = roundtrip(&socket, r#"{"kind":"ping"}"#).await;
            assert_eq!(
                serde_json::from_str::<Response>(&pong).unwrap(),
                Response::Pong,
                "daemon must keep serving after rejecting an oversized line"
            );

            server.abort();
        })
        .await
        .expect("oversized-line test timed out");
    });

    drop(engine_sender);
    let _ = engine_thread.join();
    let _ = std::fs::remove_file(&socket);
    let _ = std::fs::remove_file(socket.with_extension("lock"));
}
