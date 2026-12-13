//! The named-pipe server.
//!
//! One request per connection is *not* enforced: a client may reuse a connection
//! for as long as it likes, which is what the app does (one long-lived control
//! connection plus, optionally, a second for preview polling). Each connection
//! is handled on its own task, and the worker thread is the single owner of the
//! bridge, so ordering is per-connection only — which is all the app needs.

use bridge_core::ipc::{decode_length, encode, Request, Response, MAX_MESSAGE};
use std::sync::mpsc::Sender;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

use crate::worker::Command;

/// Longest a request may wait for the worker before the client is told it timed
/// out. The worker answers every request inline, so this only trips if the
/// worker thread is wedged.
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);

fn new_instance(name: &str) -> std::io::Result<NamedPipeServer> {
    ServerOptions::new()
        .first_pipe_instance(false)
        .reject_remote_clients(true)
        .create(name)
}

pub async fn serve(name: String, commands: Sender<Command>) -> std::io::Result<()> {
    loop {
        let server = match new_instance(&name) {
            Ok(server) => server,
            Err(error) => {
                tracing::error!(%error, "could not create the pipe instance");
                tokio::time::sleep(Duration::from_millis(500)).await;
                continue;
            }
        };

        // Wait for a client, then immediately create the next instance so a
        // second client can attach while the first is still connected.
        let connection = server.connect().await;
        let commands = commands.clone();
        tokio::spawn(async move {
            if let Err(error) = serve_connection(server, commands).await {
                tracing::debug!(%error, "connection closed");
            }
        });

        if let Err(error) = connection {
            tracing::warn!(%error, "pipe connect failed");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

async fn serve_connection(
    mut server: NamedPipeServer,
    commands: Sender<Command>,
) -> std::io::Result<()> {
    // A client that connects and then sits idle must not pin a task forever;
    // the app reconnects, so a closed pipe is cheap.
    let idle = Duration::from_secs(600);

    loop {
        let mut prefix = [0u8; 4];
        match tokio::time::timeout(idle, server.read_exact(&mut prefix)).await {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => return Ok(()),
            Err(_) => return Ok(()),
        }

        let length = match decode_length(prefix) {
            Ok(length) => length,
            Err(error) => {
                tracing::warn!(%error, "refusing an oversized message");
                let _ = write_response(
                    &mut server,
                    &Response::Error {
                        message: error.to_string(),
                    },
                )
                .await;
                return Ok(());
            }
        };
        if length == 0 || length > MAX_MESSAGE {
            return Ok(());
        }

        let mut body = vec![0u8; length];
        server.read_exact(&mut body).await?;

        let request: Request = match serde_json::from_slice(&body) {
            Ok(request) => request,
            Err(error) => {
                let _ = write_response(
                    &mut server,
                    &Response::Error {
                        message: format!("malformed request: {error}"),
                    },
                )
                .await;
                continue;
            }
        };

        let shutdown = matches!(request, Request::Shutdown);
        let response = dispatch(request, &commands).await;
        write_response(&mut server, &response).await?;

        if shutdown {
            // Ask, do not kill. `main` owns the teardown order; exiting here
            // would drop the GPU capture and the log on the floor.
            crate::shutdown::request("shutdown requested");
            tokio::time::sleep(Duration::from_millis(150)).await;
            return Ok(());
        }
    }
}

async fn dispatch(request: Request, commands: &Sender<Command>) -> Response {
    let (reply, receiver) = tokio::sync::oneshot::channel();
    if commands.send(Command::Request { request, reply }).is_err() {
        return Response::Error {
            message: "the bridge worker is not running".into(),
        };
    }
    match tokio::time::timeout(REPLY_TIMEOUT, receiver).await {
        Ok(Ok(response)) => response,
        Ok(Err(_)) => Response::Error {
            message: "the bridge worker dropped the request".into(),
        },
        Err(_) => Response::Error {
            message: "the bridge worker did not answer in time".into(),
        },
    }
}

async fn write_response(server: &mut NamedPipeServer, response: &Response) -> std::io::Result<()> {
    let bytes = encode(response)?;
    server.write_all(&bytes).await?;
    server.flush().await
}
