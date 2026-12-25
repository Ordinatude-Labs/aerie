//! A separate, read-only broadcast of the hub scene.
//!
//! `aerie-broadcast` polls the hub's loopback workspace reads, draws a fixed 2D map, and serves it
//! as MPEG-TS for an HDHomeRun-compatible Plex tuner and as HLS for a browser or a TV. It is a
//! separate process on purpose: ffmpeg is an external program, the hub gains no media dependency,
//! and the encoder starts only when a viewer connects.
//!
//! The token is the one the owner minted in Settings → Management. It is checked against the hub on
//! every stream request, so disabling the broadcast revokes it without restarting this process. The
//! token is never logged or drawn.

#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod encoder;
mod hdhr;
mod scene;
mod ssdp;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aerie_core::{AerieError, Result};
use aerie_hub::http::{Limits, Target, exchange, get_request, post_request};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tracing::{info, warn};

use encoder::{ensure_hls, ensure_ts, ffmpeg_version, touch_hls};
use scene::{Bot, Message, Scene};

/// The hub address the process reads from by default.
pub const DEFAULT_HUB: &str = "http://127.0.0.1:8787";
/// The port Plex and a browser reach by default.
pub const DEFAULT_LISTEN: &str = "0.0.0.0:7090";
/// The path the hub answers a broadcast token check on.
const VERIFY_PATH: &str = "/window/broadcast/verify";
/// The path the hub hands a rotated token to this process on.
const CLAIM_PATH: &str = "/window/broadcast/rotate-claim";

/// Everything the process needs to start.
#[derive(Clone, Debug)]
pub struct Config {
    /// The hub base address, with or without `http://`.
    pub hub: String,
    /// The address this listener binds.
    pub listen: String,
    /// The base URL written into discovery and the lineup. Derived from the request when absent.
    pub public_url: Option<String>,
    /// The broadcast token the owner minted.
    pub token: String,
    /// Frame width.
    pub width: u32,
    /// Frame height.
    pub height: u32,
    /// Frames per second.
    pub fps: u32,
    /// How long an encoder keeps running after the last viewer leaves.
    pub linger: Duration,
    /// Where HLS segments are written.
    pub segment_dir: PathBuf,
}

impl Config {
    /// A configuration for the default hub and port.
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        let segment_dir =
            std::env::temp_dir().join(format!("aerie-broadcast-{}", std::process::id()));
        Self {
            hub: DEFAULT_HUB.to_owned(),
            listen: DEFAULT_LISTEN.to_owned(),
            public_url: None,
            token: token.into(),
            width: 1280,
            height: 720,
            fps: 8,
            linger: Duration::from_secs(30),
            segment_dir,
        }
    }
}

/// The process state shared by the listener, the encoders, and the scene poller.
pub(crate) struct State {
    pub(crate) config: Config,
    hub: Target,
    /// The token the hub currently accepts. It starts as the configured one and is replaced when
    /// the owner rotates it, so the process keeps serving without a restart.
    token: Mutex<String>,
    /// The stored broadcast scope the hub reported on the last token check (`lan` or `public`).
    scope: Mutex<String>,
    scene: Mutex<Scene>,
    pub(crate) ts: TsEncoder,
    pub(crate) hls: HlsEncoder,
    ffmpeg: Option<String>,
}

pub(crate) struct TsEncoder {
    pub(crate) running: AtomicBool,
    pub(crate) viewers: AtomicI64,
    pub(crate) last_viewer: AtomicI64,
    pub(crate) tx: tokio::sync::broadcast::Sender<Vec<u8>>,
}

pub(crate) struct HlsEncoder {
    pub(crate) running: AtomicBool,
    pub(crate) last_viewer: AtomicI64,
    /// Bumped every time the encoder starts, so a TS tailer knows the segment numbering restarted.
    pub(crate) generation: AtomicI64,
}

impl State {
    fn new(config: Config, hub: Target) -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(32);
        let token = Mutex::new(config.token.clone());
        Self {
            config,
            hub,
            token,
            scope: Mutex::new("lan".to_owned()),
            scene: Mutex::new(Scene::default()),
            ts: TsEncoder {
                running: AtomicBool::new(false),
                viewers: AtomicI64::new(0),
                last_viewer: AtomicI64::new(0),
                tx,
            },
            hls: HlsEncoder {
                running: AtomicBool::new(false),
                last_viewer: AtomicI64::new(0),
                generation: AtomicI64::new(0),
            },
            ffmpeg: ffmpeg_version(),
        }
    }

    /// The token this process presents to the hub.
    fn token(&self) -> String {
        match self.token.lock() {
            Ok(token) => token.clone(),
            Err(error) => error.into_inner().clone(),
        }
    }

    /// Holds a token that replaced the one this process started with.
    fn hold(&self, token: &str) {
        match self.token.lock() {
            Ok(mut current) => *current = token.to_owned(),
            Err(error) => *error.into_inner() = token.to_owned(),
        }
    }

    /// The stored broadcast scope from the hub's last token check.
    fn scope(&self) -> String {
        match self.scope.lock() {
            Ok(scope) => scope.clone(),
            Err(error) => error.into_inner().clone(),
        }
    }

    /// Records the scope a token check reported.
    fn hold_scope(&self, scope: &str) {
        if !matches!(scope, "lan" | "public") {
            return;
        }
        match self.scope.lock() {
            Ok(mut current) => *current = scope.to_owned(),
            Err(error) => *error.into_inner() = scope.to_owned(),
        }
    }

    /// Whether the hub accepts this process's token, claiming a rotation when it no longer does.
    ///
    /// A refusal is the hub saying the token was revoked or rotated. An unreachable hub is neither,
    /// so the process keeps the token it has and tries again on the next request.
    async fn enabled(&self) -> bool {
        let token = self.token();
        match self.verify(&token).await {
            Ok(true) => true,
            Ok(false) => {
                if self.adopt_rotation(&token).await {
                    return true;
                }
                // A concurrent request may have claimed the replacement a moment
                // before this one; the claim is one-shot, so the loser reads the
                // token the winner already holds rather than reporting the
                // broadcast off.
                let held = self.token();
                held != token && self.verify(&held).await.unwrap_or(false)
            }
            Err(_) => false,
        }
    }

    /// Asks the hub for the token that replaced this one and holds it once the hub accepts it.
    ///
    /// The old token is the proof: the hub hands the replacement only to the process the rotation
    /// displaced, on loopback, once, and within its claim window.
    async fn adopt_rotation(&self, previous: &str) -> bool {
        let Ok(body) = serde_json::to_vec(&serde_json::json!({"token": previous})) else {
            return false;
        };
        let Ok(answer) = self.post_json(CLAIM_PATH, &body).await else {
            return false;
        };
        if answer.get("claimed").and_then(Value::as_bool) != Some(true) {
            return false;
        }
        let Some(token) = answer
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
        else {
            return false;
        };
        if !self.verify(token).await.unwrap_or(false) {
            return false;
        }
        self.hold(token);
        info!("the broadcast token was rotated; the new one is in use");
        true
    }

    async fn verify(&self, token: &str) -> Result<bool> {
        let body = serde_json::to_vec(&serde_json::json!({ "token": token }))
            .map_err(|error| AerieError::Storage(format!("the token body: {error}")))?;
        let answer = self.post_json(VERIFY_PATH, &body).await?;
        if let Some(scope) = answer.get("scope").and_then(Value::as_str) {
            self.hold_scope(scope);
        }
        Ok(answer
            .get("valid")
            .and_then(Value::as_bool)
            .unwrap_or(false))
    }

    async fn get_scene(&self) -> Result<Value> {
        let token = self.token();
        let request = get_request(
            &self.hub,
            aerie_hub::api::SCENE_PATH,
            &[(aerie_hub::api::BROADCAST_TOKEN_HEADER, token.as_str())],
        )?;
        self.exchange(request).await
    }

    async fn post_json(&self, path: &str, body: &[u8]) -> Result<Value> {
        let request = post_request(&self.hub, path, &[], "application/json", body)?;
        self.exchange(request).await
    }

    async fn exchange(&self, request: Vec<u8>) -> Result<Value> {
        let answer = exchange(&self.hub, &Limits::default(), &request).await?;
        if answer.status != 200 {
            return Err(AerieError::Invalid(format!(
                "the hub answered {}",
                answer.status
            )));
        }
        serde_json::from_slice(&answer.body)
            .map_err(|error| AerieError::Storage(format!("the hub's answer: {error}")))
    }

    fn snapshot(&self) -> Result<Scene> {
        self.scene
            .lock()
            .map(|scene| scene.clone())
            .map_err(|error| AerieError::Storage(format!("the scene lock: {error}")))
    }
}

/// Starts the broadcast process and serves until the listener stops.
///
/// # Errors
///
/// Returns a configuration error when the hub address, token, or listen address is unusable, and a
/// storage error when the listener cannot bind.
pub async fn run(config: Config) -> Result<()> {
    let hub = parse_hub(&config.hub)?;
    let state = Arc::new(State::new(config, hub));
    let initial = state.token();
    if !state.verify(&initial).await? && !state.adopt_rotation(&initial).await {
        return Err(AerieError::PolicyDenied(
            "the broadcast token is not accepted; enable the broadcast in Settings → Management and use the token it shows once".to_owned(),
        ));
    }
    match &state.ffmpeg {
        Some(version) => info!(%version, "ffmpeg found"),
        None => warn!("ffmpeg was not found; stream requests will be refused"),
    }
    let poller = Arc::clone(&state);
    tokio::spawn(async move { poll_scene(poller).await });
    ssdp::spawn(Arc::clone(&state));
    serve(state).await
}

fn parse_hub(address: &str) -> Result<Target> {
    let address = address
        .trim()
        .strip_prefix("http://")
        .or_else(|| address.trim().strip_prefix("https://"))
        .unwrap_or(address.trim());
    Target::parse(address)
}

async fn poll_scene(state: Arc<State>) {
    loop {
        let now = now_unix();
        // The scene needs this process's own broadcast token. A refusal means the token was
        // revoked or rotated; verify and adopt a rotation once before giving up on this tick.
        let snapshot = match state.get_scene().await {
            Ok(snapshot) => Some(snapshot),
            Err(_) => {
                if state.enabled().await {
                    state.get_scene().await.ok()
                } else {
                    None
                }
            }
        };
        if let Some(snapshot) = snapshot {
            let mut scene = Scene {
                bots: parse_bots(&snapshot),
                messages: parse_messages(&snapshot),
                updated_at: snapshot
                    .get("updated_at")
                    .and_then(Value::as_i64)
                    .unwrap_or(now),
            };
            scene
                .messages
                .retain(|message| now - message.created_at <= 60);
            if let Ok(mut current) = state.scene.lock() {
                *current = scene;
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

fn parse_bots(value: &Value) -> Vec<Bot> {
    value
        .get("bots")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| Bot {
                    id: string(row, "id"),
                    name: string(row, "name"),
                    role: string(row, "role"),
                    model: string(row, "model"),
                    enabled: row.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                    computer: string(row, "computer"),
                    color: string(row, "color"),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_messages(value: &Value) -> Vec<Message> {
    value
        .get("messages")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .map(|row| Message {
                    from: string(row, "from"),
                    to: string(row, "to"),
                    created_at: row.get("created_at").and_then(Value::as_i64).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn string(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

async fn serve(state: Arc<State>) -> Result<()> {
    let listener = TcpListener::bind(&state.config.listen)
        .await
        .map_err(|error| {
            AerieError::Config(format!("cannot listen on {}: {error}", state.config.listen))
        })?;
    info!(address = %state.config.listen, "aerie-broadcast is listening");
    loop {
        let (stream, peer) = listener
            .accept()
            .await
            .map_err(|error| AerieError::Storage(format!("the broadcast listener: {error}")))?;
        let state = Arc::clone(&state);
        tokio::spawn(async move {
            if let Err(error) = handle(state, stream, peer).await {
                warn!(%error, %peer, "one broadcast request failed");
            }
        });
    }
}

async fn handle(state: Arc<State>, mut stream: TcpStream, peer: SocketAddr) -> Result<()> {
    let request = read_request(&mut stream).await?;
    let Some(request) = request else {
        return Ok(());
    };
    let _ = peer;
    let response = if request.method == "GET" {
        route(&state, &request).await
    } else {
        text(405, "the broadcast is read only; use GET")
    };
    match response {
        Response::Json { status, body } => {
            write_head(&mut stream, status, "application/json", body.len()).await?;
            stream
                .write_all(body.as_bytes())
                .await
                .map_err(|error| AerieError::Storage(format!("the response body: {error}")))?;
        }
        Response::Text {
            status,
            body,
            content_type,
        } => {
            write_head(&mut stream, status, content_type, body.len()).await?;
            stream
                .write_all(&body)
                .await
                .map_err(|error| AerieError::Storage(format!("the response body: {error}")))?;
        }
        Response::Stream { receiver, guard } => {
            let _guard = guard;
            write_head(&mut stream, 200, "video/mp2t", 0).await?;
            stream
                .flush()
                .await
                .map_err(|error| AerieError::Storage(format!("the response flush: {error}")))?;
            let mut receiver = receiver;
            loop {
                match receiver.recv().await {
                    Ok(chunk) => {
                        if stream.write_all(&chunk).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
    let _ = stream.shutdown().await;
    Ok(())
}

enum Response {
    Json {
        status: u16,
        body: String,
    },
    Text {
        status: u16,
        body: Vec<u8>,
        content_type: &'static str,
    },
    Stream {
        receiver: tokio::sync::broadcast::Receiver<Vec<u8>>,
        guard: ViewerGuard,
    },
}

async fn route(state: &Arc<State>, request: &Request) -> Response {
    let enabled = state.enabled().await;
    if request.path != "/health" && !enabled {
        // Disabling the broadcast revokes this process's token; discovery and the tuner disappear
        // with it, not only the stream.
        return text(404, "the broadcast is off");
    }
    let base = base_url(state, request);
    let token = state.token();
    match request.path.as_str() {
        "/discover.json" => json(
            200,
            hdhr::discover(&base, env!("CARGO_PKG_VERSION")).to_string(),
        ),
        "/lineup_status.json" => json(200, hdhr::lineup_status().to_string()),
        "/lineup.json" => json(200, hdhr::lineup(&base, &token).to_string()),
        "/device.xml" => Response::Text {
            status: 200,
            body: hdhr::device_xml(&base).into_bytes(),
            content_type: "application/xml",
        },
        "/xmltv.xml" => Response::Text {
            status: 200,
            body: hdhr::xmltv(now_unix()).into_bytes(),
            content_type: "application/xml",
        },
        "/health" => json(200, health_document(state, enabled).to_string()),
        "/" => Response::Text {
            status: 200,
            body: hdhr::player_page().into_bytes(),
            content_type: "text/html; charset=utf-8",
        },
        path if path == "/auto/v1" || path == "/auto/v1.ts" => stream_ts(state, request).await,
        "/hls/index.m3u8" => playlist(state, request).await,
        path if path.starts_with("/hls/") && path.ends_with(".ts") => segment(state, request).await,
        _ => text(404, "no such broadcast path"),
    }
}

/// The `/health` document: process state, the stored scope, and the optional ffmpeg.
fn health_document(state: &State, enabled: bool) -> Value {
    serde_json::json!({
        "process": "aerie-broadcast",
        "enabled": enabled,
        "scope": state.scope(),
        "ffmpeg": state.ffmpeg.clone(),
        "bots": state.snapshot().map(|scene| scene.bots.len()).unwrap_or(0),
        "ts_viewers": state.ts.viewers.load(Ordering::SeqCst),
        "hls_running": state.hls.running.load(Ordering::SeqCst),
    })
}

async fn stream_ts(state: &Arc<State>, request: &Request) -> Response {
    if !authorized(state, request).await {
        return text(403, "the broadcast token is missing or no longer valid");
    }
    if state.ffmpeg.is_none() {
        return text(
            503,
            "ffmpeg is not installed on the machine running the hub",
        );
    }
    // The tuner is served from the same segments HLS uses, so one encoder drives both outputs.
    if let Err(error) = ensure_hls(state).await {
        return text(503, error.message());
    }
    let guard = ViewerGuard::new(Arc::clone(state));
    match ensure_ts(state).await {
        Ok(receiver) => Response::Stream { receiver, guard },
        Err(error) => text(503, error.message()),
    }
}

async fn playlist(state: &Arc<State>, request: &Request) -> Response {
    if !authorized(state, request).await {
        return text(403, "the broadcast token is missing or no longer valid");
    }
    if state.ffmpeg.is_none() {
        return text(
            503,
            "ffmpeg is not installed on the machine running the hub",
        );
    }
    if let Err(error) = ensure_hls(state).await {
        return text(503, error.message());
    }
    touch_hls(state);
    let path = state.config.segment_dir.join("index.m3u8");
    if !wait_for(&path, Duration::from_secs(5)).await {
        return text(503, "the encoder has not written a playlist yet");
    }
    let Ok(body) = tokio::fs::read_to_string(&path).await else {
        return text(503, "the playlist could not be read");
    };
    let token = request
        .token()
        .map(|token| format!("?token={}", hdhr::encode(&token)))
        .unwrap_or_default();
    let rewritten: Vec<String> = body
        .lines()
        .map(|line| {
            if line.is_empty() || line.starts_with('#') {
                line.to_owned()
            } else {
                format!("{line}{token}")
            }
        })
        .collect();
    Response::Text {
        status: 200,
        body: rewritten.join("\n").into_bytes(),
        content_type: "application/vnd.apple.mpegurl",
    }
}

async fn segment(state: &Arc<State>, request: &Request) -> Response {
    if !authorized(state, request).await {
        return text(403, "the broadcast token is missing or no longer valid");
    }
    if state.ffmpeg.is_none() {
        return text(
            503,
            "ffmpeg is not installed on the machine running the hub",
        );
    }
    touch_hls(state);
    if let Err(error) = ensure_hls(state).await {
        return text(503, error.message());
    }
    let name = request.path.rsplit('/').next().unwrap_or_default();
    if name.contains("..") || name.contains('/') {
        return text(404, "no such segment");
    }
    let path = state.config.segment_dir.join(name);
    if !wait_for(&path, Duration::from_secs(3)).await {
        return text(404, "no such segment yet");
    }
    match tokio::fs::read(&path).await {
        Ok(body) => Response::Text {
            status: 200,
            body,
            content_type: "video/mp2t",
        },
        Err(_) => text(404, "no such segment"),
    }
}

async fn authorized(state: &Arc<State>, request: &Request) -> bool {
    let Some(token) = request.token() else {
        return false;
    };
    state.verify(&token).await.unwrap_or(false)
}

struct ViewerGuard {
    state: Arc<State>,
}

impl ViewerGuard {
    fn new(state: Arc<State>) -> Self {
        state.ts.viewers.fetch_add(1, Ordering::SeqCst);
        state.ts.last_viewer.store(now_unix(), Ordering::SeqCst);
        Self { state }
    }
}

impl Drop for ViewerGuard {
    fn drop(&mut self) {
        self.state.ts.viewers.fetch_sub(1, Ordering::SeqCst);
        self.state
            .ts
            .last_viewer
            .store(now_unix(), Ordering::SeqCst);
    }
}

async fn wait_for(path: &std::path::Path, limit: Duration) -> bool {
    let deadline = std::time::Instant::now() + limit;
    while std::time::Instant::now() < deadline {
        if tokio::fs::metadata(path).await.is_ok() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

pub(crate) fn base_url_for_ssdp(state: &State) -> String {
    public_or_local(state)
}

/// The configured public URL, or the machine's own address and the listen port.
fn public_or_local(state: &State) -> String {
    if let Some(url) = &state.config.public_url {
        return url.trim_end_matches('/').to_owned();
    }
    let port = state
        .config
        .listen
        .rsplit_once(':')
        .map(|(_, port)| port)
        .unwrap_or("7090");
    format!("http://{}:{port}", ssdp::local_ip())
}

fn base_url(state: &State, request: &Request) -> String {
    if state.config.public_url.is_some() {
        return public_or_local(state);
    }
    match request.header("host") {
        Some(host) => format!("http://{}", host.trim()),
        None => public_or_local(state),
    }
}

fn json(status: u16, body: String) -> Response {
    Response::Json { status, body }
}

fn text(status: u16, body: &str) -> Response {
    Response::Text {
        status,
        body: body.as_bytes().to_vec(),
        content_type: "text/plain; charset=utf-8",
    }
}

struct Request {
    method: String,
    path: String,
    query: String,
    headers: Vec<(String, String)>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn token(&self) -> Option<String> {
        if let Some(token) = self
            .query
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(key, _)| *key == "token")
            .map(|(_, value)| value.to_owned())
        {
            return Some(token);
        }
        self.header("authorization")
            .and_then(|value| value.strip_prefix("Bearer "))
            .map(|token| token.trim().to_owned())
    }
}

async fn read_request(stream: &mut TcpStream) -> Result<Option<Request>> {
    let mut raw = Vec::with_capacity(1024);
    let mut buffer = [0u8; 1024];
    loop {
        let read = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut buffer))
            .await
            .map_err(|_| AerieError::Invalid("the request timed out".to_owned()))?
            .map_err(|error| AerieError::Storage(format!("the request read: {error}")))?;
        if read == 0 {
            return Ok(None);
        }
        raw.extend_from_slice(&buffer[..read]);
        if raw.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if raw.len() > 32 * 1024 {
            return Err(AerieError::Invalid(
                "the request head is too large".to_owned(),
            ));
        }
    }
    let text = String::from_utf8(raw)
        .map_err(|_| AerieError::Invalid("the request head is not UTF-8".to_owned()))?;
    let mut lines = text.lines().map(|line| line.trim_end_matches('\r'));
    let Some(line) = lines.next() else {
        return Ok(None);
    };
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
        .collect();
    Ok(Some(Request {
        method,
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
    }))
}

async fn write_head(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    length: usize,
) -> Result<()> {
    let reason = match status {
        200 => "OK",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        503 => "Service Unavailable",
        _ => "Error",
    };
    let head = if length == 0 && content_type == "video/mp2t" {
        format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nConnection: close\r\n\r\n"
        )
    } else {
        format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
        )
    };
    stream
        .write_all(head.as_bytes())
        .await
        .map_err(|error| AerieError::Storage(format!("the response head: {error}")))
}

/// Returns the current Unix time in seconds.
pub(crate) fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_reads_a_path_and_a_token() {
        let request = Request {
            method: "GET".to_owned(),
            path: "/auto/v1".to_owned(),
            query: "token=aerie-broadcast-abc".to_owned(),
            headers: Vec::new(),
        };
        assert_eq!(request.token().as_deref(), Some("aerie-broadcast-abc"));
    }

    #[test]
    fn a_rotated_token_replaces_the_one_the_process_started_with() {
        let state = State::new(
            Config::new("aerie-broadcast-old"),
            parse_hub("127.0.0.1:8787").unwrap(),
        );
        assert_eq!(state.token(), "aerie-broadcast-old");
        state.hold("aerie-broadcast-new");
        assert_eq!(state.token(), "aerie-broadcast-new");
    }

    #[test]
    fn the_health_document_reports_the_stored_scope_and_optional_ffmpeg() {
        let state = State::new(
            Config::new("aerie-broadcast-token"),
            parse_hub("127.0.0.1:8787").unwrap(),
        );
        let health = health_document(&state, true);
        assert_eq!(health["process"], "aerie-broadcast");
        assert_eq!(health["enabled"], true);
        assert_eq!(health["scope"], "lan");
        assert!(health.as_object().unwrap().contains_key("ffmpeg"));
        state.hold_scope("public");
        assert_eq!(health_document(&state, true)["scope"], "public");
        // An unknown value is not stored as typed.
        state.hold_scope("internet");
        assert_eq!(health_document(&state, true)["scope"], "public");
    }

    #[test]
    fn a_hub_address_may_carry_a_scheme() {
        let target = parse_hub("http://127.0.0.1:8787").unwrap();
        assert_eq!(target.host, "127.0.0.1");
        assert_eq!(target.port, 8787);
        assert!(!target.tls);
    }

    #[test]
    fn the_scene_keeps_endpoints_and_never_a_message_body() {
        let value = serde_json::json!({
            "bots": [{
                "id": "bot-1",
                "name": "Planner",
                "role": "planner",
                "model": "small",
                "enabled": true,
                "computer": "running",
                "color": "#3b6ea5"
            }],
            "messages": [{
                "from": "Planner",
                "to": "human",
                "created_at": 42,
                "body": "a secret that must not be drawn"
            }]
        });
        let bots = parse_bots(&value);
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].name, "Planner");
        let messages = parse_messages(&value);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].created_at, 42);
        assert_eq!(messages[0].from, "Planner");
        assert_eq!(messages[0].to, "human");
        // The body is not part of the scene type, so it cannot be drawn or logged by the renderer.
    }
}
