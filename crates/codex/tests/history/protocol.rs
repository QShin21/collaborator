use super::*;
use tokio::time::{Instant, advance};

#[tokio::test(start_paused = true)]
async fn ignores_noise_and_answers_reverse_requests() {
    let mut harness = Harness::new();
    let call = harness.meta("test");
    let mut peer = harness.accept().await;
    let request = peer.read().await;
    peer.send(json!({"method":"thread/started","params":{}})).await;
    peer.send(json!({"method":"other"})).await;
    peer.send(json!({"id":42})).await;
    peer.send(json!({"id":888,"result":{}})).await;
    peer.writer.write_all(b"invalid json\n\xff\n").await.unwrap();
    peer.send(json!({"id":"reverse","method":"host/request","params":{}})).await;
    assert_eq!(peer.read().await, json!({"id":"reverse","error":{"code":-32601,"message":"not supported"}}));
    peer.reply(&request, fixture("thread-read.json")).await;
    assert_eq!(call.await.unwrap().unwrap().thread_id, thread_id("main"));
}

#[tokio::test(start_paused = true)]
async fn concurrent_calls_share_a_connection_and_match_reversed_replies() {
    let mut harness = Harness::new();
    let first = harness.meta("alpha");
    let second = harness.meta("beta");
    let mut peer = harness.accept().await;
    let a = peer.read().await;
    let b = peer.read().await;
    assert_ne!(a["id"], b["id"]);
    for request in [b, a] {
        peer.reply(&request, json!({"result":{"thread":{"id":request["params"]["threadId"]}}})).await;
    }
    assert_eq!(first.await.unwrap().unwrap().thread_id, "alpha");
    assert_eq!(second.await.unwrap().unwrap().thread_id, "beta");
    assert_eq!(harness.connects(), 1);
}

#[tokio::test(start_paused = true)]
async fn timeout_invalidates_every_pending_call_and_reconnects() {
    let mut harness = Harness::new();
    let start = Instant::now();
    let first = harness.meta("slow");
    let mut peer = harness.accept().await;
    assert_eq!(peer.read().await["params"]["threadId"], "slow");
    advance(Duration::from_secs(1)).await;
    let second = harness.meta("waiting");
    assert_eq!(peer.read().await["params"]["threadId"], "waiting");
    assert_eq!(first.await.unwrap(), Err(HistoryError::Timeout));
    assert_eq!(start.elapsed(), Duration::from_secs(10));
    assert_eq!(second.await.unwrap(), Err(HistoryError::Disconnected));
    assert!(!harness.reader.is_running());
    assert_eq!(harness.drops(), 1);
    let _peer = harness.successful_connection().await;
    assert_eq!(harness.connects(), 2);
}

#[tokio::test(start_paused = true)]
async fn handshake_has_a_deadline_and_a_rejected_handshake_is_discarded() {
    let mut harness = Harness::new();
    let first = harness.meta("slow");
    let mut peer = harness.peers.recv().await.unwrap();
    assert_eq!(peer.read().await["method"], "initialize");
    assert_eq!(first.await.unwrap(), Err(HistoryError::Timeout));
    assert_eq!(harness.drops(), 1);

    let second = harness.meta("rejected");
    let mut peer = harness.peers.recv().await.unwrap();
    let request = peer.read().await;
    peer.reply(&request, json!({"error":{"code":123,"message":"rejected"}})).await;
    assert_eq!(second.await.unwrap(), Err(HistoryError::Server { code: 123, message: "rejected".into() }));
    assert_eq!(harness.drops(), 2);
    let _peer = harness.successful_connection().await;
    assert_eq!(harness.connects(), 3);
}

#[tokio::test(start_paused = true)]
async fn blocked_write_still_times_out() {
    let mut harness = Harness::new();
    let call = harness.meta(&"a".repeat(32_768));
    let _peer = harness.accept().await;
    assert_eq!(call.await.unwrap(), Err(HistoryError::Timeout));
    assert_eq!(harness.drops(), 1);
}

#[tokio::test(start_paused = true)]
async fn eof_during_a_response_disconnects_without_retrying() {
    let mut harness = Harness::new();
    let call = harness.meta("broken");
    let mut peer = harness.accept().await;
    assert_eq!(peer.read().await["method"], "thread/read");
    peer.writer.write_all(b"{\"id\":2,").await.unwrap();
    drop(peer);
    assert_eq!(call.await.unwrap(), Err(HistoryError::Disconnected));
    assert_eq!(harness.connects(), 1);
    assert_eq!(harness.drops(), 1);
    let _peer = harness.successful_connection().await;
    assert_eq!(harness.connects(), 2);
}

#[tokio::test(start_paused = true)]
async fn notices_exit_between_calls() {
    let mut harness = Harness::new();
    drop(harness.successful_connection().await);
    tokio::task::yield_now().await;
    assert!(!harness.reader.is_running());
    let _peer = harness.successful_connection().await;
    assert_eq!(harness.connects(), 2);
}

#[tokio::test(start_paused = true)]
async fn idle_shutdown_waits_for_in_flight_requests_and_drops_guard() {
    let mut harness = Harness::new();
    assert_eq!(harness.connects(), 0);
    assert!(!harness.reader.is_running());
    let call = harness.meta("delayed");
    let mut peer = harness.accept().await;
    let request = peer.read().await;
    advance(Duration::from_secs(5)).await;
    tokio::task::yield_now().await;
    assert!(harness.reader.is_running());
    assert_eq!(harness.drops(), 0);
    peer.reply(&request, fixture("thread-read.json")).await;
    assert_eq!(call.await.unwrap().unwrap().thread_id, thread_id("main"));
    advance(Duration::from_secs(2)).await;
    assert!(harness.reader.is_running());
    advance(Duration::from_secs(2)).await;
    tokio::task::yield_now().await;
    assert!(!harness.reader.is_running());
    assert_eq!(harness.drops(), 1);
    let _peer = harness.successful_connection().await;
    assert_eq!(harness.connects(), 2);
}

#[tokio::test(start_paused = true)]
async fn shutdown_is_shared_idempotent_and_allows_a_new_session() {
    let mut harness = Harness::new();
    let mut peer = harness.successful_connection().await;
    let clone = harness.reader.clone();
    assert!(clone.is_running());
    let call = harness.meta("pending");
    assert_eq!(peer.read().await["params"]["threadId"], "pending");
    clone.shutdown().await;
    assert!(!harness.reader.is_running());
    assert_eq!(call.await.unwrap(), Err(HistoryError::Disconnected));
    assert_eq!(harness.drops(), 1);
    harness.reader.shutdown().await;
    let _peer = harness.successful_connection().await;
    assert_eq!(harness.connects(), 2);
}

#[tokio::test]
async fn missing_executable_fails_lazily() {
    let dir = tempfile::tempdir().unwrap();
    let config = ReaderConfig::new(dir.path().join("missing-program"), None);
    assert_eq!(config.request_timeout, Duration::from_secs(15));
    assert_eq!(config.idle_shutdown, Duration::from_secs(120));
    let reader = HistoryReader::new(config);
    assert!(!reader.is_running());
    assert!(matches!(reader.read_meta("id").await, Err(HistoryError::Spawn(_))));
    assert!(!reader.is_running());
}

#[cfg(unix)]
#[tokio::test]
async fn real_pipes_to_a_shell_process_and_shutdown_terminates_it() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let program = home.path().join("fake-codex");
    fs::write(
        &program,
        r#"#!/bin/sh
[ "$*" = "app-server --disable plugins" ] || exit 2
echo "$$" > "$CODEX_HOME/pid"
read -r init || exit 3
echo '{"id":1,"result":{}}'
read -r initialized || exit 4
read -r request || exit 5
echo '{"id":2,"result":{"thread":{"id":"from-shell"}}}'
while read -r line; do :; done
"#,
    )
    .unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    // A process another test starts at this moment holds the file open for a moment longer, and until
    // then it cannot be run. Without arguments it only ends.
    for _ in 0..200 {
        match std::process::Command::new(&program).output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => std::thread::sleep(Duration::from_millis(5)),
            _ => break,
        }
    }
    let reader = HistoryReader::new(ReaderConfig::new(program, Some(home.path().to_owned())));
    assert_eq!(reader.read_meta("from-shell").await.unwrap().thread_id, "from-shell");
    let pid = fs::read_to_string(home.path().join("pid")).unwrap().trim().parse::<u32>().unwrap();
    let alive = || std::process::Command::new("kill").args(["-0", &pid.to_string()]).output().unwrap().status.success();
    assert!(alive());
    reader.shutdown().await;
    assert!(!alive(), "fake app-server still running after shutdown");
}

#[tokio::test(start_paused = true)]
async fn shutdown_cancels_handshake_and_dropping_the_last_reader_releases_the_guard() {
    let mut harness = Harness::new();
    let call = harness.meta("waiting");
    let mut peer = harness.peers.recv().await.unwrap();
    assert_eq!(peer.read().await["method"], "initialize");
    let start = Instant::now();
    harness.reader.shutdown().await;
    assert_eq!(call.await.unwrap(), Err(HistoryError::Disconnected));
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert_eq!(harness.drops(), 1);

    let _peer = harness.successful_connection().await;
    drop(harness.reader);
    tokio::task::yield_now().await;
    assert_eq!(harness.server.drops.load(Ordering::SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn broken_stdin_disconnects_even_when_stdout_stays_open() {
    struct BrokenPipe;
    impl Connector for BrokenPipe {
        fn connect(&self) -> Pin<Box<dyn Future<Output = Result<Connection, HistoryError>> + Send + '_>> {
            Box::pin(async {
                let (reader, keep_open) = io::duplex(128);
                let (writer, closed) = io::duplex(128);
                drop(closed);
                Ok(Connection { reader: Box::new(reader), writer: Box::new(writer), guard: Some(Box::new(keep_open)) })
            })
        }
    }

    let reader = HistoryReader::with_connector(Arc::new(BrokenPipe), Duration::from_secs(10), Duration::from_secs(20));
    let start = Instant::now();
    assert_eq!(reader.read_meta("id").await, Err(HistoryError::Disconnected));
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert!(!reader.is_running());
}
