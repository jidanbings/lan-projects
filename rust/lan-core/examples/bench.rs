// Host benchmark for the Rust fast-transfer engine: one process, real TCP
// loopback, real AES-256-GCM, real file read/write (send file → receive file).
//
//   cargo run --release --example bench -- 256     (size in MB, default 128)
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use lan_core::engine::Engine;
use serde_json::Value;

fn main() {
    let mb: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(128);
    let size = mb * 1024 * 1024;
    let base = std::env::temp_dir().join(format!("lan-core-bench-{}", std::process::id()));
    let src = base.join("src");
    let save = base.join("save");
    fs::create_dir_all(&src).unwrap();
    fs::create_dir_all(&save).unwrap();
    let src_path = src.join("bench.bin");
    {
        let mut f = File::create(&src_path).unwrap();
        let chunk = vec![0x5au8; 4 * 1024 * 1024];
        let mut left = size;
        while left > 0 {
            let n = left.min(chunk.len() as u64) as usize;
            f.write_all(&chunk[..n]).unwrap();
            left -= n as u64;
        }
        f.sync_all().unwrap();
    }

    let engine = Engine::new("Bench", save.clone(), 0);
    engine.start().expect("start");
    let port = engine.bound_port();

    let sender = Arc::clone(&engine);
    let sp = src_path.to_string_lossy().to_string();
    let start = Instant::now();
    let send_thread = thread::spawn(move || sender.send_path("127.0.0.1", port, &sp, "bench.bin", size));

    let mut done = false;
    while !done {
        if let Some(ev) = engine.next_event(200) {
            let v: Value = serde_json::from_str(&ev).unwrap();
            if v["type"] == "offer" {
                engine.respond(v["id"].as_u64().unwrap(), true);
            } else if v["type"] == "received" {
                assert_eq!(v["ok"], true, "receiver error: {v}");
                done = true;
            }
        }
    }
    let result: Value = serde_json::from_str(&send_thread.join().unwrap()).unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    assert_eq!(result["ok"], true, "sender error: {result}");
    println!(
        "Rust engine loopback: {} MB in {:.3}s = {:.1} MB/s (TCP + X25519 + AES-256-GCM + disk read/write)",
        mb,
        elapsed,
        mb as f64 / elapsed
    );
    println!("native AES-GCM probe: {}", engine.benchmark());
    engine.shutdown();
    let _ = fs::remove_dir_all(&base);
    let _ = Duration::from_millis(0);
}
