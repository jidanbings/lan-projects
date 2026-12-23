//! lanp daemon: the whole "underlying layer" for phone, PC and web.
//!   * native fast-transfer engine (UDP discovery + direct encrypted TCP)
//!   * HTTP server (0.0.0.0:37100) that serves:
//!       - the local web UI + JSON API for clients running on THIS machine
//!         (loopback only: `/`, `/app.js`, `/api/state`, `/api/send`, ...)
//!       - a browser-only "网页访客" UI for other devices on the LAN that have
//!         no app installed: open http://<this-device-ip>:37100/ in any browser
//!         and exchange files with this host (6-digit code confirmation).
//!
//! Remote (non-loopback) requests are ONLY allowed to reach the `/api/guest/*`
//! endpoints and the guest page; the local API/state is never exposed to LAN.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::engine::{sanitize_filename, Engine};

const INDEX_HTML: &str = include_str!("../ui/index.html");
const APP_JS: &str = include_str!("../ui/app.js");
const STYLE_CSS: &str = include_str!("../ui/style.css");
const GUEST_HTML: &str = include_str!("../ui/guest.html");
const GUEST_JS: &str = include_str!("../ui/guest.js");

const MAX_GUEST_OFFERS: usize = 16;
const GUEST_TTL_SECS: u64 = 15;

#[derive(Clone)]
struct WebOffer {
    id: u64,
    name: String,
    size: u64,
    from: String,
    addr: String,
    code: String,
    token: String,
    state: String, // waiting | accepted | receiving | done | rejected | error
    received: u64,
}

#[derive(Clone)]
struct Guest {
    id: String,
    name: String,
    last_seen: u64,
}

#[derive(Clone)]
struct WebShare {
    id: u64,
    guest_id: String,
    name: String,
    size: u64,
    code: String,
    state: String, // waiting | accepted | done | rejected
    path: String,
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn sas_code() -> String {
    format!("{:06}", rand::random::<u32>() % 1_000_000)
}

fn token_hex() -> String {
    format!("{:032x}", rand::random::<u128>())
}

fn sas_display(code: &str) -> String {
    if code.len() == 6 {
        format!("{} {}", &code[..3], &code[3..])
    } else {
        code.to_string()
    }
}

fn channel_allows_native(channel: &str, peer_ip: &str, addr: &str) -> bool {
    match channel {
        "nearby" => true,
        "fast" => !peer_ip.is_empty() && !addr.is_empty() && peer_ip == addr,
        _ => false,
    }
}

fn channel_allows_web(channel: &str) -> bool {
    channel == "guest"
}

fn clean_text(raw: &str, max_chars: usize, fallback: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control()).take(max_chars).collect();
    let s = s.trim().to_string();
    if s.is_empty() { fallback.to_string() } else { s }
}

pub struct Daemon {
    engine: Arc<Engine>,
    save_dir: PathBuf,
    offers: Mutex<Vec<Value>>,           // offers from native engine peers
    received: Mutex<Vec<Value>>,         // files received (engine + web guests)
    web_offers: Mutex<HashMap<u64, WebOffer>>,
    guests: Mutex<HashMap<String, Guest>>,
    web_shares: Mutex<HashMap<u64, WebShare>>,
    last_share: Mutex<Option<u64>>,
    history: Mutex<Vec<Value>>,
    fast: Mutex<Option<Value>>,
    channel: Mutex<String>,
    channel_peer: Mutex<String>,
    next_web_id: AtomicU64,
    running: AtomicBool,
    ui_port: AtomicU64,
}

impl Daemon {
    pub fn engine(&self) -> &Arc<Engine> {
        &self.engine
    }

    pub fn ui_port(&self) -> u16 {
        self.ui_port.load(Ordering::SeqCst) as u16
    }

    fn channel_snapshot(&self) -> (String, String) {
        let channel = self.channel.lock().unwrap().clone();
        let peer_ip = self.channel_peer.lock().unwrap().clone();
        (channel, peer_ip)
    }

    fn native_offer_allowed(&self, addr: &str) -> bool {
        let (channel, peer_ip) = self.channel_snapshot();
        channel_allows_native(&channel, &peer_ip, addr)
    }

    /// Reject anything that belongs to a channel other than the active one.
    /// Native offers get an immediate protocol-level rejection so the sender
    /// does not sit waiting; pending browser-guest offers are marked rejected.
    fn purge_disallowed_offers(&self) {
        let (channel, peer_ip) = self.channel_snapshot();
        let mut rejected_ids = Vec::new();
        {
            let mut offers = self.offers.lock().unwrap();
            offers.retain(|o| {
                let addr = o["addr"].as_str().unwrap_or("");
                if channel_allows_native(&channel, &peer_ip, addr) {
                    true
                } else {
                    rejected_ids.push(o["id"].as_u64().unwrap_or(0));
                    false
                }
            });
        }
        for id in rejected_ids {
            if id != 0 {
                self.engine.respond(id, false);
            }
        }
        if !channel_allows_web(&channel) {
            let mut offers = self.web_offers.lock().unwrap();
            for o in offers.values_mut() {
                if o.state == "waiting" {
                    o.state = "rejected".into();
                }
            }
            let mut shares = self.web_shares.lock().unwrap();
            let waiting: Vec<(u64, String)> = shares.iter()
                .filter(|(_, s)| s.state == "waiting")
                .map(|(id, s)| (*id, s.path.clone()))
                .collect();
            for (id, path) in waiting {
                shares.remove(&id);
                let _ = fs::remove_file(path);
            }
        }
    }

    pub fn start(name: &str, save_dir: PathBuf, tcp_port: u16, ui_port: u16) -> Result<Arc<Daemon>, String> {
        // Bind the UI HTTP listener FIRST: if this fails we must not have
        // already started the engine threads (which would keep TCP 47900 /
        // UDP 45682 bound forever inside this process, making every retry fail).
        let listener = {
            let mut last_err = String::new();
            let mut bound = None;
            for attempt in 0..40 {
                match TcpListener::bind(("0.0.0.0", ui_port)) {
                    Ok(l) => { bound = Some(l); break; }
                    Err(e) => {
                        last_err = format!("bind UI http 0.0.0.0:{ui_port}: {e}");
                        if e.kind() != std::io::ErrorKind::AddrInUse || attempt == 39 {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
            bound.ok_or(last_err)?
        };
        let actual_ui = listener.local_addr().map(|a| a.port()).unwrap_or(ui_port);
        listener.set_nonblocking(true).map_err(|e| format!("http listener nonblocking: {e}"))?;
        let engine = Engine::new(name, save_dir.clone(), tcp_port);
        engine.start()?;
        let history = fs::read_to_string(save_dir.join("history.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
            .unwrap_or_default();
        let daemon = Arc::new(Daemon {
            engine,
            save_dir,
            offers: Mutex::new(Vec::new()),
            received: Mutex::new(Vec::new()),
            web_offers: Mutex::new(HashMap::new()),
            guests: Mutex::new(HashMap::new()),
            web_shares: Mutex::new(HashMap::new()),
            last_share: Mutex::new(None),
            history: Mutex::new(history),
            fast: Mutex::new(None),
            channel: Mutex::new("idle".to_string()),
            channel_peer: Mutex::new(String::new()),
            next_web_id: AtomicU64::new(1_000_000_000),
            running: AtomicBool::new(true),
            ui_port: AtomicU64::new(actual_ui as u64),
        });

        // Engine events → shared state.
        {
            let d = Arc::clone(&daemon);
            thread::Builder::new()
                .name("lanp-events".into())
                .spawn(move || {
                    while d.running.load(Ordering::SeqCst) {
                        if let Some(ev) = d.engine.next_event(300) {
                            if let Ok(v) = serde_json::from_str::<Value>(&ev) {
                                match v["type"].as_str().unwrap_or("") {
                                    "offer" => {
                                        let id = v["id"].as_u64().unwrap_or(0);
                                        let addr = v["addr"].as_str().unwrap_or("");
                                        if d.native_offer_allowed(addr) {
                                            d.offers.lock().unwrap().push(v);
                                        } else if id != 0 {
                                            d.engine.respond(id, false);
                                        }
                                    }
                                    "received" => {
                                        let id = v["id"].as_u64().unwrap_or(0);
                                        d.offers.lock().unwrap().retain(|o| o["id"].as_u64().unwrap_or(0) != id);
                                        let mut r = d.received.lock().unwrap();
                                        r.insert(0, v.clone());
                                        r.truncate(20);
                                        drop(r);
                                        d.record_history(
                                            "received",
                                            v["name"].as_str().unwrap_or("file"),
                                            v["size"].as_u64().unwrap_or(0),
                                            v["from"].as_str().map(|s| s.to_string()).unwrap_or_else(|| "设备".into()).as_str(),
                                            v["ok"].as_bool().unwrap_or(false),
                                            "app",
                                            v["error"].as_str().unwrap_or(""),
                                            if v["ok"].as_bool().unwrap_or(false) { v["path"].as_str().unwrap_or("") } else { "" },
                                        );
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                })
                .map_err(|e| { daemon.shutdown(); format!("spawn event thread: {e}") })?;
        }

        // Probe LAN peers every 1.5 s.
        {
            let d = Arc::clone(&daemon);
            let _ = thread::Builder::new().name("lanp-discovery".into()).spawn(move || {
                while d.running.load(Ordering::SeqCst) {
                    d.engine.send_probe();
                    thread::sleep(Duration::from_millis(1500));
                }
            });
        }

        {
            let d = Arc::clone(&daemon);
            thread::Builder::new()
                .name("lanp-http".into())
                .spawn(move || {
                    while d.running.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let dd = Arc::clone(&d);
                                let _ = thread::Builder::new()
                                    .name("lanp-http-conn".into())
                                    .spawn(move || dd.handle_http(stream));
                            }
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(20));
                            }
                            Err(_) => thread::sleep(Duration::from_millis(50)),
                        }
                    }
                })
                .map_err(|e| { daemon.shutdown(); format!("spawn http thread: {e}") })?;
        }
        Ok(daemon)
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.engine.shutdown();
    }

    /// Send a file from an already-open file descriptor (Android SAF) straight
    /// from native code to a peer. This skips the WebView -> localhost HTTP
    /// upload path, so large/fast transfers read the source once and encrypt it
    /// directly onto the LAN socket. Takes ownership of `fd`.
    pub fn send_fd(&self, host: &str, port: u16, fd: i32, name: &str, size: u64, peer: &str, source_ref: &str) -> String {
        *self.last_share.lock().unwrap() = None;
        let clean_name = sanitize_filename(name);
        let result = self.engine.send_file_fd(host, port, fd, &clean_name, size);
        let v: Value = serde_json::from_str(&result).unwrap_or_else(|_| json!({"ok": false, "error": "send failed"}));
        let ok = v["ok"].as_bool().unwrap_or(false);
        self.record_history("sent", &clean_name, size, peer, ok, "app", v["error"].as_str().unwrap_or(""), source_ref);
        result
    }

    /// Append a transfer record and persist the (bounded) history to save_dir/history.json.
    #[allow(clippy::too_many_arguments)]
    fn record_history(&self, direction: &str, name: &str, size: u64, peer: &str, ok: bool, channel: &str, error: &str, path: &str) {
        let entry = json!({
            "id": format!("{}-{:08x}", now_secs(), rand::random::<u32>()),
            "time": now_secs(), "direction": direction, "name": name, "size": size,
            "peer": clean_text(peer, 64, "未知设备"), "ok": ok, "channel": channel,
            "error": clean_text(error, 120, ""), "path": path, "mime": mime_of(name)
        });
        let snapshot = {
            let mut h = self.history.lock().unwrap();
            h.insert(0, entry);
            h.truncate(100);
            h.clone()
        };
        let _ = fs::create_dir_all(&self.save_dir);
        if let Ok(s) = serde_json::to_string(&snapshot) {
            let _ = fs::write(self.save_dir.join("history.json"), s);
        }
    }

    fn lan_urls(&self) -> Vec<String> {
        let port = self.ui_port();
        let mut urls = Vec::new();
        if let Ok(ifs) = if_addrs::get_if_addrs() {
            for iface in ifs {
                if iface.is_loopback() {
                    continue;
                }
                if let if_addrs::IfAddr::V4(v4) = &iface.addr {
                    let url = format!("http://{}:{}/", v4.ip, port);
                    if !urls.contains(&url) {
                        urls.push(url);
                    }
                }
            }
        }
        urls
    }

    pub fn state_json(&self) -> String {
        let peers: Value = serde_json::from_str(&self.engine.peers_snapshot()).unwrap_or_else(|_| json!([]));
        let engine_progress: Value =
            serde_json::from_str(&self.engine.get_progress()).unwrap_or_else(|_| json!({"state":"idle"}));

        // Offers shown to the host: engine offers + pending browser-guest offers.
        let mut offers = self.offers.lock().unwrap().clone();
        let now = now_secs();
        for o in self.web_offers.lock().unwrap().values() {
            if o.state == "waiting" {
                offers.push(json!({
                    "id": o.id, "from": o.from, "name": o.name, "size": o.size,
                    "sas": o.code, "sasDisplay": sas_display(&o.code), "addr": o.addr, "web": true
                }));
            }
        }

        // Progress: if the last transfer was a host→web-guest share, show it;
        // otherwise the normal engine progress.
        let share_progress = {
            let last = *self.last_share.lock().unwrap();
            last.and_then(|id| self.web_shares.lock().unwrap().get(&id).cloned()).map(|s| match s.state.as_str() {
                "waiting" => json!({"state":"waiting","name":s.name,"total":s.size,"sent":0,"sasDisplay":sas_display(&s.code),"sas":s.code}),
                "accepted" => json!({"state":"sending","name":s.name,"total":s.size,"sent":s.size,"sasDisplay":sas_display(&s.code),"sas":s.code}),
                "done" => json!({"state":"done","name":s.name,"total":s.size,"sent":s.size,"sasDisplay":sas_display(&s.code),"sas":s.code}),
                _ => json!({"state":"idle"}),
            })
        };
        // Files uploaded by a browser guest: show the live receiving progress
        // (accepted → waiting for the browser to start, receiving → bytes in).
        let guest_progress = self
            .web_offers
            .lock()
            .unwrap()
            .values()
            .filter(|o| o.state == "accepted" || o.state == "receiving")
            .max_by_key(|o| if o.state == "receiving" { 1 } else { 0 })
            .map(|o| json!({
                "state": "receiving", "name": o.name, "total": o.size, "sent": o.received,
                "from": o.from, "web": true, "id": o.id
            }));
        let progress = guest_progress.or(share_progress).unwrap_or(engine_progress);

        let mut guests: Vec<Value> = self
            .guests
            .lock()
            .unwrap()
            .values()
            .filter(|g| now.saturating_sub(g.last_seen) <= GUEST_TTL_SECS)
            .map(|g| json!({"id": g.id, "name": g.name}))
            .collect();
        guests.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));

        json!({
            "device": self.engine.device_name(),
            "tcpPort": self.engine.bound_port(),
            "uiPort": self.ui_port(),
            "lanUrls": self.lan_urls(),
            "peers": peers,
            "guests": guests,
            "offers": offers,
            "progress": progress,
            "received": self.received.lock().unwrap().clone()
            , "score": self.engine.score()
            , "fast": self.fast.lock().unwrap().clone()
            , "channel": self.channel.lock().unwrap().clone()
            , "channelPeerIp": self.channel_peer.lock().unwrap().clone()
        })
        .to_string()
    }

    // ------------------------------------------------------------------ HTTP

    fn handle_http(self: Arc<Self>, mut stream: TcpStream) {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
        let remote_ip = stream.peer_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let is_local = stream.peer_addr().map(|a| a.ip().is_loopback()).unwrap_or(true);
        let Ok(read_half) = stream.try_clone() else { return; };
        let mut reader = BufReader::new(read_half);

        let mut request_line = String::new();
        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
            return;
        }
        let mut content_length: usize = 0;
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let t = line.trim_end_matches(['\r', '\n']);
                    if t.is_empty() { break; }
                    if let Some((k, v)) = t.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_length = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
                Err(_) => return,
            }
        }
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let target = parts.next().unwrap_or("/");
        let (path, query) = match target.split_once('?') {
            Some((p, q)) => (p, q),
            None => (target, ""),
        };

        // Remote (LAN) clients may ONLY use the guest page + /api/guest/* (and
        // never the host's /api/guest/share which uploads files to a guest).
        if !is_local {
            match (method, path) {
                ("GET", "/") | ("GET", "/index.html") | ("GET", "/guest.html") => {
                    respond(&mut stream, "200 OK", "text/html; charset=utf-8", GUEST_HTML.as_bytes());
                }
                ("GET", "/guest.js") => respond(&mut stream, "200 OK", "text/javascript; charset=utf-8", GUEST_JS.as_bytes()),
                ("GET", "/style.css") => respond(&mut stream, "200 OK", "text/css; charset=utf-8", STYLE_CSS.as_bytes()),
                _ if path.starts_with("/api/guest/") && path != "/api/guest/share" => {
                    self.handle_guest(method, path, query, content_length, &remote_ip, &mut reader, &mut stream);
                }
                _ => {
                    respond_json(&mut stream, "403 Forbidden", &json!({"ok": false, "error": "local API is not accessible from the LAN"}));
                }
            }
            return;
        }

        // ---- loopback-only routes ----
        match (method, path) {
            ("GET", "/") | ("GET", "/index.html") => respond(&mut stream, "200 OK", "text/html; charset=utf-8", INDEX_HTML.as_bytes()),
            ("GET", "/app.js") => respond(&mut stream, "200 OK", "text/javascript; charset=utf-8", APP_JS.as_bytes()),
            ("GET", "/style.css") => respond(&mut stream, "200 OK", "text/css; charset=utf-8", STYLE_CSS.as_bytes()),
            ("GET", "/guest.html") => respond(&mut stream, "200 OK", "text/html; charset=utf-8", GUEST_HTML.as_bytes()),
            ("GET", "/guest.js") => respond(&mut stream, "200 OK", "text/javascript; charset=utf-8", GUEST_JS.as_bytes()),
            ("GET", "/api/state") => {
                let state = self.state_json();
                respond(&mut stream, "200 OK", "application/json; charset=utf-8", state.as_bytes());
            }
            ("POST", "/api/scan") => {
                self.engine.send_probe();
                respond_json(&mut stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/fast/clear") => {
                *self.fast.lock().unwrap() = None;
                respond_json(&mut stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/fast/ready") => {
                let on = read_json(&mut reader, content_length).and_then(|v| v["on"].as_bool()).unwrap_or(false);
                self.engine.set_fast_ready(on);
                respond_json(&mut stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/channel") => {
                let Some(v) = read_json(&mut reader, content_length) else {
                    respond_json(&mut stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                let channel = match v["channel"].as_str().unwrap_or("idle") {
                    "fast" => "fast",
                    "nearby" => "nearby",
                    "guest" => "guest",
                    _ => "idle",
                };
                let peer_ip = if channel == "fast" {
                    let raw = v["peerIp"].as_str().unwrap_or("").trim();
                    if raw.parse::<IpAddr>().is_ok() { raw.to_string() } else { String::new() }
                } else {
                    String::new()
                };
                *self.channel.lock().unwrap() = channel.to_string();
                *self.channel_peer.lock().unwrap() = peer_ip.clone();
                self.purge_disallowed_offers();
                respond_json(&mut stream, "200 OK", &json!({"ok": true, "channel": channel, "peerIp": peer_ip}));
            }
            ("POST", "/api/cancel") => {
                let mut handled = false;
                {
                    let mut offers = self.web_offers.lock().unwrap();
                    for o in offers.values_mut() {
                        if o.state == "accepted" || o.state == "receiving" {
                            o.state = "cancelled".into();
                            handled = true;
                        }
                    }
                }
                {
                    let last = *self.last_share.lock().unwrap();
                    if let Some(id) = last {
                        if let Some(s) = self.web_shares.lock().unwrap().remove(&id) {
                            let _ = fs::remove_file(&s.path);
                            *self.last_share.lock().unwrap() = None;
                            handled = true;
                        }
                    }
                }
                if !handled {
                    self.engine.cancel();
                }
                respond_json(&mut stream, "200 OK", &json!({"ok": true}));
            }
            ("GET", "/api/history") => {
                let items = self.history.lock().unwrap().clone();
                respond_json(&mut stream, "200 OK", &json!({"items": items, "saveDir": self.save_dir.to_string_lossy()}));
            }
            ("GET", "/api/file") => {
                // Serve a received / shared file for the in-app preview (image, video,
                // audio, text) or "open with" action. Only files referenced by this
                // device's history and inside save_dir are reachable.
                let id = query_param(query, "id").unwrap_or_default();
                let item = self.history.lock().unwrap().iter().find(|h| h["id"].as_str() == Some(id.as_str())).cloned();
                let path_str = item.as_ref().and_then(|h| h["path"].as_str()).unwrap_or("").to_string();
                let name = item.as_ref().and_then(|h| h["name"].as_str()).unwrap_or("file").to_string();
                let mime = item.as_ref().and_then(|h| h["mime"].as_str()).unwrap_or("application/octet-stream").to_string();
                let ok_path = if path_str.is_empty() { None } else {
                    let p = fs::canonicalize(&path_str).ok();
                    let root = fs::canonicalize(&self.save_dir).ok();
                    match (p, root) {
                        (Some(p), Some(root)) if p.starts_with(&root) && p.is_file() => Some(p),
                        _ => None,
                    }
                };
                match ok_path {
                    Some(p) => {
                        if !send_file_inline(&mut stream, &p, &name, &mime) {
                            let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                    None => respond_json(&mut stream, "404 Not Found", &json!({"ok": false, "error": "file not available"})),
                }
            }
            ("POST", "/api/history/clear") => {
                self.history.lock().unwrap().clear();
                let _ = fs::write(self.save_dir.join("history.json"), "[]");
                respond_json(&mut stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/respond") => {
                let Some(v) = read_json(&mut reader, content_length) else {
                    respond_json(&mut stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                let id = v["id"].as_u64().unwrap_or(0);
                let accept = v["accept"].as_bool().unwrap_or(false);
                let (channel, peer_ip) = self.channel_snapshot();
                let mut handled = false;
                let mut wrong_channel = false;
                {
                    let mut offers = self.web_offers.lock().unwrap();
                    if let Some(o) = offers.get_mut(&id) {
                        if accept && !channel_allows_web(&channel) {
                            wrong_channel = true;
                        } else {
                            o.state = if accept { "accepted".into() } else { "rejected".into() };
                            handled = true;
                        }
                    }
                }
                if wrong_channel {
                    respond_json(&mut stream, "409 Conflict", &json!({"ok": false, "error": "当前页面未开放网页访客通道"}));
                    return;
                }
                if !handled {
                    if accept {
                        let offer = self.offers.lock().unwrap().iter()
                            .find(|o| o["id"].as_u64().unwrap_or(0) == id)
                            .cloned();
                        let addr = offer.as_ref().and_then(|o| o["addr"].as_str()).unwrap_or("");
                        if !channel_allows_native(&channel, &peer_ip, addr) {
                            respond_json(&mut stream, "409 Conflict", &json!({"ok": false, "error": "当前页面未开放附近的设备通道"}));
                            return;
                        }
                    }
                    self.offers.lock().unwrap().retain(|o| o["id"].as_u64().unwrap_or(0) != id);
                    self.engine.respond(id, accept);
                }
                respond_json(&mut stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/send") => {
                let host = query_param(query, "host").unwrap_or_default();
                let port: u16 = query_param(query, "port").and_then(|p| p.parse().ok()).unwrap_or(0);
                let name = query_param(query, "name").unwrap_or_else(|| "file.bin".into());
                let peer_name = query_param(query, "peer").unwrap_or_else(|| host.clone());
                if host.is_empty() || port == 0 {
                    respond_json(&mut stream, "400 Bad Request", &json!({"ok": false, "error": "host/port required"}));
                    return;
                }
                let (channel, peer_ip) = self.channel_snapshot();
                let allowed = match channel.as_str() {
                    "nearby" => true,
                    "fast" => !peer_ip.is_empty() && peer_ip == host,
                    _ => false,
                };
                if !allowed {
                    respond_json(&mut stream, "409 Conflict", &json!({"ok": false, "error": "当前页面的传输通道不允许向该设备发送"}));
                    return;
                }
                *self.last_share.lock().unwrap() = None;
                let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
                let mut limited = (&mut reader).take(content_length as u64);
                let result = self.engine.send_reader(&host, port, &mut limited, &name, content_length as u64);
                let v: Value = serde_json::from_str(&result).unwrap_or_else(|_| json!({"ok": false, "error": "send failed"}));
                let ok = v["ok"].as_bool().unwrap_or(false);
                self.record_history("sent", &sanitize_filename(&name), content_length as u64, &peer_name, ok, "app", v["error"].as_str().unwrap_or(""), "");
                respond_json(&mut stream, "200 OK", &v);
            }
            // Host (local UI) sends a file to a browser guest: upload streams into
            // the daemon's share dir; the guest must compare the 6-digit code and
            // accept before downloading it.
            ("POST", "/api/guest/share") => {
                let channel = self.channel.lock().unwrap().clone();
                if !channel_allows_web(&channel) {
                    respond_json(&mut stream, "409 Conflict", &json!({"ok": false, "error": "当前页面未开放网页访客通道"}));
                    return;
                }
                let guest_id = query_param(query, "guestId").unwrap_or_default();
                let name = sanitize_filename(&query_param(query, "name").unwrap_or_else(|| "file.bin".into()));
                let id = self.next_web_id.fetch_add(1, Ordering::SeqCst);
                let path = self.save_dir.join(format!("share-{}-{}.part", id, now_secs()));
                let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
                let written = save_body(&mut reader, content_length, &path);
                match written {
                    Ok(size) => {
                        let code = sas_code();
                        self.web_shares.lock().unwrap().insert(id, WebShare {
                            id, guest_id, name: name.clone(), size, code, state: "waiting".into(),
                            path: path.to_string_lossy().to_string(),
                        });
                        *self.last_share.lock().unwrap() = Some(id);
                        respond_json(&mut stream, "200 OK", &json!({"ok": true, "id": id}));
                    }
                    Err(e) => {
                        let _ = fs::remove_file(&path);
                        respond_json(&mut stream, "500 Internal Server Error", &json!({"ok": false, "error": e}));
                    }
                }
            }
            _ if path.starts_with("/api/guest/") => {
                self.handle_guest(method, path, query, content_length, &remote_ip, &mut reader, &mut stream);
            }
            _ => respond_json(&mut stream, "404 Not Found", &json!({"ok": false, "error": "not found"})),
        }
    }

    // ------------------------------------------------------------ guest API

    #[allow(clippy::too_many_arguments)]
    fn handle_guest(
        &self,
        method: &str,
        path: &str,
        query: &str,
        content_length: usize,
        remote_ip: &str,
        reader: &mut BufReader<TcpStream>,
        stream: &mut TcpStream,
    ) {
        match (method, path) {
            ("GET", "/api/guest/info") => {
                respond_json(stream, "200 OK", &json!({"host": self.engine.device_name()}));
            }
            ("POST", "/api/guest/presence") => {
                let Some(v) = read_json(reader, content_length) else {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                let id = clean_text(v["id"].as_str().unwrap_or(""), 64, "");
                if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "bad guest id"}));
                    return;
                }
                let name = clean_text(v["name"].as_str().unwrap_or(""), 32, "网页访客");
                {
                    // Prune stale guest entries on every heartbeat so a browser
                    // that refreshed many times never piles up duplicate cards.
                    let now = now_secs();
                    let mut guests = self.guests.lock().unwrap();
                    guests.retain(|_, g| now.saturating_sub(g.last_seen) <= GUEST_TTL_SECS);
                    guests.insert(id.clone(), Guest { id, name, last_seen: now });
                }
                respond_json(stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/guest/fast/command") => {
                // Tiny LAN signaling mailbox for the hotspot hand-off: a peer
                // POSTs a command here (text/plain JSON, no CORS preflight) and
                // this device's page picks it up from /api/state.fast.
                let Some(v) = read_json(reader, content_length) else {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                *self.fast.lock().unwrap() = Some(v);
                respond_json(stream, "200 OK", &json!({"ok": true}));
            }
            ("POST", "/api/guest/offer") => {
                let Some(v) = read_json(reader, content_length) else {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                let channel = self.channel.lock().unwrap().clone();
                if !channel_allows_web(&channel) {
                    respond_json(stream, "409 Conflict", &json!({"ok": false, "error": "主机当前未进入「网页访客」页面，已拒绝发送请求"}));
                    return;
                }
                let name = sanitize_filename(v["name"].as_str().unwrap_or("file.bin"));
                let size = v["size"].as_u64().unwrap_or(0);
                if size > 64 * 1024 * 1024 * 1024 {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "file too large"}));
                    return;
                }
                let from = clean_text(v["from"].as_str().unwrap_or(""), 32, "网页访客");
                let id = self.next_web_id.fetch_add(1, Ordering::SeqCst);
                let code = sas_code();
                let token = token_hex();
                {
                    let mut map = self.web_offers.lock().unwrap();
                    // Drop stale finished/rejected entries and bound pending ones.
                    map.retain(|_, o| o.state == "waiting" || o.state == "accepted" || o.state == "receiving");
                    if map.len() >= MAX_GUEST_OFFERS {
                        respond_json(stream, "429 Too Many Requests", &json!({"ok": false, "error": "too many pending offers"}));
                        return;
                    }
                    map.insert(id, WebOffer {
                        id, name, size, from, addr: remote_ip.to_string(), code: code.clone(), token: token.clone(), state: "waiting".into(), received: 0,
                    });
                }
                respond_json(stream, "200 OK", &json!({"id": id, "code": code, "token": token}));
            }
            ("GET", "/api/guest/status") => {
                let id: u64 = query_param(query, "id").and_then(|s| s.parse().ok()).unwrap_or(0);
                let token = query_param(query, "token").unwrap_or_default();
                let map = self.web_offers.lock().unwrap();
                match map.get(&id) {
                    Some(o) if o.token == token => respond_json(stream, "200 OK", &json!({"state": o.state, "error": o.state == "error"})),
                    _ => respond_json(stream, "404 Not Found", &json!({"state": "missing"})),
                }
            }
            ("POST", "/api/guest/upload") => {
                let id: u64 = query_param(query, "id").and_then(|s| s.parse().ok()).unwrap_or(0);
                let token = query_param(query, "token").unwrap_or_default();
                let offer = self.web_offers.lock().unwrap().get(&id).cloned();
                let Some(offer) = offer.filter(|o| o.token == token) else {
                    respond_json(stream, "403 Forbidden", &json!({"ok": false, "error": "invalid token"}));
                    return;
                };
                if offer.state != "accepted" && offer.state != "receiving" {
                    respond_json(stream, "409 Conflict", &json!({"ok": false, "error": "not accepted"}));
                    return;
                }
                if content_length as u64 != offer.size {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "size mismatch"}));
                    return;
                }
                {
                    if let Some(o) = self.web_offers.lock().unwrap().get_mut(&id) {
                        o.state = "receiving".into();
                    }
                }
                let safe = sanitize_filename(&offer.name);
                let path = self.save_dir.join(format!("web-{}-{}", id, safe));
                let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
                // Stream the browser upload while updating live progress; check
                // for the host's cancel flag between chunks.
                let write_result = (|| -> Result<u64, String> {
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
                    }
                    let f = File::create(&path).map_err(|e| format!("create: {e}"))?;
                    let mut w = BufWriter::with_capacity(1024 * 1024, f);
                    let mut limited = reader.take(content_length as u64);
                    let mut buf = vec![0u8; 256 * 1024];
                    let mut written = 0u64;
                    loop {
                        if self.web_offers.lock().unwrap().get(&id).map(|o| o.state == "cancelled").unwrap_or(false) {
                            return Err("cancelled".into());
                        }
                        let n = limited.read(&mut buf).map_err(|e| format!("read body: {e}"))?;
                        if n == 0 { break; }
                        w.write_all(&buf[..n]).map_err(|e| format!("write: {e}"))?;
                        written += n as u64;
                        if let Some(o) = self.web_offers.lock().unwrap().get_mut(&id) {
                            o.received = written;
                            o.state = "receiving".into();
                        }
                    }
                    w.flush().map_err(|e| format!("flush: {e}"))?;
                    if written != content_length as u64 { return Err("short body".into()); }
                    Ok(written)
                })();
                match write_result {
                    Ok(size) if size == offer.size => {
                        if let Some(o) = self.web_offers.lock().unwrap().get_mut(&id) {
                            o.state = "done".into();
                        }
                        let mut r = self.received.lock().unwrap();
                        r.insert(0, json!({"ok": true, "name": offer.name, "size": size, "path": path.to_string_lossy(), "from": offer.from, "web": true}));
                        r.truncate(20);
                        drop(r);
                        self.record_history("received", &offer.name, size, &offer.from, true, "web", "", &path.to_string_lossy());
                        respond_json(stream, "200 OK", &json!({"ok": true, "bytes": size}));
                    }
                    Ok(_) | Err(_) => {
                        let _ = fs::remove_file(&path);
                        {
                            if let Some(o) = self.web_offers.lock().unwrap().get_mut(&id) {
                                if o.state != "cancelled" {
                                    o.state = "error".into();
                                }
                            }
                        }
                        respond_json(stream, "500 Internal Server Error", &json!({"ok": false, "error": "upload failed"}));
                    }
                }
            }
            ("GET", "/api/guest/inbox") => {
                let guest_id = query_param(query, "guestId").unwrap_or_default();
                let offers: Vec<Value> = self
                    .web_shares
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|s| s.state == "waiting" && (s.guest_id == guest_id || s.guest_id.is_empty()))
                    .map(|s| json!({"id": s.id, "name": s.name, "size": s.size, "code": s.code, "state": s.state, "host": self.engine.device_name()}))
                    .collect();
                respond_json(stream, "200 OK", &json!({"offers": offers}));
            }
            ("POST", "/api/guest/accept-share") => {
                let Some(v) = read_json(reader, content_length) else {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                let id = v["id"].as_u64().unwrap_or(0);
                let mut map = self.web_shares.lock().unwrap();
                match map.get_mut(&id) {
                    Some(s) if s.state == "waiting" => {
                        s.state = "accepted".into();
                        respond_json(stream, "200 OK", &json!({"ok": true}));
                    }
                    Some(_) => respond_json(stream, "409 Conflict", &json!({"ok": false, "error": "not waiting"})),
                    None => respond_json(stream, "404 Not Found", &json!({"ok": false, "error": "no such share"})),
                }
            }
            ("POST", "/api/guest/reject-share") => {
                let Some(v) = read_json(reader, content_length) else {
                    respond_json(stream, "400 Bad Request", &json!({"ok": false, "error": "bad json"}));
                    return;
                };
                let id = v["id"].as_u64().unwrap_or(0);
                let removed = self.web_shares.lock().unwrap().remove(&id);
                if let Some(s) = removed {
                    let _ = fs::remove_file(&s.path);
                }
                respond_json(stream, "200 OK", &json!({"ok": true}));
            }
            ("GET", "/api/guest/download") => {
                let id: u64 = query_param(query, "id").and_then(|s| s.parse().ok()).unwrap_or(0);
                let share = self.web_shares.lock().unwrap().get(&id).cloned();
                let Some(share) = share.filter(|s| s.state == "accepted" || s.state == "done") else {
                    respond_json(stream, "404 Not Found", &json!({"ok": false, "error": "no such share"}));
                    return;
                };
                if send_file_download(stream, Path::new(&share.path), &share.name) {
                    if let Some(s) = self.web_shares.lock().unwrap().get_mut(&id) {
                        s.state = "done".into();
                    }
                    let guest_name = self.guests.lock().unwrap().get(&share.guest_id).map(|g| g.name.clone()).unwrap_or_else(|| "网页访客".into());
                    self.record_history("sent", &share.name, share.size, &guest_name, true, "web", "", &share.path);
                } else {
                    let _ = stream.write_all(b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            }
            _ => respond_json(stream, "404 Not Found", &json!({"ok": false, "error": "not found"})),
        }
    }
}

fn respond(stream: &mut TcpStream, status: &str, content_type: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn respond_json(stream: &mut TcpStream, status: &str, v: &Value) {
    respond(stream, status, "application/json; charset=utf-8", v.to_string().as_bytes());
}

fn read_json(reader: &mut BufReader<TcpStream>, len: usize) -> Option<Value> {
    if len > 16 * 1024 {
        return None;
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).ok()?;
    serde_json::from_slice(&buf).ok()
}

fn save_body(reader: &mut BufReader<TcpStream>, len: usize, path: &Path) -> Result<u64, String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
    }
    let f = File::create(path).map_err(|e| format!("create: {e}"))?;
    let mut w = BufWriter::with_capacity(1024 * 1024, f);
    let mut limited = reader.take(len as u64);
    let mut buf = vec![0u8; 256 * 1024];
    let mut written = 0u64;
    loop {
        let n = limited.read(&mut buf).map_err(|e| format!("read body: {e}"))?;
        if n == 0 {
            break;
        }
        w.write_all(&buf[..n]).map_err(|e| format!("write: {e}"))?;
        written += n as u64;
    }
    w.flush().map_err(|e| format!("flush: {e}"))?;
    if written != len as u64 {
        return Err("short body".into());
    }
    Ok(written)
}

fn send_file_download(stream: &mut TcpStream, path: &Path, name: &str) -> bool {
    let Ok(mut f) = File::open(path) else { return false; };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let safe_name: String = name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nContent-Disposition: attachment; filename=\"{safe_name}\"\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return false;
    }
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    let _ = stream.flush();
    true
}

fn mime_of(name: &str) -> &'static str {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "3gp" => "video/3gpp",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "txt" | "log" => "text/plain; charset=utf-8",
        "md" => "text/markdown; charset=utf-8",
        "json" => "application/json; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        "xml" => "application/xml; charset=utf-8",
        "html" | "htm" => "text/html; charset=utf-8",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "apk" => "application/vnd.android.package-archive",
        _ => "application/octet-stream",
    }
}

fn send_file_inline(stream: &mut TcpStream, path: &Path, name: &str, mime: &str) -> bool {
    let Ok(mut f) = File::open(path) else { return false; };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let safe_name: String = name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
    let ct = if mime.is_empty() { "application/octet-stream" } else { mime };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {len}\r\nContent-Disposition: inline; filename=\"{safe_name}\"\r\nCache-Control: private, max-age=60\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() {
        return false;
    }
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    return false;
                }
            }
            Err(_) => return false,
        }
    }
    let _ = stream.flush();
    true
}

fn query_param(query: &str, key: &str) -> Option<String> {
    for part in query.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            if k == key {
                return Some(url_decode(v));
            }
        }
    }
    None
}

fn url_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(v) => { out.push(v); i += 3; }
                    Err(_) => { out.push(bytes[i]); i += 1; }
                }
            }
            b'+' => { out.push(b' '); i += 1; }
            c => { out.push(c); i += 1; }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

// Keep IpAddr import used in all cfg variants.
#[allow(dead_code)]
fn _ip(_a: IpAddr) {}

#[cfg(test)]
mod channel_tests {
    use super::*;

    #[test]
    fn channel_native_rules_are_isolated() {
        assert!(channel_allows_native("nearby", "", "192.168.1.5"));
        assert!(!channel_allows_native("guest", "", "192.168.1.5"));
        assert!(!channel_allows_native("idle", "", "192.168.1.5"));
        assert!(channel_allows_native("fast", "192.168.43.1", "192.168.43.1"));
        assert!(!channel_allows_native("fast", "192.168.43.1", "192.168.1.8"));
        assert!(!channel_allows_native("fast", "", "192.168.43.1"));
    }

    #[test]
    fn channel_web_rules_are_isolated() {
        assert!(channel_allows_web("guest"));
        assert!(!channel_allows_web("nearby"));
        assert!(!channel_allows_web("fast"));
        assert!(!channel_allows_web("idle"));
    }
}
