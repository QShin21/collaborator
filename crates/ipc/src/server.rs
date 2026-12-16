//! Serving the local protocol inside the worker.

use crate::proto::{MAX_LINE_BYTES, Request, Response, RpcError};
use crate::transport::{BoxStream, Listener};
use collab_core::IPC_PROTOCOL_VERSION;
use serde_json::Value;
use std::future::Future;
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::watch;

/// The worker's side of the protocol: turn one request into a result.
pub trait Handler: Send + Sync + 'static {
    fn handle(&self, request: Request) -> impl Future<Output = Result<Value, RpcError>> + Send;
}

/// Accept connections until `shutdown` turns true. Each connection is served on its own task.
pub async fn serve<H: Handler>(mut listener: Listener, handler: Arc<H>, mut shutdown: watch::Receiver<bool>) {
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    let handler = handler.clone();
                    tokio::spawn(async move { serve_connection(stream, handler).await });
                }
                Err(e) => {
                    collab_platform::warn!("ipc accept failed: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            },
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return;
                }
            }
        }
    }
}

async fn serve_connection<H: Handler>(stream: BoxStream, handler: Arc<H>) {
    let (read, mut write) = tokio::io::split(stream);
    let mut reader = BufReader::new(read);
    loop {
        let mut line = String::new();
        // Cap what one message may occupy; a peer that sends more is cut off.
        let mut limited = (&mut reader).take(MAX_LINE_BYTES as u64);
        match limited.read_line(&mut line).await {
            Ok(0) | Err(_) => return,
            Ok(_) if !line.ends_with('\n') => return,
            Ok(_) => {}
        }
        let response = match serde_json::from_str::<Request>(&line) {
            Err(e) => Response::err(0, RpcError::new("bad_request", format!("请求不是合法的 JSON：{e}"))),
            Ok(request) if request.v != IPC_PROTOCOL_VERSION => Response::err(
                request.id,
                RpcError::new("version_mismatch", format!("后台进程使用协议 {IPC_PROTOCOL_VERSION}，请求使用协议 {}", request.v)),
            ),
            Ok(request) => {
                let id = request.id;
                match handler.handle(request).await {
                    Ok(result) => Response::ok(id, result),
                    Err(error) => Response::err(id, error),
                }
            }
        };
        let Ok(mut bytes) = serde_json::to_vec(&response) else { return };
        bytes.push(b'\n');
        if write.write_all(&bytes).await.is_err() || write.flush().await.is_err() {
            return;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{Client, IpcError};
    use serde_json::json;
    use std::time::Duration;

    struct Echo;

    impl Handler for Echo {
        async fn handle(&self, request: Request) -> Result<Value, RpcError> {
            match request.method.as_str() {
                "echo" => Ok(json!({ "params": request.params, "client": request.client })),
                "slow" => {
                    tokio::time::sleep(Duration::from_millis(400)).await;
                    Ok(json!("late"))
                }
                "fail" => Err(RpcError::not_found("没有这条对话")),
                other => Err(RpcError::new("unknown_method", other)),
            }
        }
    }

    fn start(dir: &std::path::Path) -> (String, watch::Sender<bool>) {
        let endpoint = dir.join("w.sock").to_string_lossy().into_owned();
        let listener = Listener::bind(&endpoint).unwrap();
        let (tx, rx) = watch::channel(false);
        tokio::spawn(serve(listener, Arc::new(Echo), rx));
        (endpoint, tx)
    }

    #[tokio::test]
    async fn round_trip_errors_and_timeouts() {
        let tmp = tempfile::tempdir().unwrap();
        let (endpoint, _stop) = start(tmp.path());
        let client = Client::new(&endpoint, "test");
        let out = client.call("echo", json!({ "x": "你好" }), Duration::from_secs(2)).await.unwrap();
        assert_eq!(out, json!({ "params": { "x": "你好" }, "client": "test" }));
        match client.call("fail", Value::Null, Duration::from_secs(2)).await {
            Err(IpcError::Remote(e)) => assert_eq!((e.code.as_str(), e.message.as_str()), ("not_found", "没有这条对话")),
            other => panic!("unexpected: {other:?}"),
        }
        assert!(matches!(client.call("slow", Value::Null, Duration::from_millis(50)).await, Err(IpcError::Timeout)));
        // A slow call on one connection does not hold up another connection.
        let slow = tokio::spawn({
            let client = client.clone();
            async move { client.call("slow", Value::Null, Duration::from_secs(2)).await }
        });
        let started = std::time::Instant::now();
        client.call("echo", Value::Null, Duration::from_secs(2)).await.unwrap();
        assert!(started.elapsed() < Duration::from_millis(300));
        assert_eq!(slow.await.unwrap().unwrap(), json!("late"));
    }

    #[tokio::test]
    async fn missing_worker_is_reported_as_unavailable() {
        let tmp = tempfile::tempdir().unwrap();
        let client = Client::new(tmp.path().join("nobody.sock").to_string_lossy(), "test");
        let err = client.call("echo", Value::Null, Duration::from_secs(1)).await.unwrap_err();
        assert!(err.is_unavailable(), "{err:?}");
        assert_eq!(err.code(), "worker_unavailable");
    }

    #[tokio::test]
    async fn second_listener_on_a_live_endpoint_is_refused_and_a_stale_one_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let (endpoint, stop) = start(tmp.path());
        let err = Listener::bind(&endpoint).err().unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);
        // A socket file left behind by a killed worker does not block a new one.
        stop.send(true).unwrap();
        let stale = tmp.path().join("stale.sock");
        drop(std::os::unix::net::UnixListener::bind(&stale).unwrap());
        assert!(stale.exists());
        Listener::bind(&stale.to_string_lossy()).unwrap();
    }

    #[tokio::test]
    async fn a_request_with_another_protocol_version_is_refused() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
        let tmp = tempfile::tempdir().unwrap();
        let (endpoint, _stop) = start(tmp.path());
        let stream = tokio::net::UnixStream::connect(&endpoint).await.unwrap();
        let (read, mut write) = stream.into_split();
        let wrong = json!({ "v": IPC_PROTOCOL_VERSION + 1, "id": 5, "method": "echo" });
        write.write_all(format!("{wrong}\n").as_bytes()).await.unwrap();
        let mut line = String::new();
        BufReader::new(read).read_line(&mut line).await.unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert!(!response.ok);
        assert_eq!(response.error.unwrap().code, "version_mismatch");
        assert_eq!(response.id, 5);
    }
}
