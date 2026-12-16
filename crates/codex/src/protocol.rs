//! One task owns both pipes and all pending replies for a single app-server.

use crate::HistoryError;
use serde_json::{Value, json};
use std::any::Any;
use std::collections::BTreeMap;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader, Split};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio::time::{Instant, sleep_until, timeout_at};

pub trait Connector: Send + Sync + 'static {
    fn connect(&self) -> Pin<Box<dyn Future<Output = Result<Connection, HistoryError>> + Send + '_>>;
}

pub struct Connection {
    pub reader: Box<dyn AsyncRead + Send + Unpin>,
    pub writer: Box<dyn AsyncWrite + Send + Unpin>,
    /// The process must live exactly as long as its pipes.
    pub guard: Option<Box<dyn Any + Send>>,
}

pub(crate) struct Client {
    connector: Arc<dyn Connector>,
    timeout: Duration,
    idle: Duration,
    active: Mutex<Option<Active>>,
}

struct Active {
    session: Session,
    connected: Arc<AtomicBool>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Client {
    pub fn new(connector: Arc<dyn Connector>, timeout: Duration, idle: Duration) -> Self {
        Self { connector, timeout, idle, active: Mutex::new(None) }
    }

    pub fn session(&self) -> Session {
        // Only session selection is serialized. No I/O happens under this lock.
        let mut active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(current) = active.as_ref()
            && !current.session.0.is_closed()
        {
            return current.session.clone();
        }
        let (tx, rx) = mpsc::unbounded_channel();
        let session = Session(tx);
        let connected = Arc::new(AtomicBool::new(false));
        // Dropping the last reader also closes this channel, including during a stalled handshake.
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve(self.connector.clone(), rx, self.timeout, self.idle, connected.clone(), stopped));
        *active = Some(Active { session: session.clone(), connected, stop, task });
        session
    }

    pub fn is_running(&self) -> bool {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner());
        active.as_ref().is_some_and(|a| a.connected.load(Ordering::Acquire) && !a.session.0.is_closed())
    }

    pub async fn shutdown(&self) {
        let active = self.active.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(active) = active {
            let _ = active.stop.send(());
            let _ = active.task.await;
        }
    }
}

#[derive(Clone)]
pub(crate) struct Session(mpsc::UnboundedSender<Request>);

type Reply = oneshot::Sender<Result<Value, HistoryError>>;

struct Request {
    method: &'static str,
    params: Value,
    reply: Reply,
}

impl Session {
    pub async fn call(&self, method: &'static str, params: Value) -> Result<Value, HistoryError> {
        let (reply, result) = oneshot::channel();
        self.0.send(Request { method, params, reply }).map_err(|_| HistoryError::Disconnected)?;
        result.await.unwrap_or(Err(HistoryError::Disconnected))
    }
}

type Lines = Split<BufReader<Box<dyn AsyncRead + Send + Unpin>>>;
type Outbox = mpsc::UnboundedSender<Value>;

async fn serve(
    connector: Arc<dyn Connector>,
    mut calls: mpsc::UnboundedReceiver<Request>,
    timeout: Duration,
    idle: Duration,
    connected: Arc<AtomicBool>,
    mut stopped: oneshot::Receiver<()>,
) {
    let Some(first) = calls.recv().await else { return };
    let deadline = Instant::now() + timeout;
    let connection = tokio::select! {
        _ = &mut stopped => return,
        result = timeout_at(deadline, connector.connect()) => result.unwrap_or(Err(HistoryError::Timeout)),
    };
    let Connection { reader, writer, guard } = match connection {
        Ok(connection) => connection,
        Err(error) => {
            calls.close();
            let _ = first.reply.send(Err(error));
            return;
        }
    };
    connected.store(true, Ordering::Release);
    let mut lines = BufReader::new(reader).split(b'\n');
    let (outbox, outgoing) = mpsc::unbounded_channel();
    // IDs and deadlines increase together, so the first outstanding ID expires first.
    let mut pending: BTreeMap<u64, (Instant, Reply)> = BTreeMap::new();
    let mut next = Some(first);
    let run = async {
        timeout_at(deadline, initialize(&mut lines, &outbox)).await.map_err(|_| HistoryError::Timeout)??;
        let mut id = 1u64;
        let mut idle_until = Instant::now() + idle;
        loop {
            if let Some(request) = next.take() {
                id += 1;
                pending.insert(id, (Instant::now() + timeout, request.reply));
                enqueue(&outbox, json!({ "id": id, "method": request.method, "params": request.params }))?;
            }

            let until = pending.first_key_value().map_or(idle_until, |(_, (deadline, _))| *deadline);
            tokio::select! {
                _ = sleep_until(until) => {
                    return if pending.is_empty() { Ok(()) } else { Err(HistoryError::Timeout) };
                }
                request = calls.recv() => {
                    let Some(request) = request else { return Ok(()) };
                    next = Some(request);
                }
                incoming = response(&mut lines, &outbox) => {
                    let (id, result) = incoming?;
                    if let Some((_, reply)) = pending.remove(&id) {
                        let _ = reply.send(result);
                        if pending.is_empty() {
                            idle_until = Instant::now() + idle;
                        }
                    }
                }
            }
        }
    };

    // A full stdin pipe must not block stdout or the request deadline.
    let result = tokio::select! {
        _ = stopped => Err(HistoryError::Disconnected),
        result = run => result,
        _ = write_messages(writer, outgoing) => Err(HistoryError::Disconnected),
    };
    calls.close();
    crate::process::close(guard).await;
    // Only the oldest waiter gets a timeout or handshake error. Dropping the remaining
    // senders tells all other waiters that their connection is gone.
    let oldest = next.map(|r| r.reply).or_else(|| pending.pop_first().map(|(_, (_, reply))| reply));
    if let (Err(error), Some(reply)) = (result, oldest) {
        let _ = reply.send(Err(error));
    }
}

async fn initialize(lines: &mut Lines, outbox: &Outbox) -> Result<(), HistoryError> {
    let params = json!({
        "clientInfo": {"name": "collaborator", "title": "Collaborator", "version": env!("CARGO_PKG_VERSION")},
        "capabilities": {"experimentalApi": true}
    });
    enqueue(outbox, json!({ "method": "initialize", "id": 1, "params": params }))?;
    loop {
        let (id, result) = response(lines, outbox).await?;
        if id == 1 {
            if !result?.is_object() {
                return Err(HistoryError::Protocol("expected initialize result".into()));
            }
            return enqueue(outbox, json!({ "method": "initialized", "params": {} }));
        }
    }
}

fn enqueue(outbox: &Outbox, message: Value) -> Result<(), HistoryError> {
    outbox.send(message).map_err(|_| HistoryError::Disconnected)
}

async fn write_messages(mut writer: impl AsyncWrite + Unpin, mut messages: mpsc::UnboundedReceiver<Value>) -> std::io::Result<()> {
    while let Some(message) = messages.recv().await {
        let mut line = message.to_string().into_bytes();
        line.push(b'\n');
        writer.write_all(&line).await?;
        writer.flush().await?;
    }
    Ok(())
}

async fn response(lines: &mut Lines, outbox: &Outbox) -> Result<(u64, Result<Value, HistoryError>), HistoryError> {
    loop {
        let line = lines.next_segment().await.map_err(|_| HistoryError::Disconnected)?.ok_or(HistoryError::Disconnected)?;
        let Ok(mut message) = serde_json::from_slice::<Value>(&line) else { continue };
        let Some(id) = message.get("id") else { continue };
        if message.get("result").is_some() || message.get("error").is_some() {
            let Some(id) = id.as_u64() else { continue };
            let result = match message.get("error") {
                Some(err) => Err(server_error(err)),
                None => Ok(message["result"].take()),
            };
            return Ok((id, result));
        }
        if message.get("method").is_some() {
            // Leaving a reverse request unanswered can stall unrelated reads.
            enqueue(outbox, json!({ "id": id, "error": { "code": -32601, "message": "not supported" } }))?;
        }
    }
}

fn server_error(error: &Value) -> HistoryError {
    let (Some(code), Some(message)) = (error["code"].as_i64(), error["message"].as_str()) else {
        return HistoryError::Protocol("malformed app-server error".into());
    };
    let lower = message.to_ascii_lowercase();
    if lower.starts_with("thread not loaded") || lower.starts_with("invalid thread id") || lower.contains("not found") {
        HistoryError::ThreadNotFound
    } else {
        HistoryError::Server { code, message: message.into() }
    }
}
