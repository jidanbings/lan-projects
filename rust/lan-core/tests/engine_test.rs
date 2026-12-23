use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use lan_core::crypto::{derive_session_keys, DirectionCipher};
use lan_core::engine::{sanitize_filename, Engine};
use serde_json::Value;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lan-core-{}-{}-{}", tag, std::process::id(), rand::random::<u32>()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_file(dir: &PathBuf, size: usize) -> (String, Vec<u8>) {
    let mut data = vec![0u8; size];
    for (i, b) in data.iter_mut().enumerate() {
        *b = ((i * 37 + (i >> 11) * 13 + 5) & 0xff) as u8;
    }
    let path = dir.join("source.bin");
    fs::write(&path, &data).unwrap();
    (path.to_string_lossy().to_string(), data)
}

#[test]
fn sanitize_rejects_traversal_and_separators() {
    let s = sanitize_filename("../../etc/passwd");
    assert!(!s.contains('/') && !s.contains('\\') && s == "passwd", "{s}");
    let s = sanitize_filename("C:\\Windows\\evil:name?.txt");
    assert!(!s.contains(':') && !s.contains('?') && !s.contains('\\'), "{s}");
    assert_eq!(sanitize_filename(""), "file.bin");
    assert_eq!(sanitize_filename("..."), "file.bin");
    let long = "a".repeat(500);
    assert_eq!(sanitize_filename(&long).chars().count(), 180);
    assert_eq!(sanitize_filename("报告 2026.pdf"), "报告 2026.pdf");
}

#[test]
fn discovery_socket_can_be_rebound() {
    let dir = temp_dir("discovery-rebind");
    let engine = Engine::new("RebindTest", dir.clone(), 0);
    engine.start().expect("engine start");
    engine.rebind_discovery();
    engine.rebind_discovery();
    let _ = engine.discover(80);
    engine.shutdown();
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn crypto_directional_keys_and_nonce_replay_rejected() {
    let shared = [42u8; 32];
    let a = derive_session_keys(&shared);
    let b = derive_session_keys(&shared);
    assert_eq!(a.c2s, b.c2s);
    assert_eq!(a.s2c, b.s2c);
    assert_ne!(a.c2s, a.s2c);
    assert_eq!(a.sas.len(), 6);
    assert!(a.sas.chars().all(|c| c.is_ascii_digit()));
    assert_eq!(a.sas, b.sas);

    let mut sender = DirectionCipher::new(&a.c2s);
    let mut receiver = DirectionCipher::new(&b.c2s);
    let f1 = sender.seal(b"hello");
    let f2 = sender.seal(b"world");
    assert_eq!(receiver.open(&f1).unwrap(), b"hello");
    // Replaying the first frame after the counter moved on must fail.
    assert!(receiver.open(&f1).is_err());
    assert_eq!(receiver.open(&f2).unwrap(), b"world");
    // Tampering the ciphertext must fail authentication.
    let mut bad = sender.seal(b"secret payload");
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert!(receiver.open(&bad).is_err());
    // Wrong direction key must fail.
    let mut other = DirectionCipher::new(&a.s2c);
    assert!(other.open(&f1).is_err());
}

#[test]
fn direct_loopback_transfer_roundtrip() {
    let src_dir = temp_dir("src");
    let save_dir = temp_dir("save");
    let size = 8 * 1024 * 1024 + 1234;
    let (path, data) = make_file(&src_dir, size);

    let receiver = Engine::new("接收手机 Receiver", save_dir.clone(), 0);
    receiver.start().expect("engine start");
    let port = receiver.bound_port();
    assert_ne!(port, 0);

    let sender_engine = Arc::clone(&receiver);
    let send_path = path.clone();
    let handle = thread::spawn(move || sender_engine.send_path("127.0.0.1", port, &send_path, "传输 测试.bin", size as u64));

    let mut offer: Option<Value> = None;
    let mut received: Option<Value> = None;
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline && received.is_none() {
        let Some(ev) = receiver.next_event(250) else { continue };
        let v: Value = serde_json::from_str(&ev).unwrap();
        match v["type"].as_str().unwrap_or("") {
            "offer" => {
                assert_eq!(v["name"], "传输 测试.bin");
                assert_eq!(v["size"], size as u64);
                assert_eq!(v["from"], "接收手机 Receiver");
                let sas = v["sas"].as_str().unwrap();
                assert_eq!(sas.len(), 6);
                assert_eq!(v["sasDisplay"], format!("{} {}", &sas[..3], &sas[3..]));
                let id = v["id"].as_u64().unwrap();
                offer = Some(v);
                // Accept from another thread to simulate the UI dialog.
                let e = Arc::clone(&receiver);
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(50));
                    e.respond(id, true);
                });
            }
            "received" => received = Some(v),
            _ => {}
        }
    }
    let offer = offer.expect("offer event");
    let received = received.expect("received event");
    assert_eq!(received["ok"], true, "{received}");
    assert_eq!(received["name"], "传输 测试.bin");
    assert_eq!(received["size"], size as u64);
    let saved_path = PathBuf::from(received["path"].as_str().unwrap());
    let saved = fs::read(&saved_path).expect("saved file exists");
    assert_eq!(saved.len(), data.len());
    assert!(saved == data, "received bytes differ");

    let result: Value = serde_json::from_str(&handle.join().unwrap()).unwrap();
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(result["bytes"], size as u64);

    // The SAS shown to the sender (progress) must match the receiver's offer.
    let progress: Value = serde_json::from_str(&receiver.get_progress()).unwrap();
    assert_eq!(progress["state"], "done");
    assert_eq!(progress["sas"], offer["sas"]);
    assert_eq!(progress["sent"], size as u64);
    assert_eq!(progress["total"], size as u64);

    // Saved path stays inside the configured save dir (no traversal).
    assert!(saved_path.starts_with(&save_dir));
    receiver.shutdown();
    let _ = fs::remove_dir_all(&src_dir);
    let _ = fs::remove_dir_all(&save_dir);
}

#[test]
fn empty_file_transfer_roundtrip() {
    let src_dir = temp_dir("empty-src");
    let save_dir = temp_dir("empty-save");
    let path = src_dir.join("empty.txt");
    fs::write(&path, b"").unwrap();
    let receiver = Engine::new("EmptyTest", save_dir.clone(), 0);
    receiver.start().unwrap();
    let port = receiver.bound_port();
    let e = Arc::clone(&receiver);
    let p = path.to_string_lossy().to_string();
    let handle = thread::spawn(move || e.send_path("127.0.0.1", port, &p, "empty.txt", 0));
    let mut got = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !got {
        let Some(ev) = receiver.next_event(250) else { continue };
        let v: Value = serde_json::from_str(&ev).unwrap();
        if v["type"] == "offer" {
            assert_eq!(v["size"], 0);
            receiver.respond(v["id"].as_u64().unwrap(), true);
        } else if v["type"] == "received" {
            assert_eq!(v["ok"], true);
            assert_eq!(v["size"], 0);
            let saved = fs::read(v["path"].as_str().unwrap()).unwrap();
            assert!(saved.is_empty());
            got = true;
        }
    }
    assert!(got, "empty file was not received");
    let res: Value = serde_json::from_str(&handle.join().unwrap()).unwrap();
    assert_eq!(res["ok"], true);
    let _ = fs::remove_dir_all(&src_dir);
    let _ = fs::remove_dir_all(&save_dir);
}

#[test]
fn reject_flow_leaves_no_file() {
    let src_dir = temp_dir("rej-src");
    let save_dir = temp_dir("rej-save");
    let (path, _) = make_file(&src_dir, 1024);
    let receiver = Engine::new("RejectHost", save_dir.clone(), 0);
    receiver.start().unwrap();
    let port = receiver.bound_port();
    let e = Arc::clone(&receiver);
    let handle = thread::spawn(move || e.send_path("127.0.0.1", port, &path, "no.bin", 1024));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut rejected_sent = false;
    while Instant::now() < deadline && !rejected_sent {
        let Some(ev) = receiver.next_event(250) else { continue };
        let v: Value = serde_json::from_str(&ev).unwrap();
        if v["type"] == "offer" {
            receiver.respond(v["id"].as_u64().unwrap(), false);
            rejected_sent = true;
        }
    }
    assert!(rejected_sent);
    let res: Value = serde_json::from_str(&handle.join().unwrap()).unwrap();
    assert_eq!(res["ok"], false);
    assert!(res["error"].as_str().unwrap().contains("拒绝"), "{res}");
    let files: Vec<_> = fs::read_dir(&save_dir).unwrap().filter_map(|e| e.ok()).collect();
    assert!(files.is_empty(), "rejected transfer must not leave files behind");
    let progress: Value = serde_json::from_str(&receiver.get_progress()).unwrap();
    assert_eq!(progress["state"], "error");
    let _ = fs::remove_dir_all(&src_dir);
    let _ = fs::remove_dir_all(&save_dir);
}

#[test]
fn malformed_handshake_is_ignored_without_crash() {
    use std::io::Write;
    use std::net::TcpStream;
    let save_dir = temp_dir("bad-hs");
    let engine = Engine::new("BadHs", save_dir.clone(), 0);
    engine.start().unwrap();
    let port = engine.bound_port();
    for junk in [&b"GET / HTTP/1.1\r\n\r\n"[..], &b"NOPE0000000000000000000000000000000000000"[..], &[0u8; 37][..]] {
        if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = s.write_all(junk);
        }
    }
    thread::sleep(Duration::from_millis(150));
    assert!(engine.next_event(100).is_none(), "bad handshakes must not emit events");
    // Engine still serves a valid transfer afterwards.
    let src_dir = temp_dir("bad-hs-src");
    let (path, _) = make_file(&src_dir, 2048);
    let e = Arc::clone(&engine);
    let p = path.clone();
    let handle = thread::spawn(move || e.send_path("127.0.0.1", port, &p, "ok.bin", 2048));
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut done = false;
    while Instant::now() < deadline && !done {
        let Some(ev) = engine.next_event(250) else { continue };
        let v: Value = serde_json::from_str(&ev).unwrap();
        if v["type"] == "offer" {
            engine.respond(v["id"].as_u64().unwrap(), true);
        } else if v["type"] == "received" {
            assert_eq!(v["ok"], true);
            done = true;
        }
    }
    assert!(done);
    let res: Value = serde_json::from_str(&handle.join().unwrap()).unwrap();
    assert_eq!(res["ok"], true);
    let _ = fs::remove_dir_all(&src_dir);
    let _ = fs::remove_dir_all(&save_dir);
}
