//! lan-core — native Rust fast-transfer engine for lan-projects.
//!
//! The Android app talks to this library over JNI. File data uses native TCP +
//! native AES-256-GCM + native file I/O, discovery over UDP.
//!
//! See `engine.rs` for the protocol and public API, `crypto.rs` for X25519 /
//! HKDF / AES-GCM, `wire.rs` for the framing.

pub mod crypto;
pub mod daemon;
pub mod engine;
pub mod wire;

#[cfg(target_os = "android")]
mod jni_bridge;
