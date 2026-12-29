//! corti-engine: the playback sidecar for Corti.
//!
//! A small daemon that owns Corti's playback by running Spotify's official headless player,
//! [Soloist](https://github.com/spotify/soloist), as a child process and driving it over its
//! local WebSocket JSON API. Soloist streams audio itself (CoreAudio on macOS) through the same
//! engine as the Spotify apps, so accounts created after Spotify retired the legacy eSDK v1
//! audio-key path can play; an unofficial librespot session cannot. The engine exposes a tiny
//! HTTP/1.1 JSON API on 127.0.0.1 so the Blood app can drive it. It binds an ephemeral port and
//! writes `127.0.0.1:<port>` to the file given by `--port-file`.
//!
//!   GET  /status           -> auth, playback state, current track
//!   POST /login            -> re-check the Soloist session (sign-in happens in the Spotify
//!                             app's device picker; Soloist stores the session in its data dir)
//!   POST /play             -> {"uris": ["spotify:track:..."], "start": 0}
//!   POST /pause|resume|toggle|next|previous|stop
//!   POST /shutdown         -> exit (stops playback and Soloist)
//!
//! Soloist itself is not bundled: install the build for this platform from
//! <https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates> and
//! either put `soloist` on PATH or pass `--soloist-path`. It needs a per-user API key from
//! <https://developer.spotify.com/dashboard/soloist>: pass `--soloist-api-key` (or set
//! `SOLOIST_API_KEY`) and the engine saves it with `soloist setup-api-key` before starting the
//! daemon, so the key never appears in Soloist's own command line. Builds expire 90 days after
//! release; replace the binary with a newer build and restart Corti when Soloist says so.

use std::{
    collections::VecDeque,
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::Command,
    sync::mpsc,
};
use tokio_tungstenite::{connect_async, tungstenite::Message};

/// Exit when nothing has talked to us for this long (the app polls every second while open).
const IDLE_EXIT: Duration = Duration::from_secs(15 * 60);
/// How long to wait for Soloist to open its WebSocket API after spawning it.
const SOLOIST_START_TIMEOUT: Duration = Duration::from_secs(10);
/// Where the user downloads Soloist builds (also named in error messages).
const SOLOIST_DOWNLOAD_URL: &str =
    "https://developer.spotify.com/documentation/soloist/reference/downloads-and-updates";
const SOLOIST_KEY_URL: &str = "https://developer.spotify.com/dashboard/soloist";

// ---------------------------------------------------------------------------------------------
// Arguments and logging
// ---------------------------------------------------------------------------------------------

struct Args {
    port_file: PathBuf,
    cache_dir: PathBuf,
    log_file: Option<PathBuf>,
    soloist_path: String,
    soloist_api_key: String,
    soloist_device_name: String,
}

impl Args {
    fn parse() -> Result<Args, String> {
        let mut port_file: Option<PathBuf> = None;
        let mut cache_dir: Option<PathBuf> = None;
        let mut log_file: Option<PathBuf> = None;
        let mut soloist_path = String::new();
        let mut soloist_api_key = String::new();
        let mut soloist_device_name = String::from("Corti");
        let mut it = std::env::args().skip(1);
        while let Some(arg) = it.next() {
            let mut value = |name: &str| {
                it.next()
                    .ok_or_else(|| format!("missing value for {name}"))
            };
            match arg.as_str() {
                "--port-file" => port_file = Some(PathBuf::from(value("--port-file")?)),
                "--cache-dir" => cache_dir = Some(PathBuf::from(value("--cache-dir")?)),
                "--log-file" => log_file = Some(PathBuf::from(value("--log-file")?)),
                "--soloist-path" => soloist_path = value("--soloist-path")?,
                "--soloist-api-key" => soloist_api_key = value("--soloist-api-key")?,
                "--soloist-device-name" => {
                    soloist_device_name = value("--soloist-device-name")?
                }
                other => return Err(format!("unknown argument {other}")),
            }
        }
        if soloist_path.is_empty() {
            soloist_path = std::env::var("CORTI_SOLOIST")
                .ok()
                .filter(|v| !v.is_empty())
                .unwrap_or_else(|| "soloist".to_string());
        }
        if soloist_api_key.is_empty() {
            soloist_api_key = std::env::var("SOLOIST_API_KEY").unwrap_or_default();
        }
        if soloist_device_name.trim().is_empty() {
            soloist_device_name = "Corti".to_string();
        }
        Ok(Args {
            port_file: port_file.ok_or("--port-file is required")?,
            cache_dir: cache_dir.ok_or("--cache-dir is required")?,
            log_file,
            soloist_path,
            soloist_api_key,
            soloist_device_name,
        })
    }
}

#[derive(Clone)]
struct Logger {
    path: Option<PathBuf>,
}

impl Logger {
    fn new(path: Option<PathBuf>) -> Logger {
        Logger { path }
    }

    fn log(&self, msg: &str) {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let line = format!("[{secs}] {msg}");
        eprintln!("corti-engine: {msg}");
        if let Some(path) = &self.path {
            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path)
            {
                let _ = writeln!(file, "{line}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Auth {
    NeedsLogin,
    Connecting,
    Ready,
    Error,
}

impl Auth {
    fn as_str(self) -> &'static str {
        match self {
            Auth::NeedsLogin => "needs_login",
            Auth::Connecting => "connecting",
            Auth::Ready => "ready",
            Auth::Error => "error",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Playback {
    Stopped,
    Playing,
    Paused,
}

impl Playback {
    fn as_str(self) -> &'static str {
        match self {
            Playback::Stopped => "stopped",
            Playback::Playing => "playing",
            Playback::Paused => "paused",
        }
    }
}

#[derive(Clone, Default)]
struct TrackInfo {
    uri: String,
    name: String,
    artist: String,
    album: String,
    duration_ms: u32,
    /// Smallest cover-art URL from Soloist's playback events, "" when unknown.
    art_url: String,
}

struct Shared {
    auth: Auth,
    error: Option<String>,
    playback: Playback,
    track: Option<TrackInfo>,
    /// Position anchor from Soloist's last position report: `pos_anchor_ms` was the position
    /// at `pos_anchor_unix_ms`, advancing at `pos_speed` (0 when paused/idle).
    pos_anchor_ms: u32,
    pos_anchor_unix_ms: u64,
    pos_speed: f64,
    /// Soloist's current output volume (0-100), from playback_state/volume_changed.
    volume: u32,
    /// Last lines Soloist printed, newest last; used to explain an early exit.
    recent_log: VecDeque<String>,
    /// `soloist --version` output when the binary ran; empty until preflight passes.
    soloist_version: String,
    /// Days until the running Soloist build expires, from its "client expires in N days" line.
    soloist_expiry_days: u32,
    /// True once a Soloist API key is saved in its data dir (setup just ran, or the daemon
    /// started, which it only does with a saved key).
    soloist_key_saved: bool,
}

impl Shared {
    fn position_now(&self) -> u32 {
        if self.pos_speed <= 0.0 || self.pos_anchor_unix_ms == 0 {
            return self.pos_anchor_ms;
        }
        let now_ms = unix_ms();
        let elapsed = now_ms.saturating_sub(self.pos_anchor_unix_ms) as f64;
        let pos = self.pos_anchor_ms as f64 + elapsed * self.pos_speed;
        pos.clamp(0.0, f64::from(u32::MAX)) as u32
    }

    fn set_position(&mut self, position_ms: u32, timestamp_ms: u64, speed: f64) {
        self.pos_anchor_ms = position_ms;
        self.pos_anchor_unix_ms = if timestamp_ms > 0 {
            timestamp_ms
        } else {
            unix_ms()
        };
        self.pos_speed = speed;
    }

    fn push_log(&mut self, line: &str) {
        let line = line.trim_end().to_string();
        if line.is_empty() {
            return;
        }
        self.recent_log.push_back(line);
        while self.recent_log.len() > 8 {
            self.recent_log.pop_front();
        }
    }

    fn last_log_line(&self) -> String {
        self.recent_log.back().cloned().unwrap_or_default()
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

struct Ctx {
    cache_dir: PathBuf,
    soloist_path: String,
    soloist_api_key: String,
    soloist_device_name: String,
    log: Logger,
    state: Mutex<Shared>,
    last_seen: Mutex<Instant>,
    /// Sends JSON text frames to Soloist; set once its WebSocket API is connected.
    ws_tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    soloist_pid: Mutex<Option<u32>>,
    /// OAuth PKCE callback capture: armed listener state, captured code/error.
    oauth: Mutex<OAuthState>,
}

#[derive(Default)]
struct OAuthState {
    armed: bool,
    /// Port the redirect listener is bound to (0 = none).
    port: u16,
    code: String,
    error: String,
}

type SharedCtx = Arc<Ctx>;

fn new_shared() -> Shared {
    Shared {
        auth: Auth::Connecting,
        error: None,
        playback: Playback::Stopped,
        track: None,
        pos_anchor_ms: 0,
        pos_anchor_unix_ms: 0,
        pos_speed: 0.0,
        volume: 40,
        recent_log: VecDeque::new(),
        soloist_version: String::new(),
        soloist_expiry_days: 0,
        soloist_key_saved: false,
    }
}

fn set_fatal(ctx: &Ctx, msg: String) {
    ctx.log.log(&msg);
    let mut st = ctx.state.lock().unwrap();
    st.auth = Auth::Error;
    st.error = Some(msg);
}

// ---------------------------------------------------------------------------------------------
// JSON shapes (the HTTP API the Blood app speaks; unchanged by the Soloist swap)
// ---------------------------------------------------------------------------------------------

#[derive(Serialize)]
struct StatusJson {
    auth: &'static str,
    error: String,
    playback: &'static str,
    uri: String,
    name: String,
    artist: String,
    album: String,
    duration_ms: u32,
    position_ms: u32,
    volume: u32,
    art_url: String,
    /// Onboarding diagnostics: what Soloist is installed and whether its key is saved.
    soloist_version: String,
    soloist_expiry_days: u32,
    soloist_key_saved: bool,
}

#[derive(Serialize)]
struct CommandJson {
    ok: bool,
    error: String,
}

#[derive(Deserialize)]
struct PlayRequest {
    uris: Vec<String>,
    #[serde(default)]
    start: usize,
}

#[derive(Deserialize)]
struct ArmRequest {
    port: u16,
}

#[derive(Deserialize)]
struct SeekRequest {
    position_ms: u64,
}

#[derive(Deserialize)]
struct VolumeRequest {
    volume: u64,
}

fn seek(ctx: &SharedCtx, position_ms: u64) -> Result<(), String> {
    let ready = ctx.state.lock().unwrap().auth == Auth::Ready;
    if !ready {
        return Err("Soloist is not ready.".to_string());
    }
    send_command(
        ctx,
        serde_json::json!({ "type": "command", "command": "seek", "position_ms": position_ms }),
    )?;
    let mut st = ctx.state.lock().unwrap();
    let speed = if st.playback == Playback::Playing { 1.0 } else { 0.0 };
    st.set_position(position_ms.min(u32::MAX as u64) as u32, unix_ms(), speed);
    Ok(())
}

fn set_volume(ctx: &SharedCtx, volume: u64) -> Result<(), String> {
    let ready = ctx.state.lock().unwrap().auth == Auth::Ready;
    if !ready {
        return Err("Soloist is not ready.".to_string());
    }
    let clamped = volume.min(100);
    send_command(
        ctx,
        serde_json::json!({ "type": "command", "command": "set_volume", "volume": clamped }),
    )?;
    ctx.state.lock().unwrap().volume = clamped as u32;
    Ok(())
}

#[derive(Serialize)]
struct OAuthResultJson {
    armed: bool,
    code: String,
    error: String,
}

fn oauth_result_json(ctx: &Ctx) -> String {
    let st = ctx.oauth.lock().unwrap();
    serde_json::to_string(&OAuthResultJson {
        armed: st.armed,
        code: st.code.clone(),
        error: st.error.clone(),
    })
    .unwrap_or_else(|_| "{\"armed\":false,\"code\":\"\",\"error\":\"\"}".to_string())
}

/// Decodes a URL query component (`%XX` and `+`).
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

/// Handles one request on the OAuth redirect listener. Returns the HTML to show.
fn oauth_callback_response(ctx: &Ctx, path: &str) -> String {
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut code = String::new();
    let mut error = String::new();
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "code" => code = percent_decode(v),
                "error" => error = percent_decode(v),
                _ => {}
            }
        }
    }
    let mut st = ctx.oauth.lock().unwrap();
    if !code.is_empty() {
        ctx.log.log("OAuth callback received a code");
        st.code = code;
        st.error.clear();
        return "<!doctype html><html><body style=\"font-family:-apple-system,sans-serif;background:#121212;color:#eee;text-align:center;padding-top:80px\"><h2>Spotify connected</h2><p>You can close this tab and return to Corti.</p></body></html>".to_string();
    }
    if !error.is_empty() {
        ctx.log.log(&format!("OAuth callback error: {error}"));
        st.error = error;
        st.code.clear();
        return "<!doctype html><html><body style=\"font-family:-apple-system,sans-serif;background:#121212;color:#eee;text-align:center;padding-top:80px\"><h2>Spotify connection failed</h2><p>You can close this tab and try again from Corti.</p></body></html>".to_string();
    }
    st.armed = true;
    "<!doctype html><html><body style=\"font-family:-apple-system,sans-serif;background:#121212;color:#eee;text-align:center;padding-top:80px\"><h2>Waiting for Spotify…</h2><p>Finish approving access in your Spotify tab.</p></body></html>".to_string()
}

async fn oauth_accept_loop(ctx: SharedCtx, listener: TcpListener) {
    loop {
        match listener.accept().await {
            Ok((mut stream, _)) => {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = match tokio::time::timeout(
                        Duration::from_secs(3),
                        stream.read(&mut buf),
                    )
                    .await
                    {
                        Ok(Ok(n)) => n,
                        _ => 0,
                    };
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let path = req
                        .lines()
                        .next()
                        .unwrap_or("")
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_string();
                    let body = oauth_callback_response(&ctx, &path);
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

/// Arms the OAuth redirect capture: binds 127.0.0.1:`port` once and waits for the browser
/// redirect. A second call just clears any previous code/error.
fn oauth_arm(ctx: &SharedCtx, port: u16) -> Result<(), String> {
    let mut st = ctx.oauth.lock().unwrap();
    st.code.clear();
    st.error.clear();
    if st.armed && st.port == port {
        return Ok(());
    }
    let std_listener = std::net::TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| format!("Could not listen on 127.0.0.1:{port} for the OAuth redirect: {e}"))?;
    std_listener
        .set_nonblocking(true)
        .map_err(|e| format!("Could not prepare the OAuth listener: {e}"))?;
    let listener = TcpListener::from_std(std_listener)
        .map_err(|e| format!("Could not start the OAuth listener: {e}"))?;
    st.armed = true;
    st.port = port;
    drop(st);
    ctx.log.log(&format!("OAuth redirect listener armed on 127.0.0.1:{port}"));
    let ctx2 = ctx.clone();
    tokio::spawn(async move { oauth_accept_loop(ctx2, listener).await });
    Ok(())
}

fn status_json(ctx: &Ctx) -> StatusJson {
    let st = ctx.state.lock().unwrap();
    let track = st.track.clone().unwrap_or_default();
    StatusJson {
        auth: st.auth.as_str(),
        error: st.error.clone().unwrap_or_default(),
        playback: st.playback.as_str(),
        uri: track.uri,
        name: track.name,
        artist: track.artist,
        album: track.album,
        duration_ms: track.duration_ms,
        position_ms: st.position_now(),
        volume: st.volume,
        art_url: track.art_url,
        soloist_version: st.soloist_version.clone(),
        soloist_expiry_days: st.soloist_expiry_days,
        soloist_key_saved: st.soloist_key_saved,
    }
}

fn command_json(result: Result<(), String>) -> String {
    let (ok, error) = match result {
        Ok(()) => (true, String::new()),
        Err(e) => (false, e),
    };
    serde_json::to_string(&CommandJson { ok, error })
        .unwrap_or_else(|_| "{\"ok\":false,\"error\":\"serialize failed\"}".to_string())
}

// ---------------------------------------------------------------------------------------------
// Soloist child process and its WebSocket API
// ---------------------------------------------------------------------------------------------

fn soloist_missing_msg(bin: &str, detail: &str) -> String {
    format!(
        "Soloist was not found at `{bin}` ({detail}). Download the Apple Silicon Mac build from \
         {SOLOIST_DOWNLOAD_URL} and either put `soloist` on your PATH or set soloist_path in \
         ~/.config/corti/config."
    )
}

fn soloist_key_hint(msg: &str) -> String {
    if msg.contains("API key") {
        format!(
            "{msg} Generate a key at {SOLOIST_KEY_URL} and add soloist_api_key=<key> to \
             ~/.config/corti/config (or export SOLOIST_API_KEY), then restart Corti."
        )
    } else {
        msg.to_string()
    }
}

/// Saves `key` into Soloist's data dir with `soloist setup-api-key` (key on stdin, never in
/// Soloist's command line). No-op success when there is no key: a key saved by an earlier run
/// (or by hand) then applies.
async fn save_soloist_key(ctx: &SharedCtx, data_dir: &std::path::Path) -> Result<(), String> {
    if ctx.soloist_api_key.trim().is_empty() {
        return Ok(());
    }
    let mut child = Command::new(&ctx.soloist_path)
        .arg("setup-api-key")
        .arg("--data-dir")
        .arg(data_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| soloist_missing_msg(&ctx.soloist_path, &e.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(ctx.soloist_api_key.trim().as_bytes()).await;
        let _ = stdin.write_all(b"\n").await;
    }
    let out = child
        .wait_with_output()
        .await
        .map_err(|e| format!("Could not save the Soloist API key: {e}"))?;
    if out.status.success() {
        ctx.log.log("saved Soloist API key");
        ctx.state.lock().unwrap().soloist_key_saved = true;
        Ok(())
    } else {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(format!(
            "Could not save the Soloist API key: {}",
            if detail.is_empty() { out.status.to_string() } else { detail }
        ))
    }
}

/// Forwards one piped Soloist stream into the engine log and the recent-lines ring.
async fn drain_soloist_output(
    ctx: SharedCtx,
    stream: impl tokio::io::AsyncRead + Unpin,
    tag: &str,
) {
    let mut lines = BufReader::new(stream).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        ctx.log.log(&format!("soloist[{tag}]: {line}"));
        let expiry = parse_expiry_days(&line);
        let mut st = ctx.state.lock().unwrap();
        st.push_log(&line);
        if let Some(days) = expiry {
            st.soloist_expiry_days = days;
        }
    }
}

/// Extracts N from Soloist's "client expires in N days" startup line.
fn parse_expiry_days(line: &str) -> Option<u32> {
    let rest = line.split("client expires in ").nth(1)?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

fn number_field(v: &serde_json::Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

/// `decorations.identity.name` of an entity envelope (track, album, artist, ...).
fn entity_name(entity: &serde_json::Value) -> String {
    entity
        .get("decorations")
        .and_then(|d| d.get("identity"))
        .and_then(|i| i.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or_default()
        .to_string()
}

/// The smallest cover image URL in `visual_identity.cover[]` (entries carry a `size`
/// of small/default/large/xlarge), preferring the `small` entry; "" when there is none.
fn cover_art_url(decorations: &serde_json::Value) -> String {
    let Some(cover) = decorations
        .get("visual_identity")
        .and_then(|v| v.get("cover"))
        .and_then(|c| c.as_array())
    else {
        return String::new();
    };
    let url_of = |entry: &serde_json::Value| -> String {
        entry.get("url").and_then(|u| u.as_str()).unwrap_or_default().to_string()
    };
    for entry in cover {
        if entry.get("size").and_then(|s| s.as_str()) == Some("small") {
            let url = url_of(entry);
            if !url.is_empty() {
                return url;
            }
        }
    }
    cover.first().map(url_of).unwrap_or_default()
}

/// Reads a Soloist entity (see its WebSocket API docs) into a TrackInfo.
fn track_from_entity(item: &serde_json::Value) -> TrackInfo {
    let decorations = item.get("decorations").cloned().unwrap_or(serde_json::Value::Null);
    let artist = decorations
        .get("creators")
        .and_then(|c| c.as_array())
        .map(|creators| {
            creators
                .iter()
                .filter_map(|c| {
                    let name = entity_name(
                        c.get("entity").unwrap_or(&serde_json::Value::Null),
                    );
                    if name.is_empty() { None } else { Some(name) }
                })
                .collect::<Vec<String>>()
                .join(", ")
        })
        .unwrap_or_default();
    let album = decorations
        .get("parent")
        .and_then(|p| p.get("entity"))
        .map(entity_name)
        .unwrap_or_default();
    let duration_ms = decorations
        .get("playback")
        .and_then(|p| p.get("duration_ms"))
        .map(number_field)
        .unwrap_or(0.0);
    TrackInfo {
        uri: item.get("uri").and_then(|u| u.as_str()).unwrap_or_default().to_string(),
        name: entity_name(item),
        artist,
        album,
        duration_ms: duration_ms.clamp(0.0, f64::from(u32::MAX)) as u32,
        art_url: cover_art_url(&decorations),
    }
}

fn playback_of(status: &str) -> Playback {
    match status {
        "playing" | "buffering" => Playback::Playing,
        "paused" => Playback::Paused,
        _ => Playback::Stopped,
    }
}

/// Applies a `position` object ({position_ms, timestamp_ms, speed}) to the state.
fn apply_position(st: &mut Shared, position: &serde_json::Value) {
    let pos_ms = number_field(position.get("position_ms").unwrap_or(&serde_json::Value::Null));
    let ts_ms = number_field(position.get("timestamp_ms").unwrap_or(&serde_json::Value::Null));
    let speed = number_field(position.get("speed").unwrap_or(&serde_json::Value::Null));
    st.set_position(
        pos_ms.clamp(0.0, f64::from(u32::MAX)) as u32,
        ts_ms.clamp(0.0, f64::MAX) as u64,
        speed,
    );
}

/// Folds one Soloist WebSocket event into the shared state.
fn handle_soloist_event(ctx: &Ctx, text: &str) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return;
    };
    let kind = value.get("type").and_then(|t| t.as_str()).unwrap_or("");
    let mut st = ctx.state.lock().unwrap();
    match kind {
        "auth_state" | "device_changed" => {
            if let Some(logged_in) = value.get("logged_in").and_then(|v| v.as_bool()) {
                if logged_in {
                    st.auth = Auth::Ready;
                    st.error = None;
                } else if st.auth != Auth::Error {
                    st.auth = Auth::NeedsLogin;
                }
            }
        }
        "playback_state" => {
            let status = value.get("status").and_then(|s| s.as_str()).unwrap_or("");
            st.playback = playback_of(status);
            if let Some(item) = value.get("item") {
                let track = track_from_entity(item);
                if !track.uri.is_empty() {
                    // Fill only what Soloist knows; keep a fuller previous reading otherwise.
                    let stale = st.track.as_ref().map(|t| t.uri != track.uri).unwrap_or(true);
                    if stale || st.track.as_ref().map(|t| t.name.is_empty()).unwrap_or(true) {
                        st.track = Some(track);
                    }
                }
            }
            if let Some(position) = value.get("position") {
                apply_position(&mut st, position);
            }
            if let Some(vol) = value.get("volume").and_then(|v| v.as_u64()) {
                st.volume = vol.min(100) as u32;
            }
        }
        "volume_changed" => {
            if let Some(vol) = value.get("volume").and_then(|v| v.as_u64()) {
                st.volume = vol.min(100) as u32;
            }
        }
        "track_changed" => {
            if let Some(item) = value.get("item") {
                let track = track_from_entity(item);
                if !track.uri.is_empty() {
                    let changed = st.track.as_ref().map(|t| t.uri != track.uri).unwrap_or(true);
                    st.track = Some(track);
                    if changed {
                        // New track: its position anchor arrives separately; until then
                        // report 0 rather than the previous track's elapsed position
                        // (which otherwise flashes a full progress bar on every switch).
                        st.set_position(0, unix_ms(), 0.0);
                    }
                }
            }
            st.error = None;
        }
        "playback_changed" => {
            let status = value.get("status").and_then(|s| s.as_str()).unwrap_or("");
            st.playback = playback_of(status);
            if st.playback == Playback::Playing {
                st.error = None;
            } else if st.playback == Playback::Paused {
                // Freeze at the interpolated position instead of rewinding to the last
                // sync anchor when the next snapshot's position lands.
                let pos = st.position_now();
                st.set_position(pos, unix_ms(), 0.0);
            }
        }
        "position_sync" => {
            if let Some(position) = value.get("position") {
                apply_position(&mut st, position);
            }
        }
        "error" => {
            let message = value.get("message").and_then(|m| m.as_str()).unwrap_or("");
            if !message.is_empty() {
                st.error = Some(format!("Soloist: {message}"));
            }
        }
        _ => {}
    }
}

/// Queues one command frame for Soloist's WebSocket writer.
fn send_command(ctx: &Ctx, value: serde_json::Value) -> Result<(), String> {
    let tx = ctx
        .ws_tx
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "Soloist is not connected.".to_string())?;
    tx.send(value.to_string())
        .map_err(|_| "Soloist is not connected.".to_string())
}

fn soloist_command(name: &str) -> serde_json::Value {
    serde_json::json!({ "type": "command", "command": name })
}

/// Pins Soloist shuffle/repeat off so next/previous walk Corti's queue in order.
fn send_deterministic(ctx: &Ctx) {
    let _ = send_command(
        ctx,
        serde_json::json!({ "type": "command", "command": "set_shuffle", "enabled": false }),
    );
    let _ = send_command(
        ctx,
        serde_json::json!({ "type": "command", "command": "set_repeat_track", "enabled": false }),
    );
    let _ = send_command(
        ctx,
        serde_json::json!({ "type": "command", "command": "set_repeat_context", "enabled": false }),
    );
}

/// Sends `kill <pid>` to Soloist (SIGTERM; Soloist shuts down cleanly on it).
async fn kill_soloist(ctx: &Ctx) {
    let pid = ctx.soloist_pid.lock().unwrap().take();
    if let Some(pid) = pid {
        let _ = Command::new("/bin/kill")
            .arg(pid.to_string())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await;
    }
}

/// Runs Soloist for the lifetime of the engine: preflight, daemon spawn, WebSocket
/// connect, then reader/writer pumps until Soloist goes away. Fatal setup problems
/// (missing binary, unsaved API key, expired build) land in `/status` as `auth: "error"`
/// with a message the app can show verbatim.
async fn run_soloist(ctx: SharedCtx) {
    // Preflight: fail fast with setup instructions when the binary is missing.
    match Command::new(&ctx.soloist_path)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .await
    {
        Ok(out) if out.status.success() => {
            let version = String::from_utf8_lossy(&out.stdout).trim().to_string();
            ctx.log.log(&format!("soloist: {version}"));
            ctx.state.lock().unwrap().soloist_version = version;
        }
        Ok(out) => {
            set_fatal(
                &ctx,
                format!(
                    "Soloist at `{}` did not run ({})). Download a current build from \
                     {SOLOIST_DOWNLOAD_URL}.",
                    ctx.soloist_path, out.status
                ),
            );
            return;
        }
        Err(e) => {
            set_fatal(&ctx, soloist_missing_msg(&ctx.soloist_path, &e.to_string()));
            return;
        }
    }

    let data_dir = ctx.cache_dir.join("soloist");
    let soloist_cache = ctx.cache_dir.join("soloist-cache");
    for dir in [&data_dir, &soloist_cache] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            set_fatal(&ctx, format!("Could not create {}: {e}", dir.display()));
            return;
        }
    }
    if let Err(e) = save_soloist_key(&ctx, &data_dir).await {
        set_fatal(&ctx, e);
        return;
    }

    let mut child = match Command::new(&ctx.soloist_path)
        .arg("--device-name")
        .arg(&ctx.soloist_device_name)
        .arg("--integrator-name")
        .arg("corti")
        .arg("--data-dir")
        .arg(&data_dir)
        .arg("--cache-dir")
        .arg(&soloist_cache)
        .arg("--cache-size")
        .arg("2048")
        .arg("--ws")
        .arg("127.0.0.1:0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            set_fatal(&ctx, soloist_missing_msg(&ctx.soloist_path, &e.to_string()));
            return;
        }
    };
    if let Some(pid) = child.id() {
        *ctx.soloist_pid.lock().unwrap() = Some(pid);
    }
    if let Some(stdout) = child.stdout.take() {
        let c = ctx.clone();
        tokio::spawn(async move { drain_soloist_output(c, stdout, "out").await });
    }
    if let Some(stderr) = child.stderr.take() {
        let c = ctx.clone();
        tokio::spawn(async move { drain_soloist_output(c, stderr, "err").await });
    }

    // Soloist writes ws.addr/ws.port into its data dir once the WebSocket API listens.
    let ws_addr_file = data_dir.join("ws.addr");
    let ws_port_file = data_dir.join("ws.port");
    let deadline = Instant::now() + SOLOIST_START_TIMEOUT;
    let mut ws_url: Option<String> = None;
    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            let last = ctx.state.lock().unwrap().last_log_line();
            let msg = if last.is_empty() {
                format!("Soloist exited ({status}) before opening its WebSocket API.")
            } else {
                format!("Soloist exited ({status}): {last}")
            };
            set_fatal(&ctx, soloist_key_hint(&msg));
            return;
        }
        let addr = std::fs::read_to_string(&ws_addr_file)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let port = std::fs::read_to_string(&ws_port_file)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if !addr.is_empty() && !port.is_empty() {
            ws_url = Some(format!("ws://{addr}:{port}"));
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let Some(ws_url) = ws_url else {
        let last = ctx.state.lock().unwrap().last_log_line();
        let _ = child.kill().await;
        set_fatal(
            &ctx,
            soloist_key_hint(&format!(
                "Soloist did not open its local WebSocket API within {}s. {last}",
                SOLOIST_START_TIMEOUT.as_secs()
            )),
        );
        return;
    };

    // Connect, retrying briefly in case the port files raced the listener.
    let mut connected = None;
    for _ in 0..30 {
        match connect_async(&ws_url).await {
            Ok(pair) => {
                connected = Some(pair);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let Some((socket, _response)) = connected else {
        let _ = child.kill().await;
        set_fatal(&ctx, format!("Could not connect to Soloist's WebSocket API at {ws_url}."));
        return;
    };
    ctx.log.log(&format!("connected to Soloist at {ws_url}"));
    // The daemon only starts with a saved API key, so a live connection implies one exists.
    ctx.state.lock().unwrap().soloist_key_saved = true;
    let (mut sink, mut stream) = socket.split();

    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        while let Some(text) = rx.recv().await {
            if sink.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });
    *ctx.ws_tx.lock().unwrap() = Some(tx);
    let _ = send_command(&ctx, soloist_command("get_auth_state"));
    // Deterministic queue behavior: with shuffle/repeat left at whatever the Soloist
    // session defaults to, skip_next can jump to an unrelated track and autoplay can
    // fire at queue end. Corti owns its queue, so pin both off right after connecting
    // (and again on every play, in case the session state drifted via another client).
    send_deterministic(&ctx);

    while let Some(next) = stream.next().await {
        match next {
            Ok(Message::Text(text)) => handle_soloist_event(&ctx, &text.to_string()),
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(e) => {
                ctx.log.log(&format!("Soloist WebSocket error: {e}"));
                break;
            }
        }
    }

    *ctx.ws_tx.lock().unwrap() = None;
    let _ = child.kill().await;
    *ctx.soloist_pid.lock().unwrap() = None;
    let (auth, last) = {
        let st = ctx.state.lock().unwrap();
        (st.auth, st.last_log_line())
    };
    if auth != Auth::Error {
        let msg = soloist_key_hint(&format!(
            "Soloist disconnected unexpectedly. {last} Restart Corti to reconnect."
        ));
        set_fatal(&ctx, msg);
    }
}

// ---------------------------------------------------------------------------------------------
// Playback commands (called from the HTTP routes)
// ---------------------------------------------------------------------------------------------

fn require_ready(ctx: &Ctx) -> Result<(), String> {
    let st = ctx.state.lock().unwrap();
    match st.auth {
        Auth::Ready => Ok(()),
        Auth::Connecting => Err("Soloist is starting…".to_string()),
        Auth::NeedsLogin => Err(format!(
            "Soloist is not signed in yet. Open Spotify on your phone or computer, tap \
             Devices, and pick \"{}\" to connect Corti.",
            ctx.soloist_device_name
        )),
        Auth::Error => Err(st
            .error
            .clone()
            .unwrap_or_else(|| "The player engine failed to start.".to_string())),
    }
}

fn start_play(ctx: &SharedCtx, uris: Vec<String>, start: usize) -> Result<(), String> {
    require_ready(ctx)?;
    if uris.is_empty() {
        return Err("No tracks to play.".to_string());
    }
    let start = start.min(uris.len() - 1);
    let uri = uris[start].clone();
    if !uri.starts_with("spotify:") {
        return Err(format!("Invalid Spotify URI {uri}"));
    }
    // Soloist owns the queue from here: play the chosen track, then enqueue the rest of the
    // list in order so next/skip walks the results like the old engine-side queue did.
    send_deterministic(ctx);
    send_command(ctx, soloist_command("activate"))?;
    send_command(
        ctx,
        serde_json::json!({ "type": "command", "command": "play", "uri": uri }),
    )?;
    for next in &uris[start + 1..] {
        send_command(
            ctx,
            serde_json::json!({ "type": "command", "command": "add_to_queue", "uri": next }),
        )?;
    }
    let mut st = ctx.state.lock().unwrap();
    st.error = None;
    st.track =
        Some(TrackInfo { uri, ..Default::default() });
    st.playback = Playback::Playing;
    st.set_position(0, unix_ms(), 0.0);
    Ok(())
}

fn pause(ctx: &Ctx) -> Result<(), String> {
    require_ready(ctx)?;
    send_command(ctx, soloist_command("pause"))?;
    ctx.state.lock().unwrap().playback = Playback::Paused;
    Ok(())
}

fn resume(ctx: &Ctx) -> Result<(), String> {
    require_ready(ctx)?;
    send_command(ctx, soloist_command("activate"))?;
    send_command(ctx, soloist_command("play"))?;
    let mut st = ctx.state.lock().unwrap();
    if st.track.is_some() {
        st.playback = Playback::Playing;
    }
    Ok(())
}

fn toggle(ctx: &Ctx) -> Result<(), String> {
    let playing = ctx.state.lock().unwrap().playback == Playback::Playing;
    if playing {
        pause(ctx)
    } else {
        resume(ctx)
    }
}

fn stop(ctx: &Ctx) -> Result<(), String> {
    // Soloist has no stop command; pause + seek to 0 is the closest equivalent.
    let ready = ctx.state.lock().unwrap().auth == Auth::Ready;
    if ready {
        let _ = send_command(ctx, soloist_command("pause"));
        let _ = send_command(
            ctx,
            serde_json::json!({ "type": "command", "command": "seek", "position_ms": 0 }),
        );
    }
    let mut st = ctx.state.lock().unwrap();
    st.playback = Playback::Stopped;
    st.set_position(0, 0, 0.0);
    Ok(())
}

fn next_track(ctx: &Ctx) -> Result<(), String> {
    require_ready(ctx)?;
    if ctx.state.lock().unwrap().track.is_none() {
        return Ok(());
    }
    send_command(ctx, soloist_command("skip_next"))
}

fn previous_track(ctx: &Ctx) -> Result<(), String> {
    require_ready(ctx)?;
    if ctx.state.lock().unwrap().track.is_none() {
        return Ok(());
    }
    send_command(ctx, soloist_command("skip_prev"))
}

/// Sign-in with Soloist is the Spotify-app device picker: Soloist advertises the device from
/// the moment it starts and stores the Connect session itself. `/login` therefore only
/// re-asks Soloist for its auth state (the app also polls `/status` every second).
fn login(ctx: &Ctx) -> Result<(), String> {
    // Read both fields under one lock: re-locking while the match scrutinee's guard is
    // still alive would deadlock.
    let (auth, error) = {
        let st = ctx.state.lock().unwrap();
        (st.auth, st.error.clone())
    };
    match auth {
        Auth::Error => Err(error.unwrap_or_else(|| "Soloist failed to start.".to_string())),
        _ => {
            let _ = send_command(ctx, soloist_command("get_auth_state"));
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------------------------
// HTTP server
// ---------------------------------------------------------------------------------------------

async fn accept_loop(listener: TcpListener, ctx: SharedCtx) {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let ctx = ctx.clone();
                tokio::spawn(async move {
                    handle_conn(ctx, stream).await;
                });
            }
            Err(e) => {
                ctx.log.log(&format!("accept failed: {e}"));
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

async fn handle_conn(ctx: SharedCtx, mut stream: TcpStream) {
    *ctx.last_seen.lock().unwrap() = Instant::now();
    let _ = tokio::time::timeout(Duration::from_secs(5), read_and_respond(&ctx, &mut stream)).await;
}

async fn read_and_respond(ctx: &SharedCtx, stream: &mut TcpStream) {
    let mut buf: Vec<u8> = Vec::with_capacity(2048);
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        match stream.read(&mut tmp).await {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
        if buf.len() > 64 * 1024 {
            return;
        }
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_string();
    let mut content_length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            }
        }
    }
    let content_length = content_length.min(64 * 1024);
    while buf.len() < header_end + content_length {
        match stream.read(&mut tmp).await {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
        }
    }
    let body_end = buf.len().min(header_end + content_length);
    let body = &buf[header_end..body_end];

    let status = route(ctx, &method, &path, body);
    let reason = match status.0 {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        _ => "Error",
    };
    let payload = status.1;
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status.0,
        reason,
        payload.len(),
        payload
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn route(ctx: &SharedCtx, method: &str, path: &str, body: &[u8]) -> (u16, String) {
    match (method, path) {
        ("GET", "/status") => {
            (200, serde_json::to_string(&status_json(ctx)).unwrap_or_default())
        }
        ("POST", "/login") => (200, command_json(login(ctx))),
        ("POST", "/oauth/arm") => match serde_json::from_slice::<ArmRequest>(body) {
            Ok(req) => (200, command_json(oauth_arm(ctx, req.port))),
            Err(e) => (400, command_json(Err(format!("Bad request: {e}")))),
        },
        ("GET", "/oauth/result") => (200, oauth_result_json(ctx)),
        ("POST", "/oauth/clear") => {
            let mut st = ctx.oauth.lock().unwrap();
            st.code.clear();
            st.error.clear();
            (200, command_json(Ok(())))
        }
        ("POST", "/play") => match serde_json::from_slice::<PlayRequest>(body) {
            Ok(req) => (200, command_json(start_play(ctx, req.uris, req.start))),
            Err(e) => (400, command_json(Err(format!("Bad request: {e}")))),
        },
        ("POST", "/seek") => match serde_json::from_slice::<SeekRequest>(body) {
            Ok(req) => (200, command_json(seek(ctx, req.position_ms))),
            Err(e) => (400, command_json(Err(format!("Bad request: {e}")))),
        },
        ("POST", "/volume") => match serde_json::from_slice::<VolumeRequest>(body) {
            Ok(req) => (200, command_json(set_volume(ctx, req.volume))),
            Err(e) => (400, command_json(Err(format!("Bad request: {e}")))),
        },
        ("POST", "/pause") => (200, command_json(pause(ctx))),
        ("POST", "/resume") => (200, command_json(resume(ctx))),
        ("POST", "/toggle") => (200, command_json(toggle(ctx))),
        ("POST", "/next") => (200, command_json(next_track(ctx))),
        ("POST", "/previous") => (200, command_json(previous_track(ctx))),
        ("POST", "/stop") => (200, command_json(stop(ctx))),
        ("POST", "/shutdown") => {
            ctx.log.log("shutdown requested");
            let ctx = ctx.clone();
            tokio::spawn(async move {
                let _ = send_command(&ctx, soloist_command("deactivate"));
                kill_soloist(&ctx).await;
                tokio::time::sleep(Duration::from_millis(80)).await;
                std::process::exit(0);
            });
            (200, command_json(Ok(())))
        }
        _ => (404, command_json(Err(format!("no route for {method} {path}")))),
    }
}

// ---------------------------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------------------------

#[tokio::main]
async fn main() {
    let args = match Args::parse() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("corti-engine: {e}");
            eprintln!(
                "usage: corti-engine --port-file PATH --cache-dir DIR [--log-file PATH] \
                 [--soloist-path BIN] [--soloist-api-key KEY] [--soloist-device-name NAME]"
            );
            std::process::exit(2);
        }
    };
    let _ = std::fs::create_dir_all(&args.cache_dir);
    let log = Logger::new(args.log_file.clone());
    log.log(&format!(
        "starting (cache {}, soloist {}, device {})",
        args.cache_dir.display(),
        args.soloist_path,
        args.soloist_device_name
    ));

    let ctx: SharedCtx = Arc::new(Ctx {
        cache_dir: args.cache_dir.clone(),
        soloist_path: args.soloist_path.clone(),
        soloist_api_key: args.soloist_api_key.clone(),
        soloist_device_name: args.soloist_device_name.clone(),
        log,
        state: Mutex::new(new_shared()),
        last_seen: Mutex::new(Instant::now()),
        ws_tx: Mutex::new(None),
        soloist_pid: Mutex::new(None),
        oauth: Mutex::new(OAuthState::default()),
    });

    let listener = match TcpListener::bind(("127.0.0.1", 0)).await {
        Ok(listener) => listener,
        Err(e) => {
            ctx.log.log(&format!("bind failed: {e}"));
            std::process::exit(1);
        }
    };
    let addr = match listener.local_addr() {
        Ok(addr) => addr,
        Err(e) => {
            ctx.log.log(&format!("could not get local addr: {e}"));
            std::process::exit(1);
        }
    };
    if let Err(e) = std::fs::write(&args.port_file, format!("{}:{}", addr.ip(), addr.port())) {
        ctx.log.log(&format!("could not write port file: {e}"));
        std::process::exit(1);
    }
    ctx.log.log(&format!("listening on {addr}"));

    tokio::spawn(accept_loop(listener, ctx.clone()));
    tokio::spawn(run_soloist(ctx.clone()));

    // Idle watchdog so an orphaned engine (and its Soloist) does not linger forever.
    let idle_ctx = ctx.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let idle = idle_ctx.last_seen.lock().unwrap().elapsed();
            if idle > IDLE_EXIT {
                idle_ctx.log.log("idle timeout; exiting");
                kill_soloist(&idle_ctx).await;
                std::process::exit(0);
            }
        }
    });

    // SIGTERM/SIGINT: take Soloist down with us instead of orphaning it.
    let signal_ctx = ctx.clone();
    tokio::spawn(async move {
        let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = terminate.recv() => {}
        }
        signal_ctx.log.log("signal received; exiting");
        kill_soloist(&signal_ctx).await;
        std::process::exit(0);
    });

    std::future::pending::<()>().await;
}
