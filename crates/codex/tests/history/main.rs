mod protocol;
mod rollout;
mod thread;

use collab_codex::{Connection, Connector, HistoryError, HistoryReader, ReaderConfig};
use collab_core::transcript::ThreadSnapshot;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use tokio::io::{self, AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, Lines, ReadHalf, WriteHalf};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
}

fn fixture(name: &str) -> Value {
    serde_json::from_slice(&std::fs::read(fixture_path(name)).unwrap()).unwrap()
}

fn thread_id(name: &str) -> String {
    fixture("NOTES.json")["ids"][name].as_str().unwrap().into()
}

struct FakeServer {
    connections: mpsc::UnboundedSender<Peer>,
    connects: AtomicUsize,
    drops: Arc<AtomicUsize>,
}

struct Guard(Arc<AtomicUsize>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl Connector for FakeServer {
    fn connect(&self) -> Pin<Box<dyn Future<Output = Result<Connection, HistoryError>> + Send + '_>> {
        Box::pin(async {
            self.connects.fetch_add(1, Ordering::SeqCst);
            let (client, server) = io::duplex(8192);
            let (reader, writer) = io::split(server);
            self.connections.send(Peer { lines: BufReader::new(reader).lines(), writer }).unwrap();
            let (reader, writer) = io::split(client);
            Ok(Connection { reader: Box::new(reader), writer: Box::new(writer), guard: Some(Box::new(Guard(self.drops.clone()))) })
        })
    }
}

struct Harness {
    reader: HistoryReader,
    server: Arc<FakeServer>,
    peers: mpsc::UnboundedReceiver<Peer>,
}

impl Harness {
    fn new() -> Self {
        let (connections, peers) = mpsc::unbounded_channel();
        let server = Arc::new(FakeServer { connections, connects: AtomicUsize::new(0), drops: Arc::new(AtomicUsize::new(0)) });
        let reader = HistoryReader::with_connector(server.clone(), Duration::from_secs(10), Duration::from_secs(3));
        Self { reader, server, peers }
    }

    fn meta(&self, id: &str) -> JoinHandle<Result<ThreadSnapshot, HistoryError>> {
        let reader = self.reader.clone();
        let id = id.to_owned();
        tokio::spawn(async move { reader.read_meta(&id).await })
    }

    async fn accept(&mut self) -> Peer {
        let mut peer = self.peers.recv().await.unwrap();
        let init = peer.read().await;
        assert_eq!(
            init,
            json!({
                "id":1, "method":"initialize", "params":{
                    "clientInfo":{"name":"collaborator", "title":"Collaborator", "version":env!("CARGO_PKG_VERSION")},
                    "capabilities":{"experimentalApi":true}
                }
            })
        );
        peer.reply(&init, fixture("initialize.json")).await;
        assert_eq!(peer.read().await, json!({"method":"initialized","params":{}}));
        peer
    }

    async fn successful_connection(&mut self) -> Peer {
        let call = self.meta(&thread_id("main"));
        let mut peer = self.accept().await;
        let request = peer.read().await;
        assert_eq!(request["id"], 2);
        peer.reply(&request, fixture("thread-read.json")).await;
        assert_eq!(call.await.unwrap().unwrap().thread_id, thread_id("main"));
        peer
    }

    fn connects(&self) -> usize {
        self.server.connects.load(Ordering::SeqCst)
    }

    fn drops(&self) -> usize {
        self.server.drops.load(Ordering::SeqCst)
    }
}

struct Peer {
    lines: Lines<BufReader<ReadHalf<DuplexStream>>>,
    writer: WriteHalf<DuplexStream>,
}

impl Peer {
    async fn read(&mut self) -> Value {
        serde_json::from_str(&self.lines.next_line().await.unwrap().expect("unexpected EOF from client")).unwrap()
    }

    async fn send(&mut self, line: Value) {
        self.writer.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    }

    async fn reply(&mut self, request: &Value, mut response: Value) {
        response["id"] = request["id"].clone();
        self.send(response).await;
    }
}

async fn read_pages(meta: &str, pages: Vec<Value>) -> Result<ThreadSnapshot, HistoryError> {
    let mut harness = Harness::new();
    let reader = harness.reader.clone();
    let metadata = fixture(meta);
    let thread = metadata["result"]["thread"]["id"].clone();
    let id = thread.as_str().unwrap().to_owned();
    let call = tokio::spawn(async move { reader.read_thread(&id).await });
    let mut peer = harness.accept().await;
    let request = peer.read().await;
    assert_eq!(request, json!({"id":2, "method":"thread/read","params":{"threadId":thread}}));
    peer.reply(&request, metadata).await;
    let mut params = json!({"threadId":thread, "itemsView":"full", "sortDirection":"asc", "limit":50, "deferImages":true});
    for (index, page) in pages.into_iter().enumerate() {
        let request = peer.read().await;
        assert_eq!(request, json!({"id":index+3, "method":"thread/turns/list", "params":params}));
        params["cursor"] = page["result"]["nextCursor"].clone();
        peer.reply(&request, page).await;
    }
    call.await.unwrap()
}

async fn full_thread(page: &str) -> ThreadSnapshot {
    let meta = if page == "subagent-turns-full.json" { "subagent-thread-read.json" } else { "thread-read.json" };
    read_pages(meta, vec![fixture(page)]).await.unwrap()
}
