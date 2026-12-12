//! Async TCP server routing `/ws` WebSocket connections and static HTTP GET requests.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::Message;

use birdu_protocol::{ClientMsg, ServerMsg};

use crate::store::{SqliteWorldStore, StoreError};
use crate::world_state::{ClientId, ServerConfig, WorldRuntime};

const PEEK_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_HTTP_HEADER_BYTES: usize = 16 * 1024;
const TICK_INTERVAL: Duration = Duration::from_millis(50);

/// Errors returned by [`run_server`].
#[derive(Debug, Error)]
pub enum ServerError {
    /// Network or filesystem I/O failure.
    #[error("server I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// World persistence failure.
    #[error("world store error: {0}")]
    Store(#[from] StoreError),
    /// Runtime thread terminated unexpectedly.
    #[error("world runtime thread closed unexpectedly")]
    RuntimeClosed,
}

enum RuntimeCmd {
    RegisterClient {
        id: ClientId,
        tx: mpsc::UnboundedSender<ServerMsg>,
    },
    ClientMessage {
        id: ClientId,
        msg: ClientMsg,
    },
    Disconnect {
        id: ClientId,
    },
    Tick {
        dt_secs: f32,
    },
    Shutdown {
        ack: oneshot::Sender<Result<(), StoreError>>,
    },
}

/// Starts the authoritative WebSocket and static HTTP server on `127.0.0.1:<port>`
/// and runs until `shutdown` completes, flushing `WorldRuntime` before returning the bound port.
pub async fn run_server(
    config: ServerConfig,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<u16, ServerError> {
    run_server_with_ready(config, None, shutdown).await
}

/// Starts the server and optionally notifies `ready_tx` with the actual bound TCP port
/// before entering the accept loop.
pub async fn run_server_with_ready(
    config: ServerConfig,
    ready_tx: Option<oneshot::Sender<u16>>,
    shutdown: impl Future<Output = ()> + Send,
) -> Result<u16, ServerError> {
    let (cmd_tx, actor_handle) = spawn_runtime_actor(&config).await?;

    let listener = TcpListener::bind(("127.0.0.1", config.port)).await?;
    let actual_port = listener.local_addr()?.port();
    println!("Listening on http://127.0.0.1:{actual_port}");
    let _ = std::io::Write::flush(&mut std::io::stdout());

    if let Some(tx) = ready_tx {
        let _ = tx.send(actual_port);
    }

    let (shut_tx, _) = watch::channel(false);
    let tick_cmd_tx = cmd_tx.clone();
    let mut tick_shut_rx = shut_tx.subscribe();
    let tick_task = tokio::spawn(async move {
        let mut interval = tokio::time::interval(TICK_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        interval.tick().await;
        loop {
            tokio::select! {
                _ = tick_shut_rx.changed() => break,
                _ = interval.tick() => {
                    if tick_cmd_tx.send(RuntimeCmd::Tick { dt_secs: 0.05 }).is_err() {
                        break;
                    }
                }
            }
        }
    });

    let next_client_id = AtomicU64::new(1);
    let mut conn_tasks = JoinSet::new();
    tokio::pin!(shutdown);

    loop {
        while conn_tasks.try_join_next().is_some() {}
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _peer)) => {
                        let id = ClientId(next_client_id.fetch_add(1, Ordering::Relaxed));
                        let cmd_tx = cmd_tx.clone();
                        let static_dir = config.static_dir.clone();
                        let shut_rx = shut_tx.subscribe();
                        conn_tasks.spawn(async move {
                            handle_connection(stream, id, cmd_tx, static_dir, shut_rx).await;
                        });
                    }
                    Err(err) => {
                        eprintln!("TCP accept error: {err}");
                    }
                }
            }
        }
    }

    drop(listener);
    let _ = shut_tx.send(true);
    let _ = tick_task.await;

    let drain = async { while conn_tasks.join_next().await.is_some() {} };
    if tokio::time::timeout(Duration::from_secs(2), drain)
        .await
        .is_err()
    {
        conn_tasks.abort_all();
        while conn_tasks.join_next().await.is_some() {}
    }

    let (ack_tx, ack_rx) = oneshot::channel();
    if cmd_tx.send(RuntimeCmd::Shutdown { ack: ack_tx }).is_ok() {
        let flush_res = ack_rx.await.map_err(|_| ServerError::RuntimeClosed)?;
        let _ = actor_handle.join();
        flush_res?;
    } else {
        let _ = actor_handle.join();
    }

    Ok(actual_port)
}

async fn spawn_runtime_actor(
    config: &ServerConfig,
) -> Result<
    (
        mpsc::UnboundedSender<RuntimeCmd>,
        std::thread::JoinHandle<()>,
    ),
    ServerError,
> {
    let db_path = config.db_path.clone();
    let seed = config.seed;
    let dev_commands = config.dev_commands;
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<RuntimeCmd>();
    let (init_tx, init_rx) = oneshot::channel::<Result<(), StoreError>>();

    let handle = std::thread::spawn(move || {
        let store = match SqliteWorldStore::open(&db_path) {
            Ok(s) => s,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };
        let mut runtime = match WorldRuntime::new(Box::new(store), seed, dev_commands) {
            Ok(rt) => rt,
            Err(err) => {
                let _ = init_tx.send(Err(err));
                return;
            }
        };
        if init_tx.send(Ok(())).is_err() {
            return;
        }

        let mut clients: HashMap<ClientId, mpsc::UnboundedSender<ServerMsg>> = HashMap::new();
        while let Some(cmd) = cmd_rx.blocking_recv() {
            match cmd {
                RuntimeCmd::RegisterClient { id, tx } => {
                    clients.insert(id, tx);
                }
                RuntimeCmd::ClientMessage { id, msg } => {
                    let out = runtime.handle_client_msg(id, msg);
                    dispatch_messages(&clients, out);
                }
                RuntimeCmd::Disconnect { id } => {
                    clients.remove(&id);
                    let out = runtime.disconnect(id);
                    dispatch_messages(&clients, out);
                }
                RuntimeCmd::Tick { dt_secs } => {
                    let out = runtime.tick(dt_secs);
                    dispatch_messages(&clients, out);
                }
                RuntimeCmd::Shutdown { ack } => {
                    clients.clear();
                    let res = runtime.flush();
                    let _ = ack.send(res);
                    break;
                }
            }
        }
    });

    init_rx.await.map_err(|_| ServerError::RuntimeClosed)??;
    Ok((cmd_tx, handle))
}

fn dispatch_messages(
    clients: &HashMap<ClientId, mpsc::UnboundedSender<ServerMsg>>,
    msgs: Vec<crate::world_state::TargetedMsg>,
) {
    for targeted in msgs {
        if let Some(tx) = clients.get(&targeted.client_id) {
            let _ = tx.send(targeted.msg);
        }
    }
}

async fn handle_connection(
    stream: TcpStream,
    id: ClientId,
    cmd_tx: mpsc::UnboundedSender<RuntimeCmd>,
    static_dir: Option<PathBuf>,
    shut_rx: watch::Receiver<bool>,
) {
    let is_ws = match peek_is_websocket(&stream).await {
        Ok(val) => val,
        Err(_) => return,
    };

    if is_ws {
        handle_websocket(stream, id, cmd_tx, shut_rx).await;
    } else {
        handle_http_static(stream, static_dir).await;
    }
}

async fn peek_is_websocket(stream: &TcpStream) -> std::io::Result<bool> {
    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + PEEK_TIMEOUT;
    let mut last_len = 0usize;

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return Ok(inspect_peek_header(&buf[..last_len]));
        }
        let remaining = deadline - now;
        let n = match tokio::time::timeout(remaining, stream.peek(&mut buf)).await {
            Ok(Ok(n)) => n,
            Ok(Err(err)) => return Err(err),
            Err(_) => return Ok(inspect_peek_header(&buf[..last_len])),
        };
        if n == 0 {
            return Ok(false);
        }
        last_len = n;
        let head = &buf[..n];

        if let Some(first_line_end) = head.iter().position(|&b| b == b'\n') {
            if let Ok(line) = std::str::from_utf8(&head[..first_line_end]) {
                let target = line.split_whitespace().nth(1).unwrap_or("");
                let path = target.split('?').next().unwrap_or("");
                if path == "/ws" {
                    return Ok(true);
                }
            }
            if contains_header_end(head) || n == buf.len() {
                return Ok(inspect_peek_header(head));
            }
        }

        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn contains_header_end(buf: &[u8]) -> bool {
    buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.windows(2).any(|w| w == b"\n\n")
}

fn inspect_peek_header(buf: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(buf) else {
        return false;
    };
    let mut lines = text.lines();
    if let Some(req_line) = lines.next() {
        let target = req_line.split_whitespace().nth(1).unwrap_or("");
        let path = target.split('?').next().unwrap_or("");
        if path == "/ws" {
            return true;
        }
    }
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("upgrade")
                && value.to_ascii_lowercase().contains("websocket")
            {
                return true;
            }
        }
    }
    false
}

async fn handle_websocket(
    stream: TcpStream,
    id: ClientId,
    cmd_tx: mpsc::UnboundedSender<RuntimeCmd>,
    mut shut_rx: watch::Receiver<bool>,
) {
    let callback = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
        let path = req.uri().path();
        if path == "/ws" || path == "/" {
            Ok(resp)
        } else {
            let err = tokio_tungstenite::tungstenite::http::Response::builder()
                .status(404)
                .body(Some("WebSocket endpoint is /ws".to_string()))
                .expect("valid error response");
            Err(err)
        }
    };

    let Ok(ws_stream) = tokio_tungstenite::accept_hdr_async(stream, callback).await else {
        return;
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<ServerMsg>();
    if cmd_tx
        .send(RuntimeCmd::RegisterClient { id, tx: tx.clone() })
        .is_err()
    {
        return;
    }

    let (mut ws_write, mut ws_read) = ws_stream.split();
    loop {
        tokio::select! {
            _ = shut_rx.changed() => {
                let _ = ws_write.send(Message::Close(None)).await;
                break;
            }
            maybe_out = rx.recv() => {
                let Some(server_msg) = maybe_out else {
                    let _ = ws_write.send(Message::Close(None)).await;
                    break;
                };
                match server_msg.to_json() {
                    Ok(json) => {
                        if ws_write.send(Message::Text(json)).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        eprintln!("failed to serialize ServerMsg: {err}");
                    }
                }
            }
            maybe_in = ws_read.next() => {
                match maybe_in {
                    Some(Ok(Message::Text(text))) => {
                        match ClientMsg::from_json(&text) {
                            Ok(client_msg) => {
                                if cmd_tx.send(RuntimeCmd::ClientMessage { id, msg: client_msg }).is_err() {
                                    break;
                                }
                            }
                            Err(err) => {
                                let _ = tx.send(ServerMsg::ServerNotice {
                                    message: format!("Invalid message: {err}"),
                                });
                            }
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        let _ = tx.send(ServerMsg::ServerNotice {
                            message: "Binary WebSocket frames are not supported; send JSON text frames.".to_string(),
                        });
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        if ws_write.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                }
            }
        }
    }

    let _ = cmd_tx.send(RuntimeCmd::Disconnect { id });
}

async fn handle_http_static(mut stream: TcpStream, static_dir: Option<PathBuf>) {
    let mut raw = Vec::with_capacity(1024);
    let mut chunk = [0u8; 2048];
    let read_result = tokio::time::timeout(PEEK_TIMEOUT, async {
        loop {
            let n = stream.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
            if contains_header_end(&raw) || raw.len() >= MAX_HTTP_HEADER_BYTES {
                break;
            }
        }
        Ok::<(), std::io::Error>(())
    })
    .await;

    if read_result.is_err() || raw.is_empty() {
        return;
    }
    if raw.len() > MAX_HTTP_HEADER_BYTES {
        let _ = write_http_response(
            &mut stream,
            "431 Request Header Fields Too Large",
            "text/plain; charset=utf-8",
            b"Request headers too large",
            false,
        )
        .await;
        return;
    }

    let Ok(header_text) = std::str::from_utf8(&raw) else {
        let _ = write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            b"Invalid UTF-8 request",
            false,
        )
        .await;
        return;
    };
    let Some(req_line) = header_text.lines().next() else {
        return;
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let head_only = method == "HEAD";
    if method != "GET" && !head_only {
        let _ = write_http_response(
            &mut stream,
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed",
            false,
        )
        .await;
        return;
    }

    let Some(static_root_raw) = static_dir else {
        let _ = write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Not Found",
            head_only,
        )
        .await;
        return;
    };

    let Ok(static_root) = std::fs::canonicalize(&static_root_raw) else {
        let _ = write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Not Found",
            head_only,
        )
        .await;
        return;
    };

    let raw_path = target
        .split('?')
        .next()
        .unwrap_or("/")
        .split('#')
        .next()
        .unwrap_or("/");
    let Ok(decoded) = percent_decode(raw_path) else {
        let _ = write_http_response(
            &mut stream,
            "400 Bad Request",
            "text/plain; charset=utf-8",
            b"Invalid URL encoding",
            head_only,
        )
        .await;
        return;
    };

    if decoded.contains('\\') {
        let _ = write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            b"Forbidden",
            head_only,
        )
        .await;
        return;
    }

    let rel = decoded.trim_start_matches('/');
    let rel_str = if rel.is_empty() { "index.html" } else { rel };

    let mut clean_rel = PathBuf::new();
    for component in Path::new(rel_str).components() {
        match component {
            Component::Normal(seg) => clean_rel.push(seg),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                let _ = write_http_response(
                    &mut stream,
                    "403 Forbidden",
                    "text/plain; charset=utf-8",
                    b"Forbidden",
                    head_only,
                )
                .await;
                return;
            }
        }
    }

    let mut candidate = static_root.join(&clean_rel);
    if candidate.is_dir() {
        candidate.push("index.html");
    }

    let Ok(canonical_file) = std::fs::canonicalize(&candidate) else {
        let _ = write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Not Found",
            head_only,
        )
        .await;
        return;
    };

    if !canonical_file.starts_with(&static_root) {
        let _ = write_http_response(
            &mut stream,
            "403 Forbidden",
            "text/plain; charset=utf-8",
            b"Forbidden",
            head_only,
        )
        .await;
        return;
    }

    let Ok(body) = tokio::fs::read(&canonical_file).await else {
        let _ = write_http_response(
            &mut stream,
            "404 Not Found",
            "text/plain; charset=utf-8",
            b"Not Found",
            head_only,
        )
        .await;
        return;
    };

    let content_type = content_type_for_path(&canonical_file);
    let _ = write_http_response(&mut stream, "200 OK", content_type, &body, head_only).await;
    let _ = stream.shutdown().await;
}

fn percent_decode(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = hex_nibble(bytes[i + 1]).ok_or(())?;
            let lo = hex_nibble(bytes[i + 2]).ok_or(())?;
            let ch = (hi << 4) | lo;
            if ch == 0 {
                return Err(());
            }
            out.push(ch);
            i += 3;
        } else {
            if bytes[i] == 0 {
                return Err(());
            }
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn content_type_for_path(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        _ => "application/octet-stream",
    }
}

async fn write_http_response(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
    head_only: bool,
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(header.as_bytes()).await?;
    if !head_only && !body.is_empty() {
        stream.write_all(body).await?;
    }
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use birdu::{decode_chunk_gzip, ActionKind, ActionTarget, SkillId, VertexCoord, WORLD_CHUNKS};
    use birdu_protocol::{ClientMsg, ServerMsg};
    use futures_util::{SinkExt, StreamExt};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;
    use tokio::sync::oneshot;
    use tokio_tungstenite::tungstenite::Message;

    use super::*;

    static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("birdu_net_test_{name}_{}_{id}", std::process::id()));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    async fn read_until_server_msg<S, F>(ws: &mut S, mut pred: F) -> ServerMsg
    where
        S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
        F: FnMut(&ServerMsg) -> bool,
    {
        let deadline = tokio::time::sleep(Duration::from_secs(10));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => panic!("timed out waiting for expected ServerMsg"),
                item = ws.next() => {
                    let msg = item
                        .expect("websocket stream ended unexpectedly")
                        .expect("websocket read error");
                    if let Message::Text(txt) = msg {
                        let parsed = ServerMsg::from_json(&txt).expect("valid ServerMsg JSON");
                        if pred(&parsed) {
                            return parsed;
                        }
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn live_two_client_ws_malformed_payload_and_restart_persistence() {
        let temp = TempDir::new("ws_e2e");
        let db_path = temp.path.join("world.sqlite");

        // Start server #1 with dev_commands enabled
        let (port_tx1, port_rx1) = oneshot::channel();
        let (shut_tx1, shut_rx1) = oneshot::channel::<()>();
        let cfg1 = ServerConfig {
            port: 0,
            db_path: db_path.clone(),
            static_dir: None,
            seed: 42,
            dev_commands: true,
        };
        let handle1 = tokio::spawn(run_server_with_ready(cfg1, Some(port_tx1), async move {
            let _ = shut_rx1.await;
        }));
        let port1 = port_rx1.await.expect("server 1 bound port");
        let url1 = format!("ws://127.0.0.1:{port1}/ws");

        let (mut alice_ws, _) = tokio_tungstenite::connect_async(&url1)
            .await
            .expect("alice connect");
        let (mut bob_ws, _) = tokio_tungstenite::connect_async(&url1)
            .await
            .expect("bob connect");

        alice_ws
            .send(Message::Text(
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                }
                .to_json()
                .unwrap(),
            ))
            .await
            .unwrap();
        let alice_welcome = match read_until_server_msg(&mut alice_ws, |m| {
            matches!(m, ServerMsg::Welcome(_))
        })
        .await
        {
            ServerMsg::Welcome(w) => w,
            _ => unreachable!(),
        };

        bob_ws
            .send(Message::Text(
                ClientMsg::Join {
                    nickname: "Bob".to_string(),
                }
                .to_json()
                .unwrap(),
            ))
            .await
            .unwrap();
        let _ = read_until_server_msg(&mut bob_ws, |m| matches!(m, ServerMsg::Welcome(_))).await;

        // Send malformed garbage text -> server must stay alive and reply with ServerNotice
        alice_ws
            .send(Message::Text("not valid json {{{".into()))
            .await
            .unwrap();
        let notice = read_until_server_msg(&mut alice_ws, |m| {
            matches!(m, ServerMsg::ServerNotice { .. })
        })
        .await;
        assert!(matches!(notice, ServerMsg::ServerNotice { .. }));

        // Send Move with overflow float (1e40 -> Infinity in JSON) -> server sends ForcePosition/notice
        alice_ws
            .send(Message::Text(
                r#"{"type":"Move","x":1e40,"z":128.0,"yaw":0.0,"sprinting":false,"dt":0.05}"#
                    .into(),
            ))
            .await
            .unwrap();
        let rej = read_until_server_msg(&mut alice_ws, |m| {
            matches!(
                m,
                ServerMsg::ForcePosition { .. } | ServerMsg::ServerNotice { .. }
            )
        })
        .await;
        assert!(matches!(
            rej,
            ServerMsg::ForcePosition { .. } | ServerMsg::ServerNotice { .. }
        ));

        // Speed up Alice's dig duration and raise Digging slope allowance via dev commands
        for cmd in [
            "/setskill digging 60",
            "/setskill bodycontrol 100",
            "/setskill mindspeed 100",
        ] {
            alice_ws
                .send(Message::Text(
                    ClientMsg::DevCommand {
                        command: cmd.to_string(),
                    }
                    .to_json()
                    .unwrap(),
                ))
                .await
                .unwrap();
        }
        let _ = read_until_server_msg(&mut alice_ws, |m| {
            if let ServerMsg::PrivateState(ps) = m {
                ps.skills
                    .iter()
                    .find(|s| s.id == SkillId::MindSpeed)
                    .map(|s| s.value >= 100.0)
                    .unwrap_or(false)
            } else {
                false
            }
        })
        .await;

        // Alice digs an adjacent corner; Bob receives CornerDelta
        let corner = VertexCoord {
            x: alice_welcome.self_player.x.floor() as u16,
            z: alice_welcome.self_player.z.floor() as u16,
        };
        alice_ws
            .send(Message::Text(
                ClientMsg::RequestAction {
                    kind: ActionKind::Dig,
                    target: ActionTarget::Corner(corner),
                }
                .to_json()
                .unwrap(),
            ))
            .await
            .unwrap();

        let bob_delta =
            match read_until_server_msg(&mut bob_ws, |m| matches!(m, ServerMsg::CornerDelta(_)))
                .await
            {
                ServerMsg::CornerDelta(d) => d,
                _ => unreachable!(),
            };
        assert_eq!(bob_delta.x, corner.x);
        assert_eq!(bob_delta.z, corner.z);
        assert_eq!(bob_delta.delta, -1);

        let post_dig_private = match read_until_server_msg(&mut alice_ws, |m| {
            if let ServerMsg::PrivateState(ps) = m {
                ps.skills
                    .iter()
                    .find(|s| s.id == SkillId::Digging)
                    .map(|s| s.value > 60.0)
                    .unwrap_or(false)
            } else {
                false
            }
        })
        .await
        {
            ServerMsg::PrivateState(ps) => ps,
            _ => unreachable!(),
        };
        let saved_dig_skill = post_dig_private
            .skills
            .iter()
            .find(|s| s.id == SkillId::Digging)
            .unwrap()
            .formatted
            .clone();

        // Shut down server #1 gracefully
        let _ = shut_tx1.send(());
        let bound_port1 = handle1.await.expect("join server 1").expect("server 1 ok");
        assert_eq!(bound_port1, port1);

        // Restart server #2 on the same SQLite DB
        let (port_tx2, port_rx2) = oneshot::channel();
        let (shut_tx2, shut_rx2) = oneshot::channel::<()>();
        let cfg2 = ServerConfig {
            port: 0,
            db_path: db_path.clone(),
            static_dir: None,
            seed: 999,
            dev_commands: false,
        };
        let handle2 = tokio::spawn(run_server_with_ready(cfg2, Some(port_tx2), async move {
            let _ = shut_rx2.await;
        }));
        let port2 = port_rx2.await.expect("server 2 bound port");
        let url2 = format!("ws://127.0.0.1:{port2}/ws");

        let (mut alice_ws2, _) = tokio_tungstenite::connect_async(&url2)
            .await
            .expect("alice reconnect");
        alice_ws2
            .send(Message::Text(
                ClientMsg::Join {
                    nickname: "Alice".to_string(),
                }
                .to_json()
                .unwrap(),
            ))
            .await
            .unwrap();

        let alice_welcome2 =
            match read_until_server_msg(&mut alice_ws2, |m| matches!(m, ServerMsg::Welcome(_)))
                .await
            {
                ServerMsg::Welcome(w) => w,
                _ => unreachable!(),
            };
        let restarted_dig_skill = alice_welcome2
            .private_state
            .skills
            .iter()
            .find(|s| s.id == SkillId::Digging)
            .unwrap()
            .formatted
            .clone();
        assert_eq!(restarted_dig_skill, saved_dig_skill);

        // Verify modified corner height survived restart in the chunk snapshot
        let target_cx = (corner.x as usize / 32) as u8;
        let target_cz = (corner.z as usize / 32) as u8;
        let snap = match read_until_server_msg(&mut alice_ws2, |m| {
            matches!(
                m,
                ServerMsg::ChunkSnapshot(c) if c.cx == target_cx && c.cz == target_cz
            )
        })
        .await
        {
            ServerMsg::ChunkSnapshot(s) => s,
            _ => unreachable!(),
        };
        let decoded = decode_chunk_gzip(&snap.gzip_bytes).expect("decode restarted chunk");
        let lx = corner.x as usize % 32;
        let lz = corner.z as usize % 32;
        assert_eq!(decoded.soil[lz * 33 + lx], bob_delta.new_soil);
        assert_eq!(alice_welcome2.world_chunks, WORLD_CHUNKS as u8);

        let _ = shut_tx2.send(());
        handle2.await.expect("join server 2").expect("server 2 ok");
    }

    async fn http_get(port: u16, path: &str) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect http");
        let req =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        stream.read_to_end(&mut resp).await.unwrap();
        String::from_utf8_lossy(&resp).to_string()
    }

    #[tokio::test]
    async fn static_http_serves_content_types_and_blocks_path_traversal() {
        let temp = TempDir::new("static_http");
        let static_dir = temp.path.join("public");
        std::fs::create_dir_all(&static_dir).unwrap();
        std::fs::write(static_dir.join("index.html"), "<h1>Birdu</h1>").unwrap();
        std::fs::write(static_dir.join("app.js"), "console.log('ok');").unwrap();
        std::fs::write(static_dir.join("style.css"), "body { margin: 0; }").unwrap();
        std::fs::write(static_dir.join("meta.json"), "{\"ok\":true}").unwrap();
        std::fs::write(static_dir.join("icon.svg"), "<svg></svg>").unwrap();
        std::fs::write(static_dir.join("pixel.png"), [137u8, 80, 78, 71]).unwrap();
        std::fs::write(temp.path.join("secret.txt"), "TOP_SECRET").unwrap();

        let (port_tx, port_rx) = oneshot::channel();
        let (shut_tx, shut_rx) = oneshot::channel::<()>();
        let cfg = ServerConfig {
            port: 0,
            db_path: temp.path.join("world.sqlite"),
            static_dir: Some(static_dir),
            seed: 42,
            dev_commands: false,
        };
        let handle = tokio::spawn(run_server_with_ready(cfg, Some(port_tx), async move {
            let _ = shut_rx.await;
        }));
        let port = port_rx.await.expect("bound port");

        let root_resp = http_get(port, "/").await;
        assert!(root_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(root_resp.contains("text/html"));
        assert!(root_resp.contains("<h1>Birdu</h1>"));

        let js_resp = http_get(port, "/app.js?cache=1").await;
        assert!(js_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(js_resp.contains("application/javascript"));

        let css_resp = http_get(port, "/style.css").await;
        assert!(css_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(css_resp.contains("text/css"));

        let json_resp = http_get(port, "/meta.json").await;
        assert!(json_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(json_resp.contains("application/json"));

        let svg_resp = http_get(port, "/icon.svg").await;
        assert!(svg_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(svg_resp.contains("image/svg+xml"));

        let png_resp = http_get(port, "/pixel.png").await;
        assert!(png_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(png_resp.contains("image/png"));

        for bad_path in ["/../secret.txt", "/%2e%2e/secret.txt", "/missing.txt"] {
            let resp = http_get(port, bad_path).await;
            assert!(
                !resp.contains("TOP_SECRET"),
                "traversal leaked for {bad_path}"
            );
            assert!(
                resp.starts_with("HTTP/1.1 403") || resp.starts_with("HTTP/1.1 404"),
                "expected 403 or 404 for {bad_path}, got: {resp}"
            );
        }

        let _ = shut_tx.send(());
        handle.await.unwrap().unwrap();
    }
}
