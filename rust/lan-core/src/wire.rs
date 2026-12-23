//! Wire format for the native fast-transfer protocol.
//!
//! TCP stream layout after the X25519 handshake:
//!   frame = len(u32 BE) ‖ nonce(12) ‖ ciphertext ‖ tag(16)
//!   control plaintext = UTF-8 JSON  (offer / accept / reject / done / error)
//!   data plaintext    = seq(u64 BE) ‖ file bytes     (seq = 0,1,2,… per file)
//!
//! The nonce is a per-direction implicit counter checked by DirectionCipher;
//! the seq prefix is authenticated inside AES-GCM so chunks cannot be
//! reordered, duplicated or dropped by a relay.

use std::io::{Read, Write};

use crate::crypto::DirectionCipher;

pub const MAGIC: &[u8; 4] = b"LPF1";
pub const PROTO_VERSION: u8 = 1;
pub const MAX_FRAME: usize = 16 * 1024 * 1024;
/// 4 MiB data chunks: fewer frames / syscalls / AES-GCM calls per
/// file — noticeably faster on older phones while memory stays tiny (Rust
/// only allocates one frame at a time).
pub const CHUNK_SIZE: usize = 4 * 1024 * 1024;
pub const HANDSHAKE_LEN: usize = 4 + 1 + 32;

pub fn write_frame<W: Write>(
    w: &mut W,
    cipher: &mut DirectionCipher,
    plaintext: &[u8],
) -> Result<(), String> {
    let frame = cipher.seal(plaintext);
    if frame.len() > MAX_FRAME {
        return Err("frame too large".into());
    }
    w.write_all(&(frame.len() as u32).to_be_bytes())
        .map_err(|e| format!("write frame length: {e}"))?;
    w.write_all(&frame)
        .map_err(|e| format!("write frame body: {e}"))?;
    Ok(())
}

pub fn read_frame<R: Read>(
    r: &mut R,
    cipher: &mut DirectionCipher,
) -> Result<Vec<u8>, String> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)
        .map_err(|e| format!("read frame length: {e}"))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len < 12 + 16 || len > MAX_FRAME {
        return Err(format!("invalid frame length {len}"));
    }
    let mut frame = vec![0u8; len];
    r.read_exact(&mut frame)
        .map_err(|e| format!("read frame body: {e}"))?;
    cipher.open(&frame)
}

pub fn build_handshake(pk: &[u8; 32]) -> [u8; HANDSHAKE_LEN] {
    let mut out = [0u8; HANDSHAKE_LEN];
    out[..4].copy_from_slice(MAGIC);
    out[4] = PROTO_VERSION;
    out[5..].copy_from_slice(pk);
    out
}

pub fn parse_handshake(buf: &[u8; HANDSHAKE_LEN]) -> Result<[u8; 32], String> {
    if &buf[..4] != MAGIC {
        return Err("bad magic".into());
    }
    if buf[4] != PROTO_VERSION {
        return Err(format!("unsupported protocol version {}", buf[4]));
    }
    let mut pk = [0u8; 32];
    pk.copy_from_slice(&buf[5..]);
    Ok(pk)
}
