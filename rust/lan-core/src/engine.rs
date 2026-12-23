//! Native fast-transfer engine: direct encrypted TCP between two devices on
//! the same LAN, with its own UDP discovery.
//!
//! Public API (also used by tests and the JNI bridge):
//!   Engine::new(name, save_dir, tcp_port)  → Arc<Engine>
//!   engine.start()                         → binds TCP listener + UDP discovery
//!   engine.next_event(timeout_ms)          → JSON event ("offer" / "received")
//!   engine.respond(id, accept)             → answer a pending offer
//!   engine.send_file_fd(host, port, fd, name, size) → blocking, returns JSON
//!   engine.get_progress()                  → JSON progress of the last send
//!   engine.discover(timeout_ms)            → JSON array of discovered peers
//!   engine.shutdown()

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use x25519_dalek::PublicKey;

use crate::crypto::{derive_session_keys, ephemeral_keypair, format_sas, DirectionCipher};
use crate::wire::{
    build_handshake, parse_handshake, read_frame, write_frame, CHUNK_SIZE, HANDSHAKE_LEN,
};

pub const DEFAULT_TCP_PORT: u16 = 47900;
pub const DISCOVERY_UDP_PORT: u16 = 45682;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const DECISION_TIMEOUT: Duration = Duration::from_secs(180);
const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024 * 1024; // 64 GiB sanity bound

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Make an offered file name safe to use as a local file name.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut out: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    out = out.trim().trim_matches('.').to_string();
    if out.is_empty() {
        out = "file.bin".into();
    }
    if out.chars().count() > 180 {
        out = out.chars().take(180).collect();
    }
    out
}

fn unique_destination(dir: &PathBuf, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let path = std::path::Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|s| s.to_str());
    let mut i = 1u32;
    loop {
        let new_name = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let c = dir.join(new_name);
        if !c.exists() {
            return c;
        }
        i += 1;
    }
}

fn clean_text(raw: &str, max_chars: usize, fallback: &str) -> String {
    let s: String = raw.chars().filter(|c| !c.is_control()).take(max_chars).collect();
    let s = s.trim().to_string();
    if s.is_empty() {
        fallback.to_string()
    } else {
        s
    }
}

type Decision = Arc<(Mutex<Option<bool>>, Condvar)>;

pub struct Engine {
    device_name: String,
    save_dir: PathBuf,
    tcp_port: u16,
    instance_id: String,
    events: Mutex<VecDeque<Value>>,
    events_cv: Condvar,
    pending: Mutex<HashMap<u64, Decision>>,
    progress: Mutex<Value>,
    cancel: AtomicBool,
    score: AtomicU64,
    active_stream: Mutex<Option<TcpStream>>,
    fast_ready: AtomicBool,
    peers: Mutex<HashMap<String, Value>>,
    udp: Mutex<Option<Arc<UdpSocket>>>,
    running: AtomicBool,
    next_id: AtomicU64,
    bound_port: AtomicU64,
    discovery_generation: AtomicU64,
    discovery_rebind_lock: Mutex<()>,
}

impl Engine {
    pub fn new(device_name: &str, save_dir: PathBuf, tcp_port: u16) -> Arc<Self> {
        Arc::new(Engine {
            device_name: clean_text(device_name, 64, "lan-projects 设备"),
            save_dir,
            tcp_port,
            instance_id: format!("{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>()),
            events: Mutex::new(VecDeque::new()),
            events_cv: Condvar::new(),
            pending: Mutex::new(HashMap::new()),
        progress: Mutex::new(json!({"state": "idle"})),
        cancel: AtomicBool::new(false),
        score: AtomicU64::new(0),
        active_stream: Mutex::new(None),
        fast_ready: AtomicBool::new(false),
            peers: Mutex::new(HashMap::new()),
            udp: Mutex::new(None),
            running: AtomicBool::new(false),
            next_id: AtomicU64::new(0),
            bound_port: AtomicU64::new(tcp_port as u64),
            discovery_generation: AtomicU64::new(0),
            discovery_rebind_lock: Mutex::new(()),
        })
    }

    /// The TCP port the listener actually bound (useful when port 0 was requested).
    pub fn bound_port(&self) -> u16 {
        self.bound_port.load(Ordering::SeqCst) as u16
    }

    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Start the TCP listener + UDP discovery threads.
    pub fn start(self: &Arc<Self>) -> Result<(), String> {
        if self.running.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        // The previous daemon may still be shutting down when the app is
        // reopened quickly; retry EADDRINUSE for a short while instead of
        // failing immediately.
        let listener = {
            let mut last_err = String::new();
            let mut bound = None;
            for attempt in 0..40 {
                match TcpListener::bind(("0.0.0.0", self.tcp_port)) {
                    Ok(l) => { bound = Some(l); break; }
                    Err(e) => {
                        last_err = format!("bind tcp {}: {e}", self.tcp_port);
                        if e.kind() != std::io::ErrorKind::AddrInUse || attempt == 39 {
                            break;
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                }
            }
            bound.ok_or(last_err)?
        };
        let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(self.tcp_port);
        self.bound_port.store(actual_port as u64, Ordering::SeqCst);
        listener
            .set_nonblocking(true)
            .map_err(|e| format!("listener nonblocking: {e}"))?;

        {
            let engine = Arc::clone(self);
            thread::Builder::new()
                .name("lan-fast-accept".into())
                .spawn(move || {
                    while engine.running.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((stream, peer)) => {
                                let e = Arc::clone(&engine);
                                let _ = thread::Builder::new()
                                    .name("lan-fast-conn".into())
                                    .spawn(move || e.handle_connection(stream, peer));
                            }
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(25));
                            }
                            Err(_) => thread::sleep(Duration::from_millis(50)),
                        }
                    }
                    log_line("accept loop stopped");
                })
                .map_err(|e| format!("spawn accept thread: {e}"))?;
        }

        // UDP discovery is best-effort: another process/app may already own the
        // port, in which case sending still works (we just won't hear probes).
        match UdpSocket::bind(("0.0.0.0", DISCOVERY_UDP_PORT)) {
            Ok(sock) => {
                let generation = self.discovery_generation.load(Ordering::SeqCst);
                if let Err(e) = self.start_discovery_loop(sock, generation) {
                    log_line(&format!("UDP discovery start failed: {e}"));
                }
            }
            Err(e) => log_line(&format!("UDP discovery bind failed: {e}")),
        }
        Ok(())
    }

    fn start_discovery_loop(self: &Arc<Self>, sock: UdpSocket, generation: u64) -> Result<(), String> {
        let _ = sock.set_broadcast(true);
        let _ = sock.set_read_timeout(Some(Duration::from_millis(150)));
        let sock = Arc::new(sock);
        *self.udp.lock().unwrap() = Some(Arc::clone(&sock));
        let engine = Arc::clone(self);
        thread::Builder::new()
            .name("lan-fast-discovery".into())
            .spawn(move || {
                let mut buf = [0u8; 2048];
                while engine.running.load(Ordering::SeqCst)
                    && engine.discovery_generation.load(Ordering::SeqCst) == generation
                {
                    match sock.recv_from(&mut buf) {
                        Ok((n, addr)) => engine.handle_udp(&buf[..n], addr, &sock),
                        Err(_) => continue,
                    }
                }
                log_line("discovery loop stopped");
            })
            .map(|_| ())
            .map_err(|e| format!("spawn discovery thread: {e}"))
    }

    /// Recreate the UDP discovery socket so it picks up the process's current
    /// network. Android binds the process to the requested local-only hotspot
    /// after `onAvailable`; sockets created earlier keep using the old network.
    pub fn rebind_discovery(self: &Arc<Self>) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        let _rebind_guard = self.discovery_rebind_lock.lock().unwrap();
        let generation = self.discovery_generation.fetch_add(1, Ordering::SeqCst) + 1;
        let old = self.udp.lock().unwrap().take();
        drop(old);
        // The old discovery loop notices the generation change after its short
        // read timeout and drops its Arc<UdpSocket>. Retry binding meanwhile.
        for attempt in 0..80 {
            match UdpSocket::bind(("0.0.0.0", DISCOVERY_UDP_PORT)) {
                Ok(sock) => {
                    if let Err(e) = self.start_discovery_loop(sock, generation) {
                        log_line(&format!("UDP discovery restart failed: {e}"));
                    }
                    return;
                }
                Err(e) => {
                    if attempt == 79 {
                        log_line(&format!("UDP discovery rebind failed: {e}"));
                    } else {
                        thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        }
    }

    pub fn shutdown(&self) {
        self.running.store(false, Ordering::SeqCst);
        // Wake connection threads blocked on a pending user decision.
        let lock = self.pending.lock().unwrap();
        for d in lock.values() {
            let (m, cv) = &**d;
            *m.lock().unwrap() = Some(false);
            cv.notify_all();
        }
    }

    fn push_event(&self, v: Value) {
        self.events.lock().unwrap().push_back(v);
        self.events_cv.notify_all();
    }

    /// Blocking pop of the next event; None on timeout.
    pub fn next_event(&self, timeout_ms: u64) -> Option<String> {
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        let mut q = self.events.lock().unwrap();
        loop {
            if let Some(v) = q.pop_front() {
                return Some(v.to_string());
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = self.events_cv.wait_timeout(q, deadline - now).unwrap();
            q = guard;
        }
    }

    /// Answer a pending incoming offer (called from Java when the user taps 接受/拒绝).
    pub fn respond(&self, id: u64, accept: bool) {
        let decision = self.pending.lock().unwrap().get(&id).cloned();
        if let Some(d) = decision {
            let (m, cv) = &*d;
            *m.lock().unwrap() = Some(accept);
            cv.notify_all();
        }
    }

    fn set_progress(&self, v: Value) {
        *self.progress.lock().unwrap() = v;
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        // Interrupt any blocking handshake / frame read or write immediately.
        if let Some(s) = self.active_stream.lock().unwrap().as_ref() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    pub fn set_score(&self, score: u64) {
        self.score.store(score, Ordering::Relaxed);
    }

    pub fn score(&self) -> u64 {
        self.score.load(Ordering::Relaxed)
    }

    pub fn set_fast_ready(&self, on: bool) {
        self.fast_ready.store(on, Ordering::Relaxed);
    }

    pub fn fast_ready(&self) -> bool {
        self.fast_ready.load(Ordering::Relaxed)
    }

    pub fn get_progress(&self) -> String {
        self.progress.lock().unwrap().to_string()
    }

    // ------------------------------------------------------------------ receiver

    fn handle_connection(self: Arc<Self>, mut stream: TcpStream, peer: SocketAddr) {
        // Accepted sockets can inherit non-blocking mode (notably on Windows);
        // switch back to blocking before using read timeouts.
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

        let mut hs = [0u8; HANDSHAKE_LEN];
        if stream.read_exact(&mut hs).is_err() {
            return;
        }
        let peer_pk = match parse_handshake(&hs) {
            Ok(pk) => pk,
            Err(e) => {
                log_line(&format!("handshake rejected from {peer}: {e}"));
                return;
            }
        };
        let (sk, pk) = ephemeral_keypair();
        if stream.write_all(&build_handshake(pk.as_bytes())).is_err() || stream.flush().is_err() {
            return;
        }
        let shared = sk.diffie_hellman(&PublicKey::from(peer_pk)).to_bytes();
        let keys = derive_session_keys(&shared);
        let mut c2s = DirectionCipher::new(&keys.c2s);
        let mut s2c = DirectionCipher::new(&keys.s2c);

        let _ = stream.set_read_timeout(Some(DECISION_TIMEOUT));
        let offer_pt = match read_frame(&mut stream, &mut c2s) {
            Ok(v) => v,
            Err(e) => {
                log_line(&format!("offer read failed from {peer}: {e}"));
                return;
            }
        };
        let offer: Value = match serde_json::from_slice(&offer_pt) {
            Ok(v) => v,
            Err(_) => return,
        };
        if offer["type"] != "offer" {
            return;
        }
        let name = sanitize_filename(offer["name"].as_str().unwrap_or("file.bin"));
        let size = offer["size"].as_u64().unwrap_or(0);
        if size > MAX_FILE_SIZE {
            return;
        }
        let from = clean_text(offer["from"].as_str().unwrap_or(""), 64, "对方设备");

        let id = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let sas_display = format_sas(&keys.sas);
        self.push_event(json!({
            "type": "offer", "id": id, "from": from.clone(), "name": name, "size": size,
            "sas": keys.sas, "sasDisplay": sas_display, "addr": peer.ip().to_string()
        }));

        let decision: Decision = Arc::new((Mutex::new(None::<bool>), Condvar::new()));
        self.pending.lock().unwrap().insert(id, Arc::clone(&decision));
        let accepted = {
            let (m, cv) = &*decision;
            let mut guard = m.lock().unwrap();
            let deadline = Instant::now() + DECISION_TIMEOUT;
            loop {
                if let Some(v) = *guard {
                    break v;
                }
                let now = Instant::now();
                if now >= deadline {
                    break false;
                }
                let (g, res) = cv.wait_timeout(guard, deadline - now).unwrap();
                guard = g;
                if res.timed_out() && guard.is_none() {
                    break false;
                }
            }
        };
        self.pending.lock().unwrap().remove(&id);

        if !accepted {
            let _ = write_frame(&mut stream, &mut s2c, br#"{"type":"reject","reason":"declined"}"#);
            let _ = stream.flush();
            return;
        }
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        if write_frame(&mut stream, &mut s2c, br#"{"type":"accept"}"#).is_err() || stream.flush().is_err() {
            return;
        }
        self.set_progress(json!({
            "state": "receiving", "id": id, "name": name.clone(), "total": size, "sent": 0u64,
            "from": from.clone()
        }));
        self.cancel.store(false, Ordering::SeqCst);
        *self.active_stream.lock().unwrap() = stream.try_clone().ok();

        let tmp_path = self
            .save_dir
            .join(format!("recv-{}-{}.part", std::process::id(), id));
        let result = (|| -> Result<(), String> {
            fs::create_dir_all(&self.save_dir).map_err(|e| format!("create save dir: {e}"))?;
            let f = File::create(&tmp_path).map_err(|e| format!("create file: {e}"))?;
            let mut writer = BufWriter::with_capacity(4 * 1024 * 1024, f);
            let mut received: u64 = 0;
            let mut expected_seq: u64 = 0;
            while received < size {
                if self.cancel.load(Ordering::SeqCst) {
                    return Err("已取消".into());
                }
                let pt = match read_frame(&mut stream, &mut c2s) {
                    Ok(v) => v,
                    Err(e) => {
                        if self.cancel.load(Ordering::SeqCst) { return Err("已取消".into()); }
                        return Err(e);
                    }
                };
                if pt.len() < 8 {
                    return Err("short data frame".into());
                }
                let seq = u64::from_be_bytes(pt[..8].try_into().unwrap());
                if seq != expected_seq {
                    return Err(format!("sequence mismatch: expected {expected_seq}, got {seq}"));
                }
                expected_seq += 1;
                let data = &pt[8..];
                if received + data.len() as u64 > size {
                    return Err("more data than declared size".into());
                }
                writer.write_all(data).map_err(|e| format!("write file: {e}"))?;
                received += data.len() as u64;
                self.set_progress(json!({
                    "state": "receiving", "id": id, "name": name.clone(), "total": size, "sent": received,
                    "from": from.clone()
                }));
            }
            writer.flush().map_err(|e| format!("flush file: {e}"))?;
            Ok(())
        })();

        match result {
            Ok(()) => {
                // Give the received file its real original name (with a numeric
                // suffix if a file with that name already exists) instead of
                // leaving it as recv-<pid>-<id>.part — so it can be previewed and
                // opened by other apps with the correct name / extension.
                let final_path = unique_destination(&self.save_dir, &name);
                let stored_path = match fs::rename(&tmp_path, &final_path) {
                    Ok(()) => final_path,
                    Err(_) => tmp_path.clone(),
                };
                let _ = write_frame(&mut stream, &mut s2c, br#"{"type":"done","ok":true}"#);
                let _ = stream.flush();
                self.set_progress(json!({
                    "state": "received", "id": id, "name": name.clone(), "total": size, "sent": size,
                    "from": from.clone()
                }));
                self.push_event(json!({
                    "type": "received", "id": id, "ok": true, "name": name,
                    "path": stored_path.to_string_lossy(), "size": size, "from": from
                }));
            }
            Err(e) => {
                let _ = fs::remove_file(&tmp_path);
                self.set_progress(json!({
                    "state": "error", "id": id, "name": name.clone(), "error": e.clone(), "from": from.clone()
                }));
                let msg = serde_json::to_vec(&json!({"type": "done", "ok": false, "error": e})).unwrap_or_default();
                let _ = write_frame(&mut stream, &mut s2c, &msg);
                let _ = stream.flush();
                self.push_event(json!({"type": "received", "id": id, "ok": false, "error": e, "name": name, "from": from}));
            }
        }
        *self.active_stream.lock().unwrap() = None;
    }

    // ------------------------------------------------------------------ sender

    /// Send a file from an open file descriptor (Android SAF fd) to a peer.
    /// Takes ownership of `fd` (closes it when done). Returns JSON:
    ///   {"ok":true,"bytes":N} or {"ok":false,"error":"..."}
    pub fn send_file_fd(&self, host: &str, port: u16, fd: i32, name: &str, size: u64) -> String {
        #[cfg(unix)]
        let file = {
            use std::os::unix::io::FromRawFd;
            // SAFETY: JNI caller detaches the fd from ParcelFileDescriptor and
            // hands ownership to us; from_raw_fd closes it on drop.
            unsafe { File::from_raw_fd(fd) }
        };
        #[cfg(not(unix))]
        let file = {
            let _ = fd;
            return json!({"ok": false, "error": "file descriptors are only supported on unix"}).to_string();
        };
        self.send_file(host, port, file, name, size)
    }

    /// Send a local path (used by host tests / CLI). Returns JSON result.
    pub fn send_path(&self, host: &str, port: u16, path: &str, name: &str, size: u64) -> String {
        match File::open(path) {
            Ok(f) => self.send_file(host, port, f, name, size),
            Err(e) => json!({"ok": false, "error": format!("open {path}: {e}")}).to_string(),
        }
    }

    pub fn send_file(&self, host: &str, port: u16, file: File, name: &str, size: u64) -> String {
        let mut file = file;
        self.send_reader(host, port, &mut file, name, size)
    }

    /// Send from any `Read` source of known length (used by the HTTP daemon:
    /// the browser's raw upload body is streamed straight into an encrypted
    /// TCP connection without buffering the whole file).
    pub fn send_reader<R: Read>(
        &self,
        host: &str,
        port: u16,
        reader: &mut R,
        name: &str,
        size: u64,
    ) -> String {
        let pid = self.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let safe_name = sanitize_filename(name);
        let result = self.send_file_inner(host, port, reader, &safe_name, size, pid);
        *self.active_stream.lock().unwrap() = None;
        match result {
            Ok(()) => json!({"ok": true, "bytes": size}).to_string(),
            Err(e) => json!({"ok": false, "error": e}).to_string(),
        }
    }

    fn send_file_inner<R: Read>(
        &self,
        host: &str,
        port: u16,
        reader: &mut R,
        name: &str,
        size: u64,
        pid: u64,
    ) -> Result<(), String> {
        let fail = |e: String| -> Result<(), String> {
            let mut p = json!({"id": pid, "state": "error", "error": e, "name": name, "total": size});
            if let Some(sas) = self.progress.lock().unwrap().get("sas").cloned() {
                p["sas"] = sas;
            }
            self.set_progress(p);
            Err(e)
        };
        self.set_progress(json!({"id": pid, "state": "connecting", "sent": 0u64, "total": size, "name": name}));
        self.cancel.store(false, Ordering::SeqCst);

        let ip: IpAddr = match host.trim().parse() {
            Ok(ip) => ip,
            Err(_) => {
                let p = self.progress.lock().unwrap().clone();
                let _ = p;
                return fail(format!("invalid host address: {host}"));
            }
        };
        let mut stream = match TcpStream::connect_timeout(&SocketAddr::new(ip, port), Duration::from_secs(6)) {
            Ok(s) => s,
            Err(e) => return fail(format!("connect {host}:{port} failed: {e}")),
        };
        *self.active_stream.lock().unwrap() = stream.try_clone().ok();
        if self.cancel.load(Ordering::SeqCst) {
            return fail("已取消".into());
        }
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));

        let (sk, pk) = ephemeral_keypair();
        if let Err(e) = stream.write_all(&build_handshake(pk.as_bytes())).and_then(|_| stream.flush()) {
            return fail(format!("handshake write: {e}"));
        }
        let mut hs = [0u8; HANDSHAKE_LEN];
        if let Err(e) = stream.read_exact(&mut hs) {
            return fail(format!("handshake read: {e}"));
        }
        let peer_pk = match parse_handshake(&hs) {
            Ok(pk) => pk,
            Err(e) => return fail(format!("peer handshake: {e}")),
        };
        let shared = sk.diffie_hellman(&PublicKey::from(peer_pk)).to_bytes();
        let keys = derive_session_keys(&shared);
        let mut c2s = DirectionCipher::new(&keys.c2s);
        let mut s2c = DirectionCipher::new(&keys.s2c);
        let sas = keys.sas.clone();
        let sas_display = format_sas(&sas);

        self.set_progress(json!({
            "id": pid, "state": "waiting", "sent": 0u64, "total": size, "name": name,
            "sas": sas, "sasDisplay": sas_display
        }));
        let offer = json!({"type": "offer", "name": name, "size": size, "from": self.device_name});
        let offer_bytes = serde_json::to_vec(&offer).map_err(|e| e.to_string())?;
        if let Err(e) = write_frame(&mut stream, &mut c2s, &offer_bytes) {
            return fail(e);
        }
        let resp_pt = match read_frame(&mut stream, &mut s2c) {
            Ok(v) => v,
            Err(e) => return fail(if self.cancel.load(Ordering::SeqCst) { "已取消".into() } else { format!("waiting for response: {e}") }),
        };
        if self.cancel.load(Ordering::SeqCst) {
            return fail("已取消".into());
        }
        let resp: Value = serde_json::from_slice(&resp_pt).map_err(|e| e.to_string())?;
        if resp["type"] != "accept" {
            let reason = resp["reason"].as_str().unwrap_or("rejected");
            return fail(if reason == "declined" { "对方拒绝接收".into() } else { reason.to_string() });
        }
        // Data phase: allow slower receivers (flow control is the TCP window).
        let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));

        let mut sent: u64 = 0;
        let mut seq: u64 = 0;
        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut writer = BufWriter::with_capacity(1024 * 1024, stream);
        while sent < size {
            if self.cancel.load(Ordering::SeqCst) {
                return fail("已取消".into());
            }
            let to_read = std::cmp::min(CHUNK_SIZE as u64, size - sent) as usize;
            if let Err(e) = reader.read_exact(&mut buf[..to_read]) {
                return fail(format!("read source file at {sent}: {e}"));
            }
            let mut pt = Vec::with_capacity(8 + to_read);
            pt.extend_from_slice(&seq.to_be_bytes());
            pt.extend_from_slice(&buf[..to_read]);
            if let Err(e) = write_frame(&mut writer, &mut c2s, &pt) {
                return fail(e);
            }
            sent += to_read as u64;
            seq += 1;
            self.set_progress(json!({
                "id": pid, "state": "sending", "sent": sent, "total": size, "name": name,
                "sas": sas, "sasDisplay": sas_display
            }));
        }
        if let Err(e) = writer.flush() {
            return fail(format!("flush send buffer: {e}"));
        }
        let mut stream = match writer.into_inner() {
            Ok(s) => s,
            Err(e) => return fail(format!("finish send stream: {e}")),
        };
        let done_pt = match read_frame(&mut stream, &mut s2c) {
            Ok(v) => v,
            Err(e) => return fail(format!("waiting for receiver confirmation: {e}")),
        };
        let done: Value = serde_json::from_slice(&done_pt).map_err(|e| e.to_string())?;
        if done["ok"] == true {
            self.set_progress(json!({
                "id": pid, "state": "done", "sent": size, "total": size, "name": name,
                "sas": sas, "sasDisplay": sas_display
            }));
            Ok(())
        } else {
            fail(done["error"].as_str().unwrap_or("接收方保存失败").to_string())
        }
    }

    // ---------------------------------------------------------------- discovery

    fn broadcast_targets() -> Vec<Ipv4Addr> {
        let mut targets = vec![Ipv4Addr::new(255, 255, 255, 255)];
        if let Ok(ifs) = if_addrs::get_if_addrs() {
            for iface in ifs {
                if iface.is_loopback() {
                    continue;
                }
                if let if_addrs::IfAddr::V4(v4) = &iface.addr {
                    if let Some(b) = v4.broadcast {
                        if !targets.contains(&b) {
                            targets.push(b);
                        }
                    }
                }
            }
        }
        targets
    }

    fn handle_udp(&self, data: &[u8], addr: SocketAddr, sock: &UdpSocket) {
        let v: Value = match serde_json::from_slice(data) {
            Ok(v) => v,
            Err(_) => return,
        };
        if v["app"] != "lan-fast" || v["v"] != 1 {
            return;
        }
        match v["t"].as_str().unwrap_or("") {
            "lp-probe" => {
                let nonce = v["nonce"].as_str().unwrap_or("");
                if nonce.is_empty() || nonce.len() > 64 {
                    return;
                }
                let reply = json!({
                    "t": "lp-announce", "v": 1, "app": "lan-fast", "nonce": nonce,
            "name": self.device_name, "port": self.bound_port(), "id": self.instance_id,
            "score": self.score.load(Ordering::Relaxed),
            "fast": self.fast_ready.load(Ordering::Relaxed)
                })
                .to_string();
                let _ = sock.send_to(reply.as_bytes(), addr);
            }
            "lp-announce" => {
                if v["id"].as_str().unwrap_or("") == self.instance_id {
                    return;
                }
                let port = v["port"].as_u64().unwrap_or(DEFAULT_TCP_PORT as u64) as u16;
                if port == 0 {
                    return;
                }
                let host = addr.ip().to_string();
                let name = clean_text(v["name"].as_str().unwrap_or(""), 64, "lan-projects 设备");
                // Dedupe by the engine's stable instance id: one device that is
                // reachable through several interfaces / IPs (WiFi + hotspot,
                // dual-band, multiple NICs) must appear only ONCE in the peer
                // list. The latest announced address wins.
                let id = v["id"].as_str().unwrap_or("");
                let key = if id.is_empty() { format!("{host}:{port}") } else { id.to_string() };
                let mut peers = self.peers.lock().unwrap();
                // The same physical device can restart with a new instance id
                // while its old entry is still fresh (e.g. quick app restart or
                // rapid page refresh): drop old entries at the same host:port
                // so it never shows up twice.
                peers.retain(|k, p| {
                    k == &key
                        || p["host"].as_str() != Some(host.as_str())
                        || p["port"].as_u64() != Some(port as u64)
                });
                peers.insert(key, json!({
                    "name": name, "host": host, "port": port, "lastSeen": now_secs(), "id": id,
                    "score": v["score"].as_u64().unwrap_or(0),
                    "fast": v["fast"].as_bool().unwrap_or(false)
                }));
            }
            _ => {}
        }
    }

    /// Broadcast a discovery probe once (non-blocking).
    pub fn send_probe(&self) {
        let sock = self.udp.lock().unwrap().clone();
        let Some(sock) = sock else {
            return;
        };
        let nonce = format!("{:016x}", rand::random::<u64>());
        let probe = json!({"t": "lp-probe", "v": 1, "app": "lan-fast", "nonce": nonce}).to_string();
        for target in Self::broadcast_targets() {
            let _ = sock.send_to(probe.as_bytes(), SocketAddr::from((target, DISCOVERY_UDP_PORT)));
        }
    }

    /// JSON array of peers seen in the last ~20 s: `{name, host, port}`.
    pub fn peers_snapshot(&self) -> String {
        let now = now_secs();
        let peers = self.peers.lock().unwrap();
        let mut list: Vec<Value> = peers
            .values()
            .filter(|p| now.saturating_sub(p["lastSeen"].as_u64().unwrap_or(0)) <= 20)
            .cloned()
            .collect();
        drop(peers);
        list.sort_by(|a, b| a["name"].as_str().unwrap_or("").cmp(b["name"].as_str().unwrap_or("")));
        serde_json::to_string(&list).unwrap_or_else(|_| "[]".into())
    }

    /// Broadcast a probe, collect announces for `timeout_ms`, return JSON array
    /// of `{name, host, port}`.
    pub fn discover(&self, timeout_ms: u64) -> String {
        self.send_probe();
        thread::sleep(Duration::from_millis(timeout_ms));
        self.peers_snapshot()
    }

    /// Quick in-memory native AES-256-GCM throughput measurement (MB/s).
    pub fn benchmark(&self) -> String {
        let key = [7u8; 32];
        let mut c = DirectionCipher::new(&key);
        let chunk = vec![0x5au8; 1024 * 1024];
        let start = Instant::now();
        let mut total = 0usize;
        let mut ciphertexts = Vec::with_capacity(32);
        while start.elapsed() < Duration::from_millis(600) && total < 512 * 1024 * 1024 {
            ciphertexts.push(c.seal(&chunk));
            total += chunk.len();
        }
        let elapsed = start.elapsed().as_secs_f64().max(1e-9);
        let enc_mbps = (total as f64 / 1_048_576.0) / elapsed;
        json!({"aes_gcm_encrypt_mbps": enc_mbps.round(), "frames": ciphertexts.len()}).to_string()
    }
}

fn log_line(msg: &str) {
    // eprintln is harmless on Android (goes to logcat under the app tag on
    // debug builds) and visible in host tests.
    eprintln!("[lan-core] {msg}");
}
