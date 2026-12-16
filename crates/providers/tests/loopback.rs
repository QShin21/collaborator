//! Only these tests use sockets. All targets, including the redirect, are loopback listeners.

use collab_providers::{Block, ChatRequest, Connection, Effort, Provider, ProviderError, ProviderKind, Usage};
use std::future::Future;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, advance, timeout};

async fn listen() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

fn client(address: SocketAddr) -> Provider {
    Provider::new(Connection {
        kind: ProviderKind::OpenAiCompatible,
        base_url: format!("http://{address}/v1"),
        api_key: "loopback-test".into(),
        // This unreachable proxy must be bypassed for local traffic.
        proxy: Some("http://127.0.0.1:1".into()),
    })
    .unwrap()
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "test".into(),
        system: String::new(),
        blocks: vec![Block { text: "hello".into(), cache: false }],
        schema: None,
        effort: Effort::Low,
        max_output_tokens: 100,
        timeout: Duration::from_secs(2),
    }
}

// Paused time would jump to the deadline while the kernel is still delivering local traffic.
// Keep the runtime runnable until the scripted server explicitly advances time.
async fn drive_io<T>(future: impl Future<Output = T>) -> T {
    tokio::pin!(future);
    for _ in 0..100_000 {
        tokio::select! {
            biased;
            ready = &mut future => return ready,
            () = tokio::task::yield_now() => {}
        }
    }
    panic!("loopback exchange stalled")
}

async fn accept(listener: &TcpListener) -> TcpStream {
    let (stream, _) = listener.accept().await.unwrap();
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).await.unwrap();
    assert_eq!(line, "POST /v1/chat/completions HTTP/1.1\r\n");
    let mut user_agent = None;
    let mut length = None;
    loop {
        line.clear();
        assert_ne!(reader.read_line(&mut line).await.unwrap(), 0);
        if line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        match name.to_ascii_lowercase().as_str() {
            "user-agent" => user_agent = Some(value.trim().to_owned()),
            "content-length" => length = Some(value.trim().parse::<usize>().unwrap()),
            _ => {}
        }
    }
    assert_eq!(user_agent, Some(format!("Collaborator/{}", collab_core::APP_VERSION)));
    let mut body = vec![0; length.unwrap()];
    reader.read_exact(&mut body).await.unwrap();
    assert_eq!(serde_json::from_slice::<serde_json::Value>(&body).unwrap()["stream"], true);
    reader.into_inner()
}

#[tokio::test(start_paused = true)]
#[ignore = "needs a loopback socket"]
async fn reads_three_delayed_writes_and_sends_user_agent() {
    let listener = listen().await;
    let provider = client(listener.local_addr().unwrap());
    let req = request();
    let server = async {
        let mut stream = accept(&listener).await;
        let parts = [
            "data: {\"choices\":[{\"delta\":{\"content\":\"he",
            "llo\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: {\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n",
        ];
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n", parts.concat().len());
        stream.write_all(head.as_bytes()).await.unwrap();
        for (index, part) in parts.iter().enumerate() {
            if index != 0 {
                advance(Duration::from_millis(50)).await;
            }
            stream.write_all(part.as_bytes()).await.unwrap();
        }
    };
    let (result, ()) = drive_io(async { tokio::join!(provider.chat(&req), server) }).await;
    let reply = result.unwrap();
    assert_eq!(reply.attempts, 1);
    assert_eq!(reply.text, "hello");
    assert_eq!(reply.usage, Usage { input_tokens: 4, output_tokens: 2, ..Usage::default() });
}

#[tokio::test(start_paused = true)]
#[ignore = "needs a loopback socket"]
async fn never_follows_redirects() {
    let listener = listen().await;
    let target = listen().await;
    let provider = client(listener.local_addr().unwrap());
    let req = request();
    let server = async {
        let mut stream = accept(&listener).await;
        let head = format!("HTTP/1.1 302 Found\r\nLocation: http://{}/new\r\nContent-Length: 0\r\n\r\n", target.local_addr().unwrap());
        stream.write_all(head.as_bytes()).await.unwrap();
    };
    let (result, ()) = drive_io(async { tokio::join!(provider.chat(&req), server) }).await;
    let err = result.unwrap_err();
    assert_eq!(err.attempts, 1);
    assert!(matches!(err.error, ProviderError::WrongService(_)));
    assert!(timeout(Duration::from_millis(50), target.accept()).await.is_err());
}

#[tokio::test(start_paused = true)]
#[ignore = "needs a loopback socket"]
async fn closed_port_is_a_network_error() {
    let listener = listen().await;
    let provider = client(listener.local_addr().unwrap());
    drop(listener);
    let err = drive_io(provider.chat(&request())).await.unwrap_err();
    assert_eq!(err.attempts, 1);
    assert!(matches!(err.error, ProviderError::Network(_)));
}

#[tokio::test(start_paused = true)]
#[ignore = "needs a loopback socket"]
async fn header_timeout_applies_to_real_transport() {
    let listener = listen().await;
    let provider = client(listener.local_addr().unwrap());
    let req = request();
    let start = Instant::now();
    let server = async {
        let stream = accept(&listener).await;
        advance(Duration::from_secs(2)).await;
        stream
    };
    let (result, _stream) = drive_io(async { tokio::join!(provider.chat(&req), server) }).await;
    let err = result.unwrap_err();
    assert_eq!(err.error, ProviderError::Timeout);
    assert_eq!(err.attempts, 1);
    assert_eq!(start.elapsed(), Duration::from_secs(2));
}
