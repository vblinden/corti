#![forbid(unsafe_code)]
//! Corti — native Spotify client, Rust + Rune (port of the Blood UI).
//!
//! The Rust `corti-engine` sidecar still owns Soloist playback; this app talks to it over its
//! localhost HTTP API, and does Spotify Web API search / playlists / OAuth on background
//! `Latest` workers. Layout, colors and tabs follow OpenCode Desktop's titlebar + shell look.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rune::tok::{TextStyle, type_};
use rune::{
    App, AppSpec, Color, Cx, El, Image, ImageCache, Key, KeyEvent, Latest, LineCap, ScrollSpec,
    Shape, TextEdit, Tx, Waker, canvas, col, el, row, text, text_input,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

// ---------------------------------------------------------------------------------------------
// Config / persistence
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Config {
    client_id: String,
    client_secret: String,
    soloist_api_key: String,
    soloist_path: String,
    soloist_device: String,
    redirect_uri: String,
}

impl Config {
    fn complete(&self) -> bool { !self.client_id.is_empty() && !self.client_secret.is_empty() }
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn config_path() -> PathBuf { home_dir().join(".config/corti/config") }
fn cache_dir() -> PathBuf { home_dir().join(".cache/corti") }

fn load_config() -> Config {
    let mut cfg = Config { redirect_uri: "http://127.0.0.1:8898/login".into(), soloist_device: "Corti".into(), ..Config::default() };
    if let Ok(text) = std::fs::read_to_string(config_path()) {
        apply_config_text(&mut cfg, &text);
    }
    if let Ok(v) = std::env::var("SPOTIFY_CLIENT_ID") { if !v.is_empty() { cfg.client_id = v; } }
    if let Ok(v) = std::env::var("SPOTIFY_CLIENT_SECRET") { if !v.is_empty() { cfg.client_secret = v; } }
    if let Ok(v) = std::env::var("SOLOIST_API_KEY") { if !v.is_empty() { cfg.soloist_api_key = v; } }
    cfg
}

fn apply_config_text(cfg: &mut Config, text: &str) {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') { continue; }
        let Some((k, v)) = line.split_once('=') else { continue; };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "client_id" | "SPOTIFY_CLIENT_ID" => cfg.client_id = v.to_string(),
            "client_secret" | "SPOTIFY_CLIENT_SECRET" => cfg.client_secret = v.to_string(),
            "soloist_api_key" => cfg.soloist_api_key = v.to_string(),
            "soloist_path" => cfg.soloist_path = v.to_string(),
            "soloist_device" => if !v.is_empty() { cfg.soloist_device = v.to_string() },
            "redirect_uri" => if !v.is_empty() { cfg.redirect_uri = v.to_string() },
            _ => {}
        }
    }
}

fn save_config(cfg: &Config) -> bool {
    let path = config_path();
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    let mut text = String::from("# Corti configuration\n");
    if !cfg.client_id.is_empty() { text.push_str(&format!("client_id={}\n", cfg.client_id)); }
    if !cfg.client_secret.is_empty() { text.push_str(&format!("client_secret={}\n", cfg.client_secret)); }
    if !cfg.soloist_api_key.is_empty() { text.push_str(&format!("soloist_api_key={}\n", cfg.soloist_api_key)); }
    if !cfg.soloist_path.is_empty() { text.push_str(&format!("soloist_path={}\n", cfg.soloist_path)); }
    if !cfg.soloist_device.is_empty() { text.push_str(&format!("soloist_device={}\n", cfg.soloist_device)); }
    if !cfg.redirect_uri.is_empty() { text.push_str(&format!("redirect_uri={}\n", cfg.redirect_uri)); }
    std::fs::write(path, text).is_ok()
}

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct UserToken { access_token: String, refresh_token: String, expires_at_ns: u64 }

#[derive(Clone, Serialize, Deserialize, Default)]
#[serde(default)]
struct HistoryEntry { uri: String, name: String, artists: String, album: String, duration_ms: u64 }

fn token_path() -> PathBuf { cache_dir().join("user_token.json") }
fn history_path() -> PathBuf { cache_dir().join("history.json") }

fn load_token() -> Option<UserToken> {
    let text = std::fs::read_to_string(token_path()).ok()?;
    serde_json::from_str(&text).ok()
}
fn save_token(t: &UserToken) {
    let _ = std::fs::create_dir_all(cache_dir());
    if let Ok(s) = serde_json::to_string(t) { let _ = std::fs::write(token_path(), s); }
}
fn load_history() -> Vec<HistoryEntry> {
    std::fs::read_to_string(history_path()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}
fn save_history(h: &[HistoryEntry]) {
    let _ = std::fs::create_dir_all(cache_dir());
    if let Ok(s) = serde_json::to_string(h) { let _ = std::fs::write(history_path(), s); }
}

// ---------------------------------------------------------------------------------------------
// Engine sidecar client (localhost HTTP over TcpStream) and Spotify Web API (curl)
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default, Deserialize)]
#[serde(default)]
struct Status {
    auth: String,
    error: String,
    playback: String,
    uri: String,
    name: String,
    artist: String,
    album: String,
    duration_ms: u64,
    position_ms: u64,
    volume: u64,
    art_url: String,
    soloist_version: String,
    soloist_key_saved: bool,
}

fn engine_addr() -> Option<String> {
    let s = std::fs::read_to_string(cache_dir().join("engine.addr")).ok()?;
    let s = s.trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn local_http(method: &str, path: &str, body: &str) -> Result<String, String> {
    let addr = engine_addr().ok_or_else(|| "The player engine is not running.".to_string())?;
    let mut stream = TcpStream::connect(&addr).map_err(|e| format!("engine connect: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(req.as_bytes()).map_err(|e| format!("engine write: {e}"))?;
    let mut raw = String::new();
    stream.read_to_string(&mut raw).map_err(|e| format!("engine read: {e}"))?;
    let body = raw.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or(raw);
    Ok(body)
}

fn engine_get(path: &str) -> Result<String, String> { local_http("GET", path, "") }
fn engine_post(path: &str, body: &str) -> Result<(), String> {
    let resp = local_http("POST", path, body)?;
    let v: Value = serde_json::from_str(&resp).map_err(|_| "The player engine sent a response Corti could not read.".to_string())?;
    if v.get("ok").and_then(Value::as_bool) == Some(true) { return Ok(()); }
    let err = v.get("error").and_then(Value::as_str).unwrap_or("The player engine refused the request.");
    Err(err.to_string())
}

fn find_engine_bin() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CORTI_ENGINE") {
        let p = PathBuf::from(p);
        if p.exists() { return Some(p); }
    }
    let mut candidates = vec![
        PathBuf::from("engine/target/release/corti-engine"),
        PathBuf::from("../engine/target/release/corti-engine"),
        PathBuf::from("engine/target/debug/corti-engine"),
        PathBuf::from("../engine/target/debug/corti-engine"),
    ];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("corti-engine"));
            if let Some(parent) = dir.parent().and_then(|p| p.parent()).and_then(|p| p.parent()) {
                candidates.push(parent.join("engine/target/release/corti-engine"));
            }
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

fn ensure_engine(cfg: &Config) -> Result<(), String> {
    if engine_addr().is_some() && engine_get("/status").is_ok() { return Ok(()); }
    let bin = find_engine_bin().ok_or_else(|| {
        "The player engine (corti-engine) was not found. Build it with `cargo build --release --manifest-path engine/Cargo.toml` or set CORTI_ENGINE.".to_string()
    })?;
    let root = cache_dir();
    let engine_dir = root.join("engine");
    let _ = std::fs::create_dir_all(&engine_dir);
    let port_file = root.join("engine.addr");
    let _ = std::fs::remove_file(&port_file);
    let mut cmd = Command::new(&bin);
    cmd.arg("--port-file").arg(&port_file)
        .arg("--cache-dir").arg(&engine_dir)
        .arg("--log-file").arg(root.join("engine.log"));
    if !cfg.soloist_path.is_empty() { cmd.arg("--soloist-path").arg(&cfg.soloist_path); }
    if !cfg.soloist_api_key.is_empty() { cmd.arg("--soloist-api-key").arg(&cfg.soloist_api_key); }
    if !cfg.soloist_device.is_empty() { cmd.arg("--soloist-device-name").arg(&cfg.soloist_device); }
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let _child = cmd.spawn().map_err(|e| format!("Could not start the player engine: {e}"))?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(8) {
        if engine_get("/status").is_ok() { return Ok(()); }
        std::thread::sleep(Duration::from_millis(80));
    }
    Err("The player engine did not start. See ~/.cache/corti/engine.log.".into())
}

fn engine_status(cfg: &Config) -> Result<Status, String> {
    ensure_engine(cfg)?;
    let body = engine_get("/status")?;
    serde_json::from_str(&body).map_err(|e| format!("engine status decode: {e}"))
}

fn curl_bytes(args: &[&str], stdin: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(args).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl: {e}"))?;
    if let Some(input) = stdin {
        if let Some(mut pipe) = child.stdin.take() { let _ = pipe.write_all(input); }
    }
    let out = child.wait_with_output().map_err(|e| format!("curl wait: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { "Spotify request failed.".into() } else { format!("Spotify request failed: {err}") });
    }
    Ok(out.stdout)
}

fn curl_text(args: &[&str], stdin: Option<&[u8]>) -> Result<String, String> {
    Ok(String::from_utf8_lossy(&curl_bytes(args, stdin)?).into_owned())
}

fn api_get(url: &str, bearer: &str) -> Result<Value, String> {
    let auth = format!("Authorization: Bearer {bearer}");
    let body = curl_text(&["-fsSL", "--max-time", "12", "-H", &auth, "-H", "Accept: application/json", url], None)?;
    serde_json::from_str(&body).map_err(|e| format!("Spotify sent a response Corti could not read ({e})."))
}

fn api_post_form(url: &str, bearer: Option<&str>, form: &[(&str, &str)]) -> Result<Value, String> {
    let mut args: Vec<String> = vec!["-fsSL".into(), "--max-time".into(), "12".into(), "-X".into(), "POST".into()];
    if let Some(b) = bearer { args.push("-H".into()); args.push(format!("Authorization: Bearer {b}")); }
    let mut body = String::new();
    for (k, v) in form {
        if !body.is_empty() { body.push('&'); }
        body.push_str(&url_encode(k));
        body.push('=');
        body.push_str(&url_encode(v));
    }
    args.push("--data".into());
    args.push(body.clone());
    args.push(url.to_string());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = curl_text(&refs, None)?;
    serde_json::from_str(&out).map_err(|e| format!("Spotify sent a response Corti could not read ({e})."))
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') { out.push(b as char); }
        else { out.push_str(&format!("%{b:02X}")); }
    }
    out
}

fn base64url(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | bytes[i + 2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(T[(n >> 6) as usize & 63] as char);
        out.push(T[n as usize & 63] as char);
        i += 3;
    }
    let rem = bytes.len() - i;
    if rem == 1 {
        let n = (bytes[i] as u32) << 16;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
    } else if rem == 2 {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(T[(n >> 6) as usize & 63] as char);
    }
    out
}

fn pkce_verifier() -> String {
    let mut buf = [0u8; 64];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") { let _ = f.read_exact(&mut buf); }
    base64url(&buf)
}

fn pkce_challenge(verifier: &str) -> String {
    let out = Command::new("/usr/bin/openssl")
        .args(["dgst", "-sha256", "-binary"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn()
        .and_then(|mut c| {
            if let Some(mut p) = c.stdin.take() { p.write_all(verifier.as_bytes())?; }
            c.wait_with_output()
        })
        .map(|o| o.stdout).unwrap_or_default();
    base64url(&out)
}

fn redirect_port(uri: &str) -> u16 {
    if let Some(idx) = uri.find("127.0.0.1:") {
        let rest = &uri[idx + 10..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse().unwrap_or(8898);
    }
    8898
}

fn auth_url(client_id: &str, redirect_uri: &str, challenge: &str) -> String {
    format!(
        "https://accounts.spotify.com/authorize?response_type=code&client_id={}&redirect_uri={}&scope={}&code_challenge_method=S256&code_challenge={}",
        url_encode(client_id),
        url_encode(redirect_uri),
        url_encode("playlist-read-private playlist-read-collaborative user-read-private user-library-read"),
        url_encode(challenge)
    )
}

// ---------------------------------------------------------------------------------------------
// Spotify data + background jobs
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Track {
    id: String, name: String, artists: String, album: String, duration_ms: u64, uri: String, art_url: String,
}

#[derive(Clone, Default)]
struct Playlist { id: String, name: String, uri: String, track_count: u64, owner: String }

const LIKED_ID: &str = "__liked__";

fn parse_art(album: &Value) -> String {
    let mut best = String::new();
    let mut best_w = 0u64;
    let mut largest = String::new();
    let mut largest_w = 0u64;
    if let Some(images) = album.get("images").and_then(Value::as_array) {
        for img in images {
            let url = img.get("url").and_then(Value::as_str).unwrap_or("");
            let w = img.get("width").and_then(Value::as_u64).unwrap_or(0);
            if w > largest_w { largest = url.to_string(); largest_w = w; }
            if w >= 64 && (best_w == 0 || w < best_w) { best = url.to_string(); best_w = w; }
        }
    }
    if best.is_empty() { largest } else { best }
}

fn parse_track(v: &Value) -> Track {
    let artists = v.get("artists").and_then(Value::as_array).map(|a| {
        a.iter().filter_map(|x| x.get("name").and_then(Value::as_str)).collect::<Vec<_>>().join(", ")
    }).unwrap_or_default();
    let album_v = v.get("album");
    Track {
        id: v.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
        name: v.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
        artists,
        album: album_v.and_then(|a| a.get("name")).and_then(Value::as_str).unwrap_or("").to_string(),
        duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        uri: v.get("uri").and_then(Value::as_str).unwrap_or("").to_string(),
        art_url: album_v.map(parse_art).unwrap_or_default(),
    }
}

fn client_token(cid: &str, secret: &str) -> Result<String, String> {
    let basic = format!("{}:{}", cid, secret);
    let encoded = curl_text(&["-fsSL", "--max-time", "12", "-u", &basic, "-X", "POST", "-d", "grant_type=client_credentials", "https://accounts.spotify.com/api/token"], None)?;
    let v: Value = serde_json::from_str(&encoded).map_err(|_| "Spotify sent a response Corti could not read.".to_string())?;
    v.get("access_token").and_then(Value::as_str).map(str::to_string).ok_or_else(|| "Spotify did not return a token.".to_string())
}

fn search_spotify(cid: &str, secret: &str, query: &str) -> Result<Vec<Track>, String> {
    let token = client_token(cid, secret)?;
    let mut out = Vec::new();
    for page in 0..3u64 {
        let offset = page * 10;
        let url = format!("https://api.spotify.com/v1/search?type=track&limit=10&offset={}&q={}", offset, url_encode(query));
        let v = api_get(&url, &token)?;
        let items = v.pointer("/tracks/items").and_then(Value::as_array).cloned().unwrap_or_default();
        let count = items.len();
        for it in &items { out.push(parse_track(it)); }
        if count < 10 { break; }
    }
    Ok(out)
}

fn fetch_playlists(token: &str) -> Result<Vec<Playlist>, String> {
    let mut out = Vec::new();
    for page in 0..4u64 {
        let offset = page * 50;
        let url = format!("https://api.spotify.com/v1/me/playlists?limit=50&offset={offset}");
        let v = api_get(&url, token)?;
        let items = v.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let count = items.len();
        for p in &items {
            let total_items = p.pointer("/items/total").and_then(Value::as_u64).unwrap_or(0);
            let total_tracks = p.pointer("/tracks/total").and_then(Value::as_u64).unwrap_or(0);
            out.push(Playlist {
                id: p.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
                name: p.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                uri: p.get("uri").and_then(Value::as_str).unwrap_or("").to_string(),
                track_count: if total_items > 0 { total_items } else { total_tracks },
                owner: p.pointer("/owner/display_name").and_then(Value::as_str).unwrap_or("").to_string(),
            });
        }
        if count < 50 { break; }
    }
    Ok(out)
}

fn fetch_liked_total(token: &str) -> Result<u64, String> {
    let v = api_get("https://api.spotify.com/v1/me/tracks?limit=1&offset=0", token)?;
    Ok(v.get("total").and_then(Value::as_u64).unwrap_or(0))
}

fn fetch_liked_tracks(token: &str) -> Result<Vec<Track>, String> {
    let mut out = Vec::new();
    for page in 0..6u64 {
        let offset = page * 50;
        let url = format!("https://api.spotify.com/v1/me/tracks?limit=50&offset={offset}");
        let v = api_get(&url, token)?;
        let items = v.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let count = items.len();
        for entry in &items {
            if let Some(t) = entry.get("track").or_else(|| entry.get("item")) { if !t.is_null() { out.push(parse_track(t)); } }
        }
        if count < 50 { break; }
    }
    Ok(out)
}

fn fetch_playlist_tracks(token: &str, id: &str) -> Result<Vec<Track>, String> {
    if id == LIKED_ID { return fetch_liked_tracks(token); }
    let mut out = Vec::new();
    for page in 0..3u64 {
        let offset = page * 100;
        let url = format!("https://api.spotify.com/v1/playlists/{id}/items?limit=100&offset={offset}");
        let v = match api_get(&url, token) {
            Ok(v) => v,
            Err(_) if page == 0 => {
                let legacy = format!("https://api.spotify.com/v1/playlists/{id}/tracks?limit=100&offset={offset}");
                api_get(&legacy, token)?
            }
            Err(e) => return Err(e),
        };
        let items = v.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let count = items.len();
        for entry in &items {
            if let Some(t) = entry.get("item").or_else(|| entry.get("track")) {
                if !t.is_null() { out.push(parse_track(t)); }
            }
        }
        if count < 100 { break; }
    }
    Ok(out)
}

enum SearchOutcome { Ok(Vec<Track>), Err(String) }

enum LibJob {
    Oauth { client_id: String, redirect_uri: String, code: String, verifier: String },
    Playlists { token: String },
    Tracks { token: String, id: String },
}

#[derive(Default)]
struct LibOutcome {
    kind: u8,
    playlists: Vec<Playlist>,
    tracks: Vec<Track>,
    liked_total: u64,
    liked_auth_needed: bool,
    token: Option<UserToken>,
    error: Option<String>,
}

fn lib_job(job: LibJob) -> LibOutcome {
    match job {
        LibJob::Oauth { client_id, redirect_uri, code, verifier } => {
            let v = match api_post_form("https://accounts.spotify.com/api/token", None, &[
                ("grant_type", "authorization_code"), ("client_id", &client_id), ("code", &code),
                ("redirect_uri", &redirect_uri), ("code_verifier", &verifier),
            ]) { Ok(v) => v, Err(e) => return LibOutcome { kind: 4, error: Some(e), ..Default::default() } };
            let access = v.get("access_token").and_then(Value::as_str).unwrap_or("").to_string();
            if access.is_empty() { return LibOutcome { kind: 4, error: Some("Spotify did not return a token.".into()), ..Default::default() }; }
            let refresh = v.get("refresh_token").and_then(Value::as_str).unwrap_or("").to_string();
            let expires_in = v.get("expires_in").and_then(Value::as_u64).unwrap_or(3600);
            let now_ns = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0);
            let tok = UserToken { access_token: access.clone(), refresh_token: refresh, expires_at_ns: now_ns + expires_in.saturating_sub(120) * 1_000_000_000 };
            let mut out = LibOutcome { kind: 4, token: Some(tok), ..Default::default() };
            match fetch_playlists(&access) { Ok(p) => out.playlists = p, Err(e) => out.error = Some(e) }
            match fetch_liked_total(&access) {
                Ok(total) => out.liked_total = total,
                Err(e) => out.liked_auth_needed = e.contains("403") || e.contains("403 Forbidden") || e.to_lowercase().contains("forbidden"),
            }
            out
        }
        LibJob::Playlists { token } => {
            let mut out = LibOutcome { kind: 2, ..Default::default() };
            match fetch_playlists(&token) { Ok(p) => out.playlists = p, Err(e) => out.error = Some(e) }
            match fetch_liked_total(&token) {
                Ok(total) => out.liked_total = total,
                Err(e) => out.liked_auth_needed = e.contains("403") || e.to_lowercase().contains("forbidden"),
            }
            out
        }
        LibJob::Tracks { token, id } => {
            let mut out = LibOutcome { kind: 3, ..Default::default() };
            match fetch_playlist_tracks(&token, &id) { Ok(t) => out.tracks = t, Err(e) => out.error = Some(e) }
            out
        }
    }
}

struct ArtOutcome { uri: String, bytes: Result<Vec<u8>, String> }

fn fetch_art(url: &str) -> Result<Vec<u8>, String> {
    curl_bytes(&["-fsSL", "--max-time", "6", url], None)
}

// ---------------------------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab { Search, Playlists, History }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Ready, Results, Failed }

#[derive(Clone, Copy)]
struct Pal {
    chrome: Color, bg: Color, surface: Color, elevated: Color, inset: Color, hover: Color, pressed: Color,
    line: Color, text: Color, muted: Color, subtle: Color, accent: Color, accent_hover: Color,
    accent_pressed: Color, accent_soft: Color, on_accent: Color, danger: Color, danger_soft: Color,
}

fn palette(blood: bool) -> Pal {
    let c = Color::srgb;
    if blood {
        Pal { chrome: c(0x1b1b1e), bg: c(0x0d0d0f), surface: c(0x17171a), elevated: c(0x27272b), inset: c(0x0a0a0c),
            hover: c(0x212125), pressed: c(0x2c2c31), line: c(0x2e2e34), text: c(0xf5f5f7), muted: c(0xa1a1a9),
            subtle: c(0x70707a), accent: c(0xcf1020), accent_hover: c(0xe61a2b), accent_pressed: c(0xa30b18),
            accent_soft: c(0x3a0d12), on_accent: Color::WHITE, danger: c(0xff8a8a), danger_soft: c(0x3a1418) }
    } else {
        Pal { chrome: c(0x18181b), bg: c(0x101014), surface: c(0x17171c), elevated: c(0x1e1e26), inset: c(0x0b0b10),
            hover: c(0x1e1e26), pressed: c(0x262633), line: c(0x26262e), text: c(0xf5f5f7), muted: c(0xa7a7b2),
            subtle: c(0x74747f), accent: c(0x1ed760), accent_hover: c(0x3be477), accent_pressed: c(0x17b34f),
            accent_soft: c(0x123524), on_accent: c(0x04140a), danger: c(0xf87171), danger_soft: c(0x33191d) }
    }
}

struct State {
    blood: bool,
    cfg: Config,
    tab: Tab,
    query: TextEdit,
    tracks: Vec<Track>,
    phase: Phase,
    notice: String,
    error: String,
    account: String,
    account_error: String,
    now: Status,
    history: Vec<HistoryEntry>,
    last_uri: String,
    pal_open: bool,
    pal_query: TextEdit,
    playlists: Vec<Playlist>,
    playlists_loading: bool,
    playlists_error: String,
    liked_auth_needed: bool,
    open_playlist: Option<usize>,
    playlist_tracks: Vec<Track>,
    playlist_tracks_loading: bool,
    user_token: Option<UserToken>,
    oauth_pending: bool,
    oauth_verifier: String,
    oauth_error: String,
    cid: TextEdit,
    csecret: TextEdit,
    skey: TextEdit,
    status_job: Latest<Result<Status, String>>,
    status_pending: bool,
    search_job: Latest<SearchOutcome>,
    search_pending: bool,
    lib_job: Latest<LibOutcome>,
    lib_pending: bool,
    art_job: Latest<ArtOutcome>,
    art_pending: bool,
    cache: Option<ImageCache>,
    art: HashMap<String, Image>,
    art_queue: VecDeque<(String, String)>,
}

impl State {
    fn load() -> Self {
        let cfg = load_config();
        let s = State {
            blood: std::env::var("CORTI_THEME").map(|v| v != "green").unwrap_or(true),
            cid: TextEdit::new(&cfg.client_id),
            csecret: TextEdit::new(&cfg.client_secret),
            skey: TextEdit::new(&cfg.soloist_api_key),
            cfg,
            tab: Tab::Search,
            query: TextEdit::new(""),
            tracks: Vec::new(),
            phase: Phase::Ready,
            notice: String::new(),
            error: String::new(),
            account: String::new(),
            account_error: String::new(),
            now: Status::default(),
            history: load_history(),
            last_uri: String::new(),
            pal_open: false,
            pal_query: TextEdit::new(""),
            playlists: Vec::new(),
            playlists_loading: false,
            playlists_error: String::new(),
            liked_auth_needed: false,
            open_playlist: None,
            playlist_tracks: Vec::new(),
            playlist_tracks_loading: false,
            user_token: load_token(),
            oauth_pending: false,
            oauth_verifier: String::new(),
            oauth_error: String::new(),
            status_job: Latest::default(),
            status_pending: false,
            search_job: Latest::default(),
            search_pending: false,
            lib_job: Latest::default(),
            lib_pending: false,
            art_job: Latest::default(),
            art_pending: false,
            cache: None,
            art: HashMap::new(),
            art_queue: VecDeque::new(),
        };
        s
    }

    fn request_status(&mut self) {
        self.status_pending = true;
        let cfg = self.cfg.clone();
        self.status_job.request((), move |_| engine_status(&cfg));
    }

    fn request_search(&mut self) {
        let q = self.query.text.trim().to_string();
        if q.is_empty() { self.notice = "Type an artist, song, or album to search.".into(); return; }
        if !self.cfg.complete() { return; }
        if self.account != "ready" { return; }
        self.notice = "Searching…".into();
        self.search_pending = true;
        let key = (self.cfg.client_id.clone(), self.cfg.client_secret.clone(), q);
        self.search_job.request(key, |(cid, secret, q)| match search_spotify(&cid, &secret, &q) {
            Ok(tracks) => SearchOutcome::Ok(tracks),
            Err(e) => SearchOutcome::Err(e),
        });
    }

    fn request_playlists(&mut self, token: &str) {
        self.playlists_loading = true;
        self.playlists_error.clear();
        self.lib_pending = true;
        self.lib_job.request(LibJob::Playlists { token: token.to_string() }, lib_job);
    }

    fn queue_art(&mut self, tracks: &[Track]) {
        for t in tracks {
            if t.art_url.is_empty() || self.art.contains_key(&t.uri) { continue; }
            if self.art_queue.iter().any(|(u, _)| u == &t.uri) { continue; }
            self.art_queue.push_back((t.uri.clone(), t.art_url.clone()));
        }
    }

    fn record_history(&mut self) {
        if self.now.uri.is_empty() || self.now.name.is_empty() || self.now.uri == self.last_uri { return; }
        self.last_uri = self.now.uri.clone();
        let entry = HistoryEntry { uri: self.now.uri.clone(), name: self.now.name.clone(), artists: self.now.artist.clone(), album: self.now.album.clone(), duration_ms: self.now.duration_ms };
        self.history.retain(|h| h.uri != entry.uri);
        self.history.insert(0, entry);
        self.history.truncate(100);
        save_history(&self.history);
    }

    fn apply_status(&mut self, mut st: Status) {
        let prev = self.now.clone();
        self.account = st.auth.clone();
        if st.auth == "error" { self.account_error = st.error.clone(); } else { self.account_error.clear(); }
        // Keep metadata stable while switching tracks.
        if !st.uri.is_empty() && st.uri == prev.uri && st.name.is_empty() && !prev.name.is_empty() {
            st.name = prev.name.clone();
            st.artist = prev.artist.clone();
            st.album = prev.album.clone();
            if st.duration_ms == 0 { st.duration_ms = prev.duration_ms; }
        }
        if !st.uri.is_empty() && (st.name.is_empty() || st.artist.is_empty() || st.duration_ms == 0) {
            for t in self.tracks.iter().chain(self.playlist_tracks.iter()) {
                if t.uri == st.uri {
                    if st.name.is_empty() { st.name = t.name.clone(); }
                    if st.artist.is_empty() { st.artist = t.artists.clone(); }
                    if st.album.is_empty() { st.album = t.album.clone(); }
                    if st.duration_ms == 0 { st.duration_ms = t.duration_ms; }
                    break;
                }
            }
        }
        self.now = st;
        self.record_history();
        if !self.now.uri.is_empty() && !self.now.art_url.is_empty() && !self.art.contains_key(&self.now.uri) {
            if !self.art_queue.iter().any(|(u, _)| u == &self.now.uri) {
                self.art_queue.push_back((self.now.uri.clone(), self.now.art_url.clone()));
            }
        }
    }

    fn start_oauth(&mut self) {
        if !self.cfg.complete() { self.oauth_error = "Save your Spotify app credentials first.".into(); return; }
        let verifier = pkce_verifier();
        let challenge = pkce_challenge(&verifier);
        let port = redirect_port(&self.cfg.redirect_uri);
        let body = serde_json::json!({ "port": port }).to_string();
        if let Err(e) = engine_post("/oauth/arm", &body) { self.oauth_error = e; return; }
        self.oauth_verifier = verifier;
        self.oauth_pending = true;
        self.oauth_error.clear();
        let url = auth_url(&self.cfg.client_id, &self.cfg.redirect_uri, &challenge);
        let _ = Command::new("/usr/bin/open").arg(url).spawn();
    }

    fn poll_oauth(&mut self) {
        if let Ok(body) = engine_get("/oauth/result") {
            if let Ok(v) = serde_json::from_str::<Value>(&body) {
                let code = v.get("code").and_then(Value::as_str).unwrap_or("").to_string();
                let error = v.get("error").and_then(Value::as_str).unwrap_or("").to_string();
                if !error.is_empty() {
                    self.oauth_pending = false;
                    self.oauth_error = format!("Spotify sign-in failed: {error}");
                    let _ = engine_post("/oauth/clear", "");
                } else if !code.is_empty() {
                    self.oauth_pending = false;
                    let _ = engine_post("/oauth/clear", "");
                    self.playlists_loading = true;
                    self.lib_pending = true;
                    self.lib_job.request(LibJob::Oauth {
                        client_id: self.cfg.client_id.clone(),
                        redirect_uri: self.cfg.redirect_uri.clone(),
                        code,
                        verifier: self.oauth_verifier.clone(),
                    }, lib_job);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// App callbacks
// ---------------------------------------------------------------------------------------------

fn setup(s: &mut State, waker: Waker) {
    s.status_job.set_waker(waker.clone());
    s.search_job.set_waker(waker.clone());
    s.lib_job.set_waker(waker.clone());
    s.art_job.set_waker(waker.clone());
    s.cache = Some(ImageCache::new(waker));
}

fn poll(s: &mut State, _t: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(res) = s.status_job.take() {
        s.status_pending = false;
        match res {
            Ok(st) => s.apply_status(st),
            Err(e) => { s.account = "error".into(); s.account_error = e; }
        }
        changed = true;
        tx.wake_after(Duration::from_millis(700));
    } else if !s.status_pending {
        s.request_status();
    }
    if let Some(res) = s.search_job.take() {
        s.search_pending = false;
        match res {
            SearchOutcome::Ok(tracks) => {
                s.tracks = tracks;
                s.phase = Phase::Results;
                s.notice.clear();
                s.queue_art(&s.tracks.clone());
            }
            SearchOutcome::Err(e) => {
                s.notice.clear();
                s.error = e;
                s.phase = Phase::Failed;
            }
        }
        changed = true;
    }
    if let Some(out) = s.lib_job.take() {
        s.lib_pending = false;
        match out.kind {
            4 | 2 => {
                s.playlists_loading = false;
                s.liked_auth_needed = out.liked_auth_needed;
                if let Some(ref e) = out.error {
                    if out.token.is_some() { s.playlists_error.clear(); } else { s.playlists_error = e.clone(); }
                } else {
                    s.playlists_error.clear();
                }
                if out.kind == 4 || !out.playlists.is_empty() || out.error.is_none() {
                    let mut list = vec![Playlist { id: LIKED_ID.into(), name: "Liked Songs".into(), uri: "spotify:collection:tracks".into(), track_count: out.liked_total, owner: "You".into() }];
                    list.extend(out.playlists);
                    s.playlists = list;
                }
                if let Some(tok) = out.token { save_token(&tok); s.user_token = Some(tok); }
                changed = true;
            }
            3 => {
                s.playlist_tracks_loading = false;
                if let Some(e) = out.error { s.playlists_error = e; } else {
                    s.playlists_error.clear();
                    s.playlist_tracks = out.tracks;
                    s.queue_art(&s.playlist_tracks.clone());
                }
                changed = true;
            }
            _ => {}
        }
    }
    if s.oauth_pending { s.poll_oauth(); changed = true; }
    if let Some(out) = s.art_job.take() {
        s.art_pending = false;
        if let Ok(bytes) = out.bytes {
            if let Some(cache) = &s.cache {
                let img = cache.load(Arc::<[u8]>::from(bytes));
                s.art.insert(out.uri, img);
                changed = true;
            }
        }
    }
    if !s.art_pending && !s.art_queue.is_empty() { s.start_art_request(); }
    changed
}

impl State {
    fn start_art_request(&mut self) {
        if let Some((uri, url)) = self.art_queue.pop_front() {
            self.art_pending = true;
            self.art_job.request((uri, url), |(uri, url)| ArtOutcome { uri, bytes: fetch_art(&url) });
        }
    }
}

fn on_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match &ev.key {
        Key::Text(t) if ev.mods.cmd && t.eq_ignore_ascii_case("k") => {
            s.pal_open = true;
            s.pal_query = TextEdit::new("");
            tx.focus("palette-query", true);
            true
        }
        Key::Text(t) if ev.mods.cmd && t.eq_ignore_ascii_case("f") => {
            s.tab = Tab::Search;
            tx.focus("query", true);
            true
        }
        Key::Escape if s.pal_open => { s.pal_open = false; true }
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------------------------

fn search_glyph(color: Color) -> El {
    let path = "M8.5 2.5 A6 6 0 1 0 8.5 14.5 A6 6 0 1 0 8.5 2.5 Z M15.6 15.6 L12.7 12.7";
    canvas(Shape::new().stroke_svg(path, 1.7, LineCap::Round, color)).size(18.0, 18.0)
}

fn text_style(px: f32, weight: f32) -> TextStyle { TextStyle::new(px, weight) }

fn button(label: &str, primary: bool, p: &Pal, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    let fill = if primary { p.accent } else { p.elevated };
    let hover = if primary { p.accent_hover } else { p.pressed };
    let press = if primary { p.accent_pressed } else { p.line };
    let ink = if primary { p.on_accent } else { p.text };
    row().h(34.0).px(14.0).radius(8.0).items_center().justify_center()
        .fill(fill).hover_fill(hover).press_fill(press)
        .role("button").focusable(true).label(label.to_string())
        .on_press(move |s: &mut State, tx: &mut Tx| on(s, tx))
        .child(text(label.to_string()).font(type_::LABEL).color(ink))
}

fn chord_color(seed: &str) -> Color {
    const COLORS: [u32; 8] = [0x197a52, 0x6d4ac8, 0xc75b39, 0x2f6fed, 0xc24b78, 0x2a9d8f, 0xb07d2b, 0x4a6fa5];
    let mut h: u64 = 1469598103934665603;
    for b in seed.bytes() { h ^= b as u64; h = h.wrapping_mul(1099511628211); }
    Color::srgb(COLORS[(h as usize) % COLORS.len()])
}

fn cover(s: &State, uri: &str, seed: &str, side: f32) -> El {
    if let Some(img) = s.art.get(uri) {
        if img.pixels().size() != (0, 0) {
            return el().size(side, side).radius(side * 0.18).clip_rounded(side * 0.18).pixels(img.pixels());
        }
    }
    el().size(side, side).radius(side * 0.18).items_center().justify_center()
        .fill(chord_color(seed))
        .child(text("♪".to_string()).font(text_style(side * 0.42, 600.0)).color(Color::srgba_u8(255, 255, 255, 235)))
}

fn fmt_duration(ms: u64) -> String {
    let total = ms / 1000;
    format!("{}:{:02}", total / 60, total % 60)
}

fn tab_button(label: &str, active: bool, tab: Tab, p: &Pal) -> El {
    let fill = if active { p.elevated } else { Color::TRANSPARENT };
    let border = if active { p.line } else { Color::TRANSPARENT };
    let ink = if active { p.text } else { p.muted };
    let weight = if active { 600.0 } else { 500.0 };
    let w = 26.0 + label.len() as f32 * 7.6;
    row().h(30.0).w(w).radius(8.0).items_center().justify_center()
        .fill(fill).hover_fill(if active { p.elevated } else { p.hover }).press_fill(p.pressed)
        .border(1.0, border)
        .role("button").focusable(true).label(label.to_string())
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            s.tab = tab;
            if tab == Tab::Playlists && s.playlists.is_empty() && !s.playlists_loading {
                if let Some(tok) = s.user_token.clone() { s.request_playlists(&tok.access_token); }
            }
        })
        .child(text(label.to_string()).font(text_style(13.0, weight)).color(ink))
}

fn icon_button(key: &str, glyph_color: Color, p: &Pal, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row().key(key).size(30.0, 30.0).radius(6.0).items_center().justify_center()
        .hover_fill(p.hover).press_fill(p.pressed)
        .role("button").focusable(true).label("Search commands".to_string())
        .on_press(move |s: &mut State, tx: &mut Tx| on(s, tx))
        .child(search_glyph(glyph_color))
}

fn account_chip(s: &State, p: &Pal) -> El {
    let configured = s.cfg.complete();
    let connected = configured && s.account == "ready";
    let label = if !configured { "Setup needed" } else if connected { "Connected" } else { "Not signed in" };
    let bg = if connected { p.accent_soft } else { p.hover };
    let ink = if connected { p.accent } else { p.muted };
    row().h(26.0).px(10.0).gap(6.0).items_center().radius(13.0).fill(bg).border(1.0, p.line)
        .child(el().size(7.0, 7.0).radius(4.0).fill(if connected { p.accent } else if configured { p.muted } else { p.subtle }))
        .child(text(label.to_string()).font(text_style(11.5, 500.0)).color(ink))
}

fn titlebar(s: &State, p: &Pal) -> El {
    let left = row().gap(6.0).items_center()
        .child(icon_button("palettebtn", p.muted, p, |s, tx| {
            s.pal_open = true;
            s.pal_query = TextEdit::new("");
            tx.focus("palette-query", true);
        }))
        .child(row().gap(4.0).items_center()
            .child(tab_button("Search", s.tab == Tab::Search, Tab::Search, p))
            .child(tab_button("Playlists", s.tab == Tab::Playlists, Tab::Playlists, p))
            .child(tab_button("History", s.tab == Tab::History, Tab::History, p)));
    row().w_full().h(46.0).pl(84.0).pr(14.0).items_center().justify_between()
        .child(left).child(account_chip(s, p))
}

fn setup_card(s: &State, p: &Pal) -> El {
    let card = col().w_full().max_w(620.0).gap(12.0).padding(24.0).radius(10.0).fill(p.surface).border(1.0, p.line);
    let field = |key: &'static str, placeholder: &'static str, text: &TextEdit, p: &Pal| {
        text_input(text, type_::BODY).key(key).placeholder(placeholder, p.subtle).color(p.text)
            .h(40.0).padding(10.0).radius(8.0).fill(p.inset).border(1.0, p.line)
    };
    card
        .child(text("Set up Corti".to_string()).font(text_style(19.0, 600.0)).color(p.text))
        .child(text("Create a Spotify app (Web API), generate a Soloist API key, and install Soloist. Keys are saved to ~/.config/corti/config.".to_string()).font(type_::BODY).color(p.muted).w_full())
        .child(field("cid", "Client ID", &s.cid, p).on_edit(|s: &mut State| &mut s.cid))
        .child(field("csecret", "Client Secret", &s.csecret, p).on_edit(|s: &mut State| &mut s.csecret))
        .child(field("skey", "Soloist API key (spak_…)", &s.skey, p).on_edit(|s: &mut State| &mut s.skey))
        .child(row().child(button("Save keys", true, p, |s, tx| {
            s.cfg.client_id = s.cid.text.trim().to_string();
            s.cfg.client_secret = s.csecret.text.trim().to_string();
            s.cfg.soloist_api_key = s.skey.text.trim().to_string();
            if save_config(&s.cfg) { s.notice = "Keys saved to ~/.config/corti/config.".into(); s.account.clear(); s.status_pending = false; }
            else { s.notice = "Could not save the config file.".into(); }
            tx.instant();
        })))
        .child(text(s.notice.clone()).font(type_::LABEL).color(p.muted))
}

fn connect_card(s: &State, p: &Pal) -> El {
    let device = s.cfg.soloist_device.clone();
    let error = s.account_error.clone();
    let mut card = col().w_full().max_w(620.0).gap(12.0).padding(24.0).radius(10.0).fill(p.surface).border(1.0, p.line)
        .child(text("Connect Corti to Spotify".to_string()).font(text_style(19.0, 600.0)).color(p.text))
        .child(text(format!("Soloist is waiting. Open Spotify on your phone or computer, tap Devices, and choose “{device}”. This screen updates on its own.")).font(type_::BODY).color(p.muted).w_full());
    if !error.is_empty() {
        card = card.child(col().w_full().padding(10.0).radius(8.0).fill(p.danger_soft).child(text(error).font(type_::LABEL).color(p.danger)));
    }
    card.child(row().gap(10.0).items_center()
        .child(button("Open Spotify app", true, p, |_s, _tx| { let _ = Command::new("/usr/bin/open").args(["-a", "Spotify"]).spawn(); }))
        .child(text("Spotify: Devices → Corti · Premium required to set up".to_string()).font(type_::LABEL).color(p.subtle)))
}

fn track_row(s: &State, tr: &Track, playing: bool, p: &Pal, kind: u8, index: usize) -> El {
    let current = !s.now.uri.is_empty() && s.now.uri == tr.uri;
    let bg = if current { p.elevated } else { Color::TRANSPARENT };
    let title_color = if current { p.accent } else { p.text };
    let meta = format!("{} · {}", tr.artists, tr.album);
    let mut row_el = row().w_full().h(62.0).px(9.0).py(7.0).gap(12.0).items_center().radius(8.0).fill(bg)
        .hover_fill(if current { p.elevated } else { p.hover }).press_fill(p.pressed)
        .child(cover(s, &tr.uri, &tr.id, 42.0))
        .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
            .child(text(tr.name.clone()).font(text_style(14.5, 500.0)).color(title_color).truncate())
            .child(text(meta).font(type_::BODY).color(p.muted).truncate()));
    if current {
        row_el = row_el.child(text(if playing { "♫" } else { "▶" }.to_string()).font(text_style(13.0, 600.0)).color(p.accent));
    }
    row_el = row_el.child(text(fmt_duration(tr.duration_ms)).font(type_::MONO_CAPTION).color(p.subtle));
    let uris: Vec<String> = match kind {
        0 => s.tracks.iter().map(|t| t.uri.clone()).collect(),
        1 => s.playlist_tracks.iter().map(|t| t.uri.clone()).collect(),
        _ => s.history.iter().map(|h| h.uri.clone()).collect(),
    };
    let uri = tr.uri.clone();
    let name = tr.name.clone();
    let artists = tr.artists.clone();
    let album = tr.album.clone();
    let duration = tr.duration_ms;
    row_el.on_press(move |s: &mut State, tx: &mut Tx| {
        s.now.uri = uri.clone();
        s.now.name = name.clone();
        s.now.artist = artists.clone();
        s.now.album = album.clone();
        s.now.duration_ms = duration;
        s.now.position_ms = 0;
        s.now.playback = "playing".into();
        let body = serde_json::json!({ "uris": uris.clone(), "start": index }).to_string();
        if let Err(e) = engine_post("/play", &body) { s.notice = e; }
        tx.instant();
    })
}

fn results_view(s: &State, p: &Pal) -> El {
    let playing = s.now.playback == "playing";
    let header = row().w_full().px(26.0).pb(8.0).justify_between().items_center()
        .child(text("TRACKS".to_string()).font(text_style(10.5, 600.0)).color(p.subtle))
        .child(text(format!("{} results", s.tracks.len())).font(type_::LABEL).color(p.subtle));
    let mut list = col().key("results").w_full().gap(3.0).px(16.0).pb(8.0);
    for (i, t) in s.tracks.iter().enumerate() { list = list.child(track_row(s, t, playing, p, 0, i)); }
    col().w_full().grow(1.0).shrink().min_h(0.0)
        .child(header)
        .child(list.scroll(ScrollSpec { stick_bottom: false }).grow(1.0).shrink().min_h(0.0))
}

fn playlists_view(s: &State, p: &Pal) -> El {
    if let Some(idx) = s.open_playlist {
        let name = s.playlists.get(idx).map(|pl| pl.name.clone()).unwrap_or_else(|| "Playlist".into());
        let header = row().w_full().px(24.0).pb(10.0).gap(12.0).items_center()
            .child(button("Back", false, p, |s, tx| { s.open_playlist = None; s.playlist_tracks.clear(); s.playlists_error.clear(); tx.instant(); }))
            .child(text(name).font(text_style(16.0, 600.0)).color(p.text));
        if !s.playlists_error.is_empty() {
            return col().w_full().grow(1.0).shrink().min_h(0.0).child(header)
                .child(col().padding(24.0).child(text(s.playlists_error.clone()).font(type_::BODY).color(p.danger)));
        }
        if s.playlist_tracks_loading {
            return col().w_full().grow(1.0).shrink().min_h(0.0).child(header)
                .child(col().padding(24.0).child(text("Loading tracks…".to_string()).font(type_::BODY).color(p.muted)));
        }
        if s.playlist_tracks.is_empty() {
            return col().w_full().grow(1.0).shrink().min_h(0.0).child(header)
                .child(col().padding(24.0).child(text("No playable tracks.".to_string()).font(type_::BODY).color(p.muted)));
        }
        let playing = s.now.playback == "playing";
        let mut list = col().w_full().gap(3.0).px(16.0).pb(8.0);
        for (i, t) in s.playlist_tracks.iter().enumerate() { list = list.child(track_row(s, t, playing, p, 1, i)); }
        return col().w_full().grow(1.0).shrink().min_h(0.0).child(header).child(list.scroll(ScrollSpec { stick_bottom: false }).grow(1.0).shrink().min_h(0.0));
    }
    let connected = s.user_token.is_some();
    if !connected {
        let mut card = col().w_full().max_w(600.0).gap(12.0).padding(24.0).radius(10.0).fill(p.surface).border(1.0, p.line)
            .child(text("Connect your playlists".to_string()).font(text_style(19.0, 600.0)).color(p.text))
            .child(text("Corti can list your Spotify playlists and play their tracks. Add this Redirect URI to your Spotify app (dashboard → app → Edit settings → Redirect URIs):".to_string()).font(type_::BODY).color(p.muted).w_full())
            .child(col().w_full().padding(12.0).radius(8.0).fill(p.inset).border(1.0, p.line)
                .child(text(s.cfg.redirect_uri.clone()).font(text_style(12.0, 500.0).mono()).color(p.text)));
        if !s.oauth_error.is_empty() {
            card = card.child(col().w_full().padding(10.0).radius(8.0).fill(p.danger_soft).child(text(s.oauth_error.clone()).font(type_::LABEL).color(p.danger)));
        }
        card = card.child(if s.oauth_pending {
            row().child(text("Approve access in the browser tab that opened…".to_string()).font(type_::LABEL).color(p.subtle))
        } else {
            row().items_center().gap(10.0)
                .child(button("Connect Spotify", true, p, |s, tx| { s.start_oauth(); tx.instant(); }))
                .child(text("Opens in your browser · Read-only playlist access".to_string()).font(type_::LABEL).color(p.subtle))
        });
        return col().w_full().grow(1.0).shrink().min_h(0.0).items_center().justify_center().padding(24.0).child(card);
    }
    // Connected: header + list
    let header = row().w_full().px(26.0).pb(10.0).justify_between().items_center()
        .child(text("YOUR PLAYLISTS".to_string()).font(text_style(10.5, 600.0)).color(p.subtle))
        .child(button("Refresh", false, p, |s, tx| {
            if let Some(tok) = s.user_token.clone() { s.request_playlists(&tok.access_token); }
            tx.instant();
        }));
    let mut body = col().w_full().grow(1.0).shrink().min_h(0.0);
    if !s.playlists_error.is_empty() {
        body = body.child(col().padding(24.0).child(text(s.playlists_error.clone()).font(type_::BODY).color(p.danger).w_full()));
    } else if s.playlists_loading && s.playlists.is_empty() {
        body = body.child(col().padding(24.0).child(text("Loading your playlists…".to_string()).font(type_::BODY).color(p.muted)));
    } else if s.playlists.is_empty() {
        body = body.child(col().padding(24.0).child(text("No playlists were returned for this Spotify account.".to_string()).font(type_::BODY).color(p.muted)));
    } else {
        if s.liked_auth_needed {
            body = body.child(row().w_full().px(26.0).pb(8.0).justify_between().items_center()
                .child(text("Reconnect Spotify to load Liked Songs".to_string()).font(type_::LABEL).color(p.muted))
                .child(button("Reconnect", true, p, |s, tx| { s.start_oauth(); tx.instant(); })));
        }
        let mut list = col().w_full().gap(3.0).px(16.0).pb(8.0);
        for (i, pl) in s.playlists.iter().enumerate() {
            let meta = if pl.id == LIKED_ID {
                if s.liked_auth_needed { "Reconnect to load Liked Songs".to_string() } else { format!("{} liked songs · You", pl.track_count) }
            } else {
                format!("{} tracks · {}", pl.track_count, pl.owner)
            };
            let name = pl.name.clone();
            let id = pl.id.clone();
            let open_idx = i;
            let row_el = row().w_full().h(54.0).px(12.0).py(8.0).gap(12.0).items_center().radius(8.0)
                .hover_fill(p.hover).press_fill(p.pressed)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.open_playlist = Some(open_idx);
                    s.playlist_tracks.clear();
                    s.playlists_error.clear();
                    s.playlist_tracks_loading = true;
                    if let Some(tok) = s.user_token.clone() {
                        s.lib_pending = true;
                        s.lib_job.request(LibJob::Tracks { token: tok.access_token.clone(), id: id.clone() }, lib_job);
                    }
                    tx.instant();
                })
                .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                    .child(text(name).font(text_style(14.0, 500.0)).color(p.text).truncate())
                    .child(text(meta).font(type_::LABEL).color(p.muted).truncate()));
            list = list.child(row_el);
        }
        body = body.child(list.scroll(ScrollSpec { stick_bottom: false }).grow(1.0).shrink().min_h(0.0));
    }
    col().w_full().grow(1.0).shrink().min_h(0.0).child(header).child(body)
}

fn history_view(s: &State, p: &Pal) -> El {
    if s.history.is_empty() {
        return col().w_full().grow(1.0).shrink().min_h(0.0).items_center().justify_center()
            .child(text("Nothing played yet".to_string()).font(text_style(16.0, 600.0)).color(p.text))
            .child(text("Tracks you play will show up here, newest first.".to_string()).font(type_::BODY).color(p.muted));
    }
    let header = row().w_full().px(26.0).pb(10.0).justify_between().items_center()
        .child(text("RECENTLY PLAYED".to_string()).font(text_style(10.5, 600.0)).color(p.subtle))
        .child(text(format!("{} tracks", s.history.len())).font(type_::LABEL).color(p.subtle));
    let playing = s.now.playback == "playing";
    let mut list = col().w_full().gap(3.0).px(16.0).pb(8.0);
    for (i, h) in s.history.iter().enumerate() {
        let tr = Track { id: h.uri.clone(), name: h.name.clone(), artists: h.artists.clone(), album: h.album.clone(), duration_ms: h.duration_ms, uri: h.uri.clone(), art_url: String::new() };
        list = list.child(track_row(s, &tr, playing, p, 2, i));
    }
    col().w_full().grow(1.0).shrink().min_h(0.0).child(header).child(list.scroll(ScrollSpec { stick_bottom: false }).grow(1.0).shrink().min_h(0.0))
}

fn search_view(s: &State, p: &Pal) -> El {
    let search_btn = button("Search", false, p, |s, tx| {
        s.phase = Phase::Ready;
        s.request_search();
        tx.instant();
    });
    let field = text_input(&s.query, type_::BODY).key("query").placeholder("Search songs, artists, or albums", p.subtle)
        .color(p.text).grow(1.0).shrink().min_w(0.0).h(44.0).padding(12.0).radius(8.0)
        .fill(Color::TRANSPARENT).border(0.0, Color::TRANSPARENT)
        .on_edit(|s: &mut State| &mut s.query)
        .on_submit(|s: &mut State, tx: &mut Tx| { s.request_search(); tx.instant(); });
    let search_bar = row().w_full().px(24.0).pt(14.0).pb(12.0).gap(10.0).items_center()
        .child(row().grow(1.0).shrink().h(46.0).px(14.0).gap(9.0).items_center().radius(8.0).fill(p.surface).border(1.0, p.line)
            .child(search_glyph(p.muted)).child(field))
        .child(search_btn);
    let mut body = col().w_full().grow(1.0).shrink().min_h(0.0);
    if !s.notice.is_empty() {
        body = body.child(text(s.notice.clone()).font(type_::LABEL).color(p.muted).pl(26.0).pb(8.0));
    }
    if s.phase == Phase::Failed {
        body = body.child(col().w_full().grow(1.0).items_center().justify_center().child(col().w_full().max_w(540.0).gap(8.0).padding(24.0).radius(10.0).fill(p.surface).border(1.0, p.line)
            .child(text("Search failed".to_string()).font(text_style(17.0, 600.0)).color(p.text))
            .child(text(s.error.clone()).font(type_::BODY).color(p.muted))));
    } else if s.phase == Phase::Results {
        if s.tracks.is_empty() {
            body = body.child(col().w_full().grow(1.0).items_center().justify_center()
                .child(text(format!("No tracks found for \"{}\"", s.query.text.trim())).font(type_::BODY).color(p.muted)));
        } else {
            body = body.child(results_view(s, p));
        }
    } else {
        body = body.child(col().w_full().grow(1.0).items_center().justify_center().gap(8.0)
            .child(text("You're in".to_string()).font(text_style(18.0, 600.0)).color(p.text))
            .child(text("Search for a song, artist, or album — then click a track to play it.".to_string()).font(type_::BODY).color(p.muted)));
    }
    col().w_full().grow(1.0).shrink().min_h(0.0).child(search_bar).child(body)
}

fn palette_actions(s: &State) -> Vec<(u8, &'static str, &'static str)> {
    let mut all: Vec<(u8, &'static str, &'static str)> = vec![
        (0, "Search", "Go to the Search tab"),
        (1, "Playlists", "Go to your Spotify playlists"),
        (2, "History", "Go to recently played tracks"),
    ];
    if s.user_token.is_none() {
        all.push((3, "Connect Spotify", "Authorize your account for playlists"));
    } else {
        all.push((3, "Reconnect Spotify", "Re-authorize your account"));
        all.push((4, "Refresh playlists", "Reload playlists from Spotify"));
        all.push((5, "Open Liked Songs", "Your saved tracks"));
    }
    all.push((6, "Focus search", "Jump to the search box"));
    all.push((9, "Quit Corti", "Close the app and stop playback"));
    let q = s.pal_query.text.trim().to_lowercase();
    if q.is_empty() { return all; }
    all.into_iter().filter(|(_, label, hint)| label.to_lowercase().contains(&q) || hint.to_lowercase().contains(&q)).collect()
}

fn run_action(s: &mut State, code: u8, tx: &mut Tx) {
    s.pal_open = false;
    s.pal_query = TextEdit::new("");
    match code {
        0 => s.tab = Tab::Search,
        1 => {
            s.tab = Tab::Playlists;
            if s.playlists.is_empty() && !s.playlists_loading {
                if let Some(tok) = s.user_token.clone() { s.request_playlists(&tok.access_token); }
            }
        }
        2 => s.tab = Tab::History,
        3 => { s.tab = Tab::Playlists; s.start_oauth(); }
        4 => if let Some(tok) = s.user_token.clone() { s.request_playlists(&tok.access_token); },
        5 => {
            s.tab = Tab::Playlists;
            if let Some(tok) = s.user_token.clone() {
                if s.playlists.first().map(|pl| pl.id == LIKED_ID).unwrap_or(false) {
                    s.open_playlist = Some(0);
                    s.playlist_tracks.clear();
                    s.playlist_tracks_loading = true;
                    s.lib_pending = true;
                    s.lib_job.request(LibJob::Tracks { token: tok.access_token, id: LIKED_ID.into() }, lib_job);
                }
            }
        }
        6 => { s.tab = Tab::Search; tx.focus("query", true); }
        9 => {
            let _ = engine_post("/shutdown", "");
            tx.quit();
        }
        _ => {}
    }
    tx.instant();
}

fn palette_overlay(s: &State, p: &Pal) -> El {
    let actions = palette_actions(s);
    let field = text_input(&s.pal_query, type_::BODY).key("palette-query").placeholder("Type a command…", p.subtle)
        .color(p.text).grow(1.0).shrink().min_w(0.0).h(40.0).padding(10.0).radius(8.0)
        .fill(Color::TRANSPARENT).border(0.0, Color::TRANSPARENT)
        .on_edit(|s: &mut State| &mut s.pal_query)
        .on_submit(|s: &mut State, tx: &mut Tx| {
            if let Some((code, _, _)) = palette_actions(s).into_iter().next() { run_action(s, code, tx); }
        });
    let mut card = col().w_full().max_w(540.0).gap(6.0).padding(10.0).radius(12.0).fill(p.surface).border(1.0, p.line)
        .child(row().w_full().h(42.0).px(6.0).gap(9.0).items_center().child(search_glyph(p.muted)).child(field));
    if actions.is_empty() {
        card = card.child(text("No matching commands".to_string()).font(type_::BODY).color(p.muted).px(10.0).py(10.0));
    } else {
        for (i, (code, label, hint)) in actions.into_iter().take(8).enumerate() {
            let mut r = row().w_full().h(38.0).px(10.0).items_center().justify_between().radius(8.0)
                .hover_fill(p.hover).press_fill(p.pressed)
                .on_press(move |s: &mut State, tx: &mut Tx| run_action(s, code, tx));
            let mut left = row().gap(8.0).items_center();
            if i == 0 { left = left.child(el().w(3.0).h(16.0).radius(2.0).fill(p.accent)); }
            left = left.child(text(label.to_string()).font(type_::LABEL).color(p.text));
            r = r.child(left).child(text(hint.to_string()).font(type_::LABEL).color(p.subtle));
            card = card.child(r);
        }
    }
    card = card.child(row().w_full().justify_end().px(8.0).pt(4.0).child(text("↵ run first · esc close".to_string()).font(type_::LABEL).color(p.subtle)));
    col().w_full().h_full().items_center().justify_center().radius(10.0).fill(Color::srgba_u8(0, 0, 0, 128)).child(card)
}

fn now_playing(s: &State, p: &Pal) -> El {
    let np = &s.now;
    let has_track = np.playback != "stopped" && (!np.uri.is_empty() || !np.name.is_empty());
    let playing = np.playback == "playing";
    let title = if has_track { if np.name.is_empty() { "Loading…".to_string() } else { np.name.clone() } } else { "Nothing playing".to_string() };
    let sub = if has_track { if np.artist.is_empty() { np.album.clone() } else { np.artist.clone() } } else { "Pick a track above to start listening".to_string() };
    let art = if has_track { cover(s, &np.uri, &np.uri, 46.0) } else { cover(s, "quiet", "quiet", 46.0) };
    let controls = row().gap(4.0).items_center()
        .child(button("⏮", false, p, |s, tx| { let _ = engine_post("/previous", ""); s.notice.clear(); tx.wake_after(Duration::from_millis(250)); }))
        .child(button(if playing { "⏸" } else { "▶" }, true, p, |s, tx| { let _ = engine_post("/toggle", ""); s.notice.clear(); tx.wake_after(Duration::from_millis(200)); }))
        .child(button("⏭", false, p, |s, tx| { let _ = engine_post("/next", ""); s.notice.clear(); tx.wake_after(Duration::from_millis(250)); }));
    // Volume slider
    let vol = np.volume.min(100);
    let vol_fill = (78.0 * vol as f32 / 100.0).max(0.0);
    let volume = row().gap(6.0).items_center()
        .child(text(if vol == 0 { "🔇" } else { "🔊" }.to_string()).font(type_::LABEL).color(p.muted))
        .child(el().w(78.0).h(20.0).on_drag(|s: &mut State, d, tx| {
            let ratio = if d.w > 0.0 { (d.x / d.w).clamp(0.0, 1.0) } else { 0.0 };
            let v = (ratio * 100.0).round() as u64;
            s.now.volume = v;
            let body = serde_json::json!({ "volume": v }).to_string();
            let _ = engine_post("/volume", &body);
            tx.instant();
        }).child(row().w_full().h_full().items_center()
            .child(el().w_full().h(4.0).radius(2.0).fill(p.line).child(
                row().w(vol_fill).h(4.0).radius(2.0).fill(p.accent)))));
    let mut bar = col().w_full().px(20.0).py(12.0).gap(8.0).fill(p.surface)
        .child(row().w_full().gap(12.0).items_center()
            .child(art)
            .child(col().grow(1.0).shrink().min_w(0.0).gap(2.0)
                .child(text(title).font(text_style(14.5, 600.0)).color(if has_track { p.text } else { p.muted }).truncate())
                .child(text(sub).font(type_::BODY).color(p.muted).truncate()))
            .child(volume).child(controls));
    if has_track {
        let dur = np.duration_ms.max(1);
        let frac = (np.position_ms as f32 / dur as f32).clamp(0.0, 1.0);
        let seek = el().w_full().h(26.0).on_drag(move |s: &mut State, d, tx| {
            let ratio = if d.w > 0.0 { (d.x / d.w).clamp(0.0, 1.0) } else { 0.0 };
            let ms = (ratio * dur as f32).round() as u64;
            s.now.position_ms = ms;
            let body = serde_json::json!({ "position_ms": ms }).to_string();
            let _ = engine_post("/seek", &body);
            tx.instant();
        }).child(col().w_full().h_full().justify_center().gap(4.0)
            .child(el().w_full().h(4.0).radius(2.0).fill(p.line).child(
                row().w_full().h(4.0).child(el().grow(frac).h(4.0).radius(2.0).fill(p.accent)).child(el().grow(1.0 - frac).h(4.0))))
            .child(row().w_full().justify_between()
                .child(text(fmt_duration(np.position_ms)).font(type_::MONO_CAPTION).color(p.subtle))
                .child(text(fmt_duration(np.duration_ms)).font(type_::MONO_CAPTION).color(p.subtle))));
        bar = bar.child(seek);
    }
    col().w_full().child(el().w_full().h(1.0).fill(p.line)).child(bar)
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let p = palette(s.blood);
    let _ = cx;
    let mut shell = col().key("shell").w_full().h_full().fill(p.bg).radius(10.0).border(1.0, p.line).clip_rounded(10.0);
    if !s.cfg.complete() {
        shell = shell.child(col().w_full().grow(1.0).items_center().justify_center().padding(24.0).child(setup_card(s, &p)));
    } else if s.account != "ready" {
        if s.account.is_empty() || s.account == "ready" {
            shell = shell.child(col().w_full().grow(1.0).items_center().justify_center().padding(24.0).child(connect_card(s, &p)));
        } else {
            shell = shell.child(col().w_full().grow(1.0).items_center().justify_center().padding(24.0).child(connect_card(s, &p)));
        }
    } else {
        let content = match s.tab {
            Tab::Search => search_view(s, &p),
            Tab::Playlists => playlists_view(s, &p),
            Tab::History => history_view(s, &p),
        };
        shell = shell.child(content);
    }
    shell = shell.child(now_playing(s, &p));
    let base = col().w_full().h_full().fill(p.chrome)
        .child(titlebar(s, &p))
        .child(col().w_full().grow(1.0).shrink().min_h(0.0).pl(8.0).pr(8.0).pb(8.0).child(shell));
    if s.pal_open {
        el().w_full().h_full().child(base)
            .child(el().pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0)).child(el().w_full().h_full().pl(8.0).pr(8.0).pt(46.0).pb(8.0).child(palette_overlay(s, &p))))
    } else {
        base
    }
}

impl Drop for State {
    fn drop(&mut self) {
        // Stop playback and the sidecar (and Soloist) when the app exits.
        let _ = engine_post("/shutdown", "");
    }
}

fn main() {
    let mut spec = AppSpec::<State> {
        scenes: &[],
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Corti", (1000.0, 700.0), State::load, view)
    };
    spec.min_size = Some((620.0, 480.0));
    let app = App::new(spec);
    let handle = app.handle();
    app.on_ready(move |_| {
        handle.update(|s: &mut State, tx: &mut Tx| {
            s.request_status();
            if let Some(tok) = s.user_token.clone() {
                if !tok.access_token.is_empty() { s.request_playlists(&tok.access_token); }
            }
            tx.wake_after(Duration::from_millis(700));
            tx.instant();
        });
    })
    .run();
}
