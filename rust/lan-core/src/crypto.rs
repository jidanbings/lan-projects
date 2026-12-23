//! Crypto primitives for the Rust fast-transfer engine.
//!
//! Handshake: ephemeral X25519 ECDH (forward secret, one key pair per
//! connection) → HKDF-SHA256 → two directional AES-256-GCM keys + a 6-digit
//! Short Authentication String (SAS) that both screens show for a human
//! comparison before the receiver accepts the file.
//!
//! There is NO long-term secret in this engine: the SAS + explicit accept on
//! the receiver is the authentication step (same model as Bluetooth numeric
//! comparison). A man-in-the-middle would produce different SAS values on the
//! two screens; the receiver is told to compare before tapping accept.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use rand::rngs::OsRng;
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};

pub struct SessionKeys {
    pub c2s: [u8; 32],
    pub s2c: [u8; 32],
    pub sas: String,
}

pub fn ephemeral_keypair() -> (StaticSecret, PublicKey) {
    let sk = StaticSecret::random_from_rng(OsRng);
    let pk = PublicKey::from(&sk);
    (sk, pk)
}

/// Derive directional keys + SAS from the X25519 shared secret.
pub fn derive_session_keys(shared: &[u8; 32]) -> SessionKeys {
    let hk = Hkdf::<Sha256>::new(Some(b"lan-fast-v1"), shared);
    let mut c2s = [0u8; 32];
    let mut s2c = [0u8; 32];
    let mut sas_bytes = [0u8; 8];
    hk.expand(b"c2s", &mut c2s).expect("hkdf expand c2s");
    hk.expand(b"s2c", &mut s2c).expect("hkdf expand s2c");
    hk.expand(b"sas", &mut sas_bytes).expect("hkdf expand sas");
    let sas_num = u64::from_be_bytes(sas_bytes) % 1_000_000;
    SessionKeys {
        c2s,
        s2c,
        sas: format!("{:06}", sas_num),
    }
}

/// Group a 6-digit SAS as "123 456" for display.
pub fn format_sas(sas: &str) -> String {
    if sas.len() == 6 {
        format!("{} {}", &sas[..3], &sas[3..])
    } else {
        sas.to_string()
    }
}

/// One direction's AEAD state with an implicit counter nonce.
///
/// Each connection uses a fresh random key (ephemeral ECDH), so a simple
/// counter nonce (0..2^32 frames) is safe and avoids a RNG call per chunk.
/// The counter is shared by sender/receiver state per direction; frames lost
/// or reordered would desync counters and fail authentication.
pub struct DirectionCipher {
    aead: Aes256Gcm,
    counter: u64,
}

impl DirectionCipher {
    pub fn new(key: &[u8; 32]) -> Self {
        DirectionCipher {
            aead: Aes256Gcm::new_from_slice(key).expect("AES-256 key"),
            counter: 0,
        }
    }

    fn next_nonce(&mut self) -> [u8; 12] {
        self.counter = self.counter.wrapping_add(1);
        let mut nonce = [0u8; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        nonce
    }

    pub fn seal(&mut self, plaintext: &[u8]) -> Vec<u8> {
        let nonce = self.next_nonce();
        let ct = self
            .aead
            .encrypt(Nonce::from_slice(&nonce), plaintext)
            .expect("AES-GCM encrypt");
        let mut frame = Vec::with_capacity(12 + ct.len());
        frame.extend_from_slice(&nonce);
        frame.extend_from_slice(&ct);
        frame
    }

    /// `frame` = nonce(12) ‖ ciphertext ‖ tag(16). Returns plaintext.
    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, String> {
        if frame.len() < 12 + 16 {
            return Err("short frame".into());
        }
        let nonce = &frame[..12];
        let ct = &frame[12..];
        // The nonce is transmitted in the clear; also check it equals the next
        // expected counter value so a replayed/reordered frame cannot be
        // accepted. The counter only advances after a successful open — a
        // rejected frame must not desync the receiver for later valid frames.
        let expected_counter = self.counter.wrapping_add(1);
        let mut expected = [0u8; 12];
        expected[4..].copy_from_slice(&expected_counter.to_be_bytes());
        if nonce != expected {
            return Err("unexpected nonce (reordered or replayed frame)".into());
        }
        let plaintext = self
            .aead
            .decrypt(Nonce::from_slice(nonce), ct)
            .map_err(|_| "AES-GCM authentication failed".to_string())?;
        self.counter = expected_counter;
        Ok(plaintext)
    }
}
