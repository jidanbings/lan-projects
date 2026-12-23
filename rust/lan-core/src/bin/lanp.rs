//! lanp — the Rust desktop/PC daemon for lan-projects.
//!
//! One process provides the complete underlying layer on a computer:
//!   UDP discovery + direct encrypted TCP file transfer (see engine.rs)
//!   + a localhost HTTP server with the web UI and JSON API (see daemon.rs).
//!
//! Build:  cargo build --release --bin lanp
//! Run:    lanp.exe            → open http://127.0.0.1:37100/ in a browser

use std::path::PathBuf;
use std::time::Duration;

use lan_core::daemon::Daemon;

fn main() {
    let mut name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "lan-projects 电脑".to_string());
    let mut ui_port: u16 = 37100;
    let mut tcp_port: u16 = 47900;
    let mut open_browser = false;
    let mut save_dir = std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("lan-projects-received");

    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--name" if i + 1 < args.len() => {
                name = args[i + 1].clone();
                i += 2;
            }
            "--ui-port" if i + 1 < args.len() => {
                ui_port = args[i + 1].parse().unwrap_or(ui_port);
                i += 2;
            }
            "--tcp-port" if i + 1 < args.len() => {
                tcp_port = args[i + 1].parse().unwrap_or(tcp_port);
                i += 2;
            }
            "--save-dir" if i + 1 < args.len() => {
                save_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--open" => {
                open_browser = true;
                i += 1;
            }
            "-h" | "--help" => {
                println!("用法: lanp [--name 设备名] [--ui-port 37100] [--tcp-port 47900] [--save-dir 目录] [--open]");
                return;
            }
            _ => i += 1,
        }
    }

    match Daemon::start(&name, save_dir.clone(), tcp_port, ui_port) {
        Ok(daemon) => {
            let port = daemon.ui_port();
            println!();
            println!("lan-projects · Rust 内核 已启动");
            println!("设备名称: {name}");
            println!("请在浏览器打开: http://127.0.0.1:{port}/");
            println!("直传端口: TCP {tcp_port} · 发现: UDP 45682");
            println!("接收文件保存目录: {}", save_dir.display());
            println!("按 Ctrl+C 退出。");
            println!();
            if open_browser {
                let url = format!("http://127.0.0.1:{port}/");
                #[cfg(target_os = "windows")]
                {
                    let _ = std::process::Command::new("cmd").args(["/c", "start", "", &url]).spawn();
                }
                #[cfg(target_os = "macos")]
                {
                    let _ = std::process::Command::new("open").arg(&url).spawn();
                }
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
                }
            }
            let _keep = daemon;
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        Err(e) => {
            eprintln!("lan-projects 启动失败: {e}");
            std::process::exit(1);
        }
    }
}
