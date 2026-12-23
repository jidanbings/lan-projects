//! JNI surface for the single Android Activity (`io.lanprojects.phone.RustEngine`).
//! Method names / signatures must match RustEngine.java exactly.
//!
//! Exports: start/stop the daemon, plus a direct file-descriptor send used by
//! Android's system file picker (so large uploads do not round-trip through the
//! WebView's localhost HTTP upload).

use std::path::PathBuf;
use std::sync::Arc;

use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong, jstring};
use jni::JNIEnv;

use crate::daemon::Daemon;

fn java_string(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s)
        .map(|v| v.into())
        .unwrap_or_default()
}

/// Start the daemon (UDP discovery + TCP transfer engine + HTTP web UI on
/// 127.0.0.1:ui_port). Returns an Arc<Daemon> handle, or 0 on failure.
#[no_mangle]
pub extern "system" fn Java_io_lanprojects_phone_RustEngine_nativeStartUi(
    mut env: JNIEnv,
    _class: JClass,
    device_name: JString,
    save_dir: JString,
    tcp_port: jint,
    ui_port: jint,
    score: jlong,
) -> jlong {
    let name = java_string(&mut env, &device_name);
    let dir = java_string(&mut env, &save_dir);
    let tcp = if tcp_port < 0 { 0 } else { tcp_port as u16 };
    let ui = if ui_port < 0 { 0 } else { ui_port as u16 };
    match Daemon::start(&name, PathBuf::from(dir), tcp, ui) {
        Ok(d) => {
            d.engine().set_score(if score < 0 { 0 } else { score as u64 });
            Arc::into_raw(d) as usize as jlong
        }
        Err(e) => {
            eprintln!("[lan-core] nativeStartUi failed: {e}");
            0
        }
    }
}

#[no_mangle]
pub extern "system" fn Java_io_lanprojects_phone_RustEngine_nativeStopUi(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if handle != 0 {
        let arc = unsafe { Arc::from_raw(handle as usize as *const Daemon) };
        arc.shutdown();
    }
}

/// Recreate the UDP discovery socket after Android binds/changes the network
/// selected for this process (requested local-only hotspot or its release).
#[no_mangle]
pub extern "system" fn Java_io_lanprojects_phone_RustEngine_nativeRebindDiscovery(
    _env: JNIEnv,
    _class: JClass,
    handle: jlong,
) {
    if handle != 0 {
        let daemon = unsafe { &*(handle as usize as *const Daemon) };
        daemon.engine().rebind_discovery();
    }
}

/// Send a file from an open Android fd. Takes ownership of `fd`; returns the
/// same JSON result as the HTTP send path.
#[no_mangle]
pub extern "system" fn Java_io_lanprojects_phone_RustEngine_nativeSendFd(
    mut env: JNIEnv,
    _class: JClass,
    handle: jlong,
    host: JString,
    port: jint,
    fd: jint,
    name: JString,
    size: jlong,
    peer: JString,
    source_ref: JString,
) -> jstring {
    let result = if handle == 0 || fd < 0 {
        if fd >= 0 {
            // No daemon to hand the fd to: close our copy instead of leaking it.
            #[cfg(unix)]
            {
                use std::os::unix::io::FromRawFd;
                drop(unsafe { std::fs::File::from_raw_fd(fd) });
            }
        }
        serde_json::json!({"ok": false, "error": "send not available"}).to_string()
    } else {
        let host = java_string(&mut env, &host);
        let name = java_string(&mut env, &name);
        let peer = java_string(&mut env, &peer);
        let source_ref = java_string(&mut env, &source_ref);
        let daemon = unsafe { &*(handle as usize as *const Daemon) };
        let port = if port < 0 { 0 } else { port as u16 };
        let size = if size < 0 { 0 } else { size as u64 };
        daemon.send_fd(&host, port, fd, &name, size, &peer, &source_ref)
    };
    match env.new_string(result) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}
