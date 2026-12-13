//! DPI (Deep Packet Inspection) obfuscation layer — DpiMorpher v2
//!
//! Provides authenticated, forward-secret traffic camouflage designed to bypass
//! modern DPI middleboxes (TSPU / GFW / active-probing firewalls):
//!
//! - **AEAD ChaCha20-Poly1305**: replaces unauthenticated XOR masking; AAD binds
//!   the 5-byte TLS 1.3 record header (`0x17 0x03 0x03 len`) and monotonic frame
//!   sequence number.
//! - **RFC 8446 §5.1 TLS 1.3 framing**: every wire record is strictly
//!   `<= 16_384` bytes with discrete bucket padding (`512..=16_384` B) and
//!   transparent multi-record fragmentation for larger payloads (up to 4 MiB).
//! - **Forward Secrecy + Anti-Active-Probing (`DpiMorpherStream`)**: ephemeral
//!   X25519 key exchange authenticated with per-bridge PSK, 60-second timestamp
//!   freshness window, and bounded handshake replay cache.

use crate::error::{ADAError, Result};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    ChaCha20Poly1305, Nonce as AeadNonce,
};
use hkdf::Hkdf;
use rand::{rngs::OsRng, Rng, RngCore};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use sha2::Sha256;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{timeout, Duration};
use x25519_dalek::{PublicKey as X25519PublicKey, StaticSecret as X25519StaticSecret};
use zeroize::Zeroizing;

/// Strict RFC 8446 §5.1 TLS 1.3 record payload ceiling (16 KiB).
pub const MAX_TLS13_RECORD_BODY: usize = 16_384;
/// Maximum logical message payload accepted by DpiMorpher v2 (4 MiB).
pub const MAX_MORPHED_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;
/// TLS 1.3 Application Data 3-byte record prefix.
const TLS13_APP_DATA_PREFIX: [u8; 3] = [0x17, 0x03, 0x03];
/// Stateless record overhead: 16B salt + 16B Poly1305 tag + 11B inner header
/// (`flags:u8 + frag_seq:u32 + total_len:u32 + chunk_len:u16`).
const STATELESS_RECORD_OVERHEAD: usize = 16 + 16 + 11;
/// Maximum plaintext bytes per stateless TLS 1.3 record.
pub const MAX_STATELESS_CHUNK_BYTES: usize = MAX_TLS13_RECORD_BODY - STATELESS_RECORD_OVERHEAD;
/// Stateful stream record overhead: 16B Poly1305 tag + 11B inner header.
const STREAM_RECORD_OVERHEAD: usize = 16 + 11;
/// Maximum plaintext bytes per stateful FS TLS 1.3 record.
pub const MAX_STREAM_CHUNK_BYTES: usize = MAX_TLS13_RECORD_BODY - STREAM_RECORD_OVERHEAD;
/// Flag bit indicating more fragments follow for the current logical payload.
const FLAG_MORE_FRAGMENTS: u8 = 0x01;
/// Handshake TLS record body size (disguised as standard 512-byte TLS record).
const HANDSHAKE_RECORD_BODY_LEN: usize = 512;
/// Magic header inside authenticated handshake plaintext.
const HANDSHAKE_MAGIC: &[u8; 4] = b"ADA2";
/// Handshake freshness window in seconds (anti-replay + anti-probe).
pub const HANDSHAKE_MAX_SKEW_SECS: u64 = 60;
/// Bounded replay cache capacity.
const DEFAULT_REPLAY_CACHE_CAPACITY: usize = 4096;
/// Handshake I/O timeout.
const HANDSHAKE_IO_TIMEOUT: Duration = Duration::from_secs(15);

fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn is_all_zero_key(key: &[u8; 32]) -> bool {
    let mut acc = 0u8;
    for &b in key {
        acc |= b;
    }
    std::hint::black_box(acc) == 0
}

fn hkdf_derive_aead_key_nonce(
    salt: &[u8],
    ikm: &[u8],
    info: &[u8],
) -> Result<(Zeroizing<[u8; 32]>, [u8; 12])> {
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut okm = Zeroizing::new([0u8; 44]);
    hk.expand(info, &mut *okm)
        .map_err(|e| ADAError::Crypto(format!("HKDF expand failed for DpiMorpher v2: {e}")))?;
    let mut key = Zeroizing::new([0u8; 32]);
    let mut nonce = [0u8; 12];
    key.copy_from_slice(&okm[..32]);
    nonce.copy_from_slice(&okm[32..44]);
    Ok((key, nonce))
}

fn hkdf_derive_key32(salt: &[u8], ikm: &[u8], info: &[u8]) -> Result<Zeroizing<[u8; 32]>> {
    let hk = Hkdf::<Sha256>::new(Some(salt), ikm);
    let mut key = Zeroizing::new([0u8; 32]);
    hk.expand(info, &mut *key)
        .map_err(|e| ADAError::Crypto(format!("HKDF expand failed for DpiMorpher v2 key: {e}")))?;
    Ok(key)
}

fn build_record_aad(tls_header: &[u8; 5], seq: u64) -> [u8; 13] {
    let mut aad = [0u8; 13];
    aad[..5].copy_from_slice(tls_header);
    aad[5..13].copy_from_slice(&seq.to_be_bytes());
    aad
}

fn seq_to_nonce(seq: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..12].copy_from_slice(&seq.to_be_bytes());
    nonce
}

/// A known bridge node in the ADA network
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BridgeNode {
    /// "host:port" address
    pub address: String,
    /// Expected TLS fingerprint / public key of the bridge (32 bytes)
    pub fingerprint: [u8; 32],
    /// Supported obfuscation protocols
    pub protocols: Vec<String>,
    /// Whether the node was reachable in the last probe
    pub reachable: bool,
}

/// Traffic obfuscation mode
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum ObfuscationMode {
    /// No obfuscation – raw QUIC traffic
    None,
    /// Random-length padding on each packet (mild obfuscation)
    RandomPadding {
        /// Maximum extra bytes to add per packet
        max_padding: usize,
    },
    /// Inter-packet delay jitter to defeat timing analysis
    TrafficShaping { target_rate_bps: u32 },
    /// TLS 1.3 Record mimicry with discrete bucket padding & ChaCha20-Poly1305 AEAD.
    /// When `passphrase` is empty, per-bridge `shared_secret` from `BridgeConfig` is used.
    TlsMorpher {
        /// Optional explicit passphrase; empty means use per-bridge `shared_secret`.
        passphrase: String,
    },
    /// Encapsulate all traffic as WebSocket frames over TLS
    WebSocketTLS {
        /// SNI hostname to present during TLS handshake
        hostname: String,
    },
    /// Domain fronting through a CDN
    DomainFronting {
        /// CDN-visible hostname (e.g. "cdn.cloudflare.com")
        front_domain: String,
        /// Real backend destination host header
        real_host: String,
    },
    /// Let the BridgeManager choose the best mode automatically
    #[default]
    Auto,
}

impl ObfuscationMode {
    /// Whether this mode actively modifies traffic patterns
    pub fn is_active(&self) -> bool {
        !matches!(self, ObfuscationMode::None)
    }

    /// Estimated per-packet overhead in bytes
    pub fn overhead_bytes(&self) -> usize {
        match self {
            ObfuscationMode::None => 0,
            ObfuscationMode::RandomPadding { max_padding } => max_padding / 2,
            ObfuscationMode::TrafficShaping { .. } => 0,
            ObfuscationMode::TlsMorpher { .. } => 5 + STATELESS_RECORD_OVERHEAD + 256,
            ObfuscationMode::WebSocketTLS { .. } => 14,
            ObfuscationMode::DomainFronting { .. } => 0,
            ObfuscationMode::Auto => 0,
        }
    }
}

/// Pacing / timing jitter profile for `DpiMorpherStream`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimingProfile {
    /// Low-latency bursts with light 0–3 ms jitter between fragmented records.
    #[default]
    BurstSafe,
    /// Browser-like HTTPS fetch cadence with 3–20 ms jitter between records.
    BrowserLike,
}

impl TimingProfile {
    fn inter_record_delay_ms(self) -> u64 {
        match self {
            Self::BurstSafe => 0,
            Self::BrowserLike => OsRng.gen_range(3..=20),
        }
    }
}

/// Browser TLS profile for rustls-based TLS bridge connections (ALPN + TLS 1.3 tuning).
/// Note: rustls uses standard TLS 1.3 cipher/extension ordering; full GREASE/uTLS
/// JA3/JA4 byte-for-byte ClientHello spoofing requires an external uTLS/BoringSSL
/// stack if a censor fingerprints rustls ClientHello specifically.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserTlsProfile {
    #[default]
    Chrome131,
    Firefox132,
    Safari18,
}

impl BrowserTlsProfile {
    pub fn alpn_protocols(self) -> Vec<Vec<u8>> {
        match self {
            Self::Chrome131 | Self::Firefox132 | Self::Safari18 => {
                vec![b"h2".to_vec(), b"http/1.1".to_vec()]
            }
        }
    }

    pub fn user_agent(self) -> &'static str {
        match self {
            Self::Chrome131 => {
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
            }
            Self::Firefox132 => {
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:132.0) Gecko/20100101 Firefox/132.0"
            }
            Self::Safari18 => {
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15"
            }
        }
    }

    pub fn build_rustls_client_config(self) -> rustls::ClientConfig {
        let mut root_store = rustls::RootCertStore::empty();
        root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let mut config = rustls::ClientConfig::builder_with_provider(
            std::sync::Arc::new(rustls::crypto::ring::default_provider()),
        )
        .with_safe_default_protocol_versions()
        .expect("rustls ring provider supports default TLS versions")
        .with_root_certificates(root_store)
        .with_no_client_auth();
        config.alpn_protocols = self.alpn_protocols();
        config
    }
}

/// Bounded handshake replay cache defending against active probe replay attacks.
#[derive(Clone, Debug)]
pub struct HandshakeReplayCache {
    inner: Arc<Mutex<ReplayCacheInner>>,
    max_entries: usize,
    window_secs: u64,
}

#[derive(Debug, Default)]
struct ReplayCacheInner {
    seen: HashMap<[u8; 16], u64>,
    order: VecDeque<[u8; 16]>,
}

impl Default for HandshakeReplayCache {
    fn default() -> Self {
        Self::new(DEFAULT_REPLAY_CACHE_CAPACITY, HANDSHAKE_MAX_SKEW_SECS * 2)
    }
}

impl HandshakeReplayCache {
    pub fn new(max_entries: usize, window_secs: u64) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ReplayCacheInner::default())),
            max_entries: max_entries.max(64),
            window_secs: window_secs.max(10),
        }
    }

    /// Returns `Ok(())` if `salt` was NOT seen within the replay window and records it.
    /// Returns `Err` on replay.
    pub fn check_and_insert(&self, salt: [u8; 16], now_secs: u64) -> Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cutoff = now_secs.saturating_sub(self.window_secs);
        while let Some(front) = guard.order.front().copied() {
            let expired = guard
                .seen
                .get(&front)
                .map(|&ts| ts < cutoff)
                .unwrap_or(true);
            if expired || guard.seen.len() >= self.max_entries {
                guard.order.pop_front();
                guard.seen.remove(&front);
            } else {
                break;
            }
        }
        if let Some(&prev_ts) = guard.seen.get(&salt) {
            if prev_ts >= cutoff {
                return Err(ADAError::Network(
                    "DpiMorpher v2 handshake replay rejected".into(),
                ));
            }
        }
        guard.seen.insert(salt, now_secs);
        guard.order.push_back(salt);
        Ok(())
    }
}

/// Apply padding obfuscation to a packet payload.
///
/// Wire format:
///   bytes [0..4]        — BE u32: actual plaintext length (supports up to 4 GiB)
///   bytes [4..4+len]    — actual payload
///   bytes [4+len..end]  — random padding (0..=max_padding bytes)
pub fn apply_padding(payload: &[u8], max_padding: usize) -> Vec<u8> {
    assert!(
        payload.len() <= u32::MAX as usize,
        "apply_padding: payload length {} exceeds u32::MAX",
        payload.len()
    );
    let extra = rand::thread_rng().gen_range(0..=max_padding);
    let mut out = Vec::with_capacity(payload.len() + 4 + extra);
    let orig_len = payload.len() as u32;
    out.extend_from_slice(&orig_len.to_be_bytes());
    out.extend_from_slice(payload);
    if extra > 0 {
        let start = out.len();
        out.resize(start + extra, 0u8);
        OsRng.fill_bytes(&mut out[start..]);
    }
    out
}

/// Strip padding added by `apply_padding`, returning the original payload.
pub fn strip_padding(padded: &[u8]) -> Option<Vec<u8>> {
    if padded.len() < 4 {
        return None;
    }
    let orig_len = u32::from_be_bytes([padded[0], padded[1], padded[2], padded[3]]) as usize;
    if 4 + orig_len > padded.len() {
        return None;
    }
    Some(padded[4..4 + orig_len].to_vec())
}

/// Calculate discrete TLS 1.3 record body bucket size strictly `<= 16_384` bytes
/// for a given record body minimum requirement.
fn bucket_size_for_body_min(min_body_len: usize) -> Result<usize> {
    if min_body_len > MAX_TLS13_RECORD_BODY {
        return Err(ADAError::Network(format!(
            "TLS 1.3 record body {} exceeds RFC 8446 limit ({})",
            min_body_len, MAX_TLS13_RECORD_BODY
        )));
    }
    let bucket = if min_body_len <= 512 {
        512
    } else if min_body_len <= 1024 {
        1024
    } else if min_body_len <= 2048 {
        2048
    } else {
        ((min_body_len + 1023) / 1024) * 1024
    };
    Ok(bucket.min(MAX_TLS13_RECORD_BODY))
}

/// DpiMorpher v2: Authenticated TLS 1.3 Application Data record morpher
/// using ChaCha20-Poly1305 AEAD, HKDF-SHA256 domain-separated key derivation,
/// discrete bucket padding (`512..=16_384` B), and automatic RFC 8446 §5.1
/// fragmentation for large payloads.
#[derive(Clone, Debug)]
pub struct DpiMorpher {
    obfs_key: Zeroizing<[u8; 32]>,
}

impl DpiMorpher {
    /// Derive a DpiMorpher v2 key from a passphrase using HKDF-SHA256 with domain salt.
    pub fn new(network_passphrase: &str) -> Self {
        let key = hkdf_derive_key32(
            b"ada/dpi-morpher-v2/psk-salt",
            network_passphrase.as_bytes(),
            b"ada/dpi-morpher-v2/psk-key",
        )
        .expect("HKDF-SHA256 expand 32 bytes is infallible");
        Self { obfs_key: key }
    }

    /// Construct DpiMorpher directly from a 32-byte key (rejecting all-zero in wrap/unwrap).
    pub fn from_key(key: [u8; 32]) -> Self {
        Self {
            obfs_key: Zeroizing::new(key),
        }
    }

    /// Construct DpiMorpher from a 32-byte key, failing closed if the key is all-zero.
    pub fn try_from_key(key: [u8; 32]) -> Result<Self> {
        if is_all_zero_key(&key) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 key must not be all-zero".into(),
            ));
        }
        Ok(Self::from_key(key))
    }

    /// Access the underlying 32-byte obfuscation key.
    pub fn key(&self) -> &[u8; 32] {
        &self.obfs_key
    }

    /// Calculate the discrete TLS 1.3 record body bucket size for a single chunk.
    ///
    /// Buckets: 512, 1024, 2048, and multiples of 1024 up to `16_384` (RFC 8446 §5.1).
    pub fn calculate_bucket_size(raw_chunk_len: usize) -> usize {
        let min_len = STATELESS_RECORD_OVERHEAD + raw_chunk_len;
        bucket_size_for_body_min(min_len).unwrap_or(MAX_TLS13_RECORD_BODY)
    }

    /// Wrap raw bytes into one or more authenticated TLS 1.3 Application Data records.
    ///
    /// Payloads larger than `MAX_STATELESS_CHUNK_BYTES` (16,341 B) are automatically
    /// fragmented into sequential TLS 1.3 records, each strictly `<= 16_384` bytes
    /// on the wire with AAD covering `[5B TLS header || 8B frag_seq]`.
    pub fn wrap_bytes(&self, raw_payload: &[u8]) -> Result<Vec<u8>> {
        if is_all_zero_key(&self.obfs_key) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 refuses to encrypt with all-zero key".into(),
            ));
        }
        if raw_payload.len() > MAX_MORPHED_PAYLOAD_BYTES {
            return Err(ADAError::Network(format!(
                "Payload size {} exceeds DpiMorpher v2 limit ({})",
                raw_payload.len(),
                MAX_MORPHED_PAYLOAD_BYTES
            )));
        }

        let total_len = raw_payload.len() as u32;
        let chunks: Vec<&[u8]> = if raw_payload.is_empty() {
            vec![&[]]
        } else {
            raw_payload.chunks(MAX_STATELESS_CHUNK_BYTES).collect()
        };
        let total_chunks = chunks.len();
        let mut out = Vec::with_capacity(raw_payload.len() + total_chunks * 64);

        for (idx, chunk) in chunks.iter().enumerate() {
            let more = idx + 1 < total_chunks;
            let flags = if more { FLAG_MORE_FRAGMENTS } else { 0u8 };
            let bucket_size = bucket_size_for_body_min(STATELESS_RECORD_OVERHEAD + chunk.len())?;
            let plaintext_len = bucket_size - 32; // 16B salt + 16B Poly1305 tag

            let mut salt = [0u8; 16];
            OsRng.fill_bytes(&mut salt);

            let tls_header = [
                TLS13_APP_DATA_PREFIX[0],
                TLS13_APP_DATA_PREFIX[1],
                TLS13_APP_DATA_PREFIX[2],
                ((bucket_size >> 8) & 0xFF) as u8,
                (bucket_size & 0xFF) as u8,
            ];
            let aad = build_record_aad(&tls_header, idx as u64);

            let mut plaintext = Vec::with_capacity(plaintext_len);
            plaintext.push(flags);
            plaintext.extend_from_slice(&(idx as u32).to_be_bytes());
            plaintext.extend_from_slice(&total_len.to_be_bytes());
            plaintext.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
            plaintext.extend_from_slice(chunk);
            let pad_len = plaintext_len - plaintext.len();
            if pad_len > 0 {
                let start = plaintext.len();
                plaintext.resize(plaintext_len, 0u8);
                OsRng.fill_bytes(&mut plaintext[start..]);
            }

            let (aead_key, nonce_bytes) = hkdf_derive_aead_key_nonce(
                &salt,
                &*self.obfs_key,
                b"ada/dpi-morpher-v2/record-aead",
            )?;
            let cipher = ChaCha20Poly1305::new((&*aead_key).into());
            let ciphertext = cipher
                .encrypt(
                    AeadNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: &plaintext,
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("DpiMorpher v2 AEAD encryption failed".into()))?;

            out.extend_from_slice(&tls_header);
            out.extend_from_slice(&salt);
            out.extend_from_slice(&ciphertext);
        }

        Ok(out)
    }

    /// Verify AEAD tags and reassemble one or more DpiMorpher v2 TLS 1.3 records.
    pub fn unwrap_bytes(&self, tls_frames: &[u8]) -> Result<Vec<u8>> {
        if is_all_zero_key(&self.obfs_key) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 refuses to decrypt with all-zero key".into(),
            ));
        }
        if tls_frames.len() < 5 + STATELESS_RECORD_OVERHEAD {
            return Err(ADAError::Network("TLS record framing too short".into()));
        }

        let mut offset = 0usize;
        let mut expected_seq = 0u32;
        let mut expected_total_len: Option<usize> = None;
        let mut assembled = Vec::new();

        loop {
            if offset + 5 > tls_frames.len() {
                return Err(ADAError::Network("Truncated TLS record header".into()));
            }
            let tls_header: [u8; 5] = tls_frames[offset..offset + 5]
                .try_into()
                .map_err(|_| ADAError::Network("Invalid TLS record header".into()))?;
            if tls_header[..3] != TLS13_APP_DATA_PREFIX {
                return Err(ADAError::Network(
                    "Invalid TLS record header (expected 0x17 0x03 0x03)".into(),
                ));
            }
            let declared_len = u16::from_be_bytes([tls_header[3], tls_header[4]]) as usize;
            if declared_len < STATELESS_RECORD_OVERHEAD || declared_len > MAX_TLS13_RECORD_BODY {
                return Err(ADAError::Network(format!(
                    "TLS record length {} outside RFC 8446 bounds [{}..={}]",
                    declared_len, STATELESS_RECORD_OVERHEAD, MAX_TLS13_RECORD_BODY
                )));
            }
            if offset + 5 + declared_len > tls_frames.len() {
                return Err(ADAError::Network(format!(
                    "TLS record length mismatch: declared {}, remaining {}",
                    declared_len,
                    tls_frames.len() - offset - 5
                )));
            }

            let body = &tls_frames[offset + 5..offset + 5 + declared_len];
            offset += 5 + declared_len;

            let salt = &body[..16];
            let ciphertext = &body[16..];
            let aad = build_record_aad(&tls_header, expected_seq as u64);

            let (aead_key, nonce_bytes) = hkdf_derive_aead_key_nonce(
                salt,
                &*self.obfs_key,
                b"ada/dpi-morpher-v2/record-aead",
            )?;
            let cipher = ChaCha20Poly1305::new((&*aead_key).into());
            let plaintext = cipher
                .decrypt(
                    AeadNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: ciphertext,
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("DpiMorpher v2 AEAD authentication failed".into()))?;

            if plaintext.len() < 11 {
                return Err(ADAError::Crypto("DpiMorpher v2 plaintext truncated".into()));
            }
            let flags = plaintext[0];
            let frag_seq =
                u32::from_be_bytes([plaintext[1], plaintext[2], plaintext[3], plaintext[4]]);
            let total_len =
                u32::from_be_bytes([plaintext[5], plaintext[6], plaintext[7], plaintext[8]])
                    as usize;
            let chunk_len = u16::from_be_bytes([plaintext[9], plaintext[10]]) as usize;

            if frag_seq != expected_seq {
                return Err(ADAError::Crypto(
                    "DpiMorpher v2 fragment sequence mismatch".into(),
                ));
            }
            if total_len > MAX_MORPHED_PAYLOAD_BYTES {
                return Err(ADAError::Network(
                    "DpiMorpher v2 total_len exceeds limit".into(),
                ));
            }
            if 11 + chunk_len > plaintext.len() {
                return Err(ADAError::Crypto(
                    "DpiMorpher v2 chunk_len out of bounds".into(),
                ));
            }
            match expected_total_len {
                None => {
                    expected_total_len = Some(total_len);
                    assembled.reserve(total_len.min(65_536));
                }
                Some(prev) if prev != total_len => {
                    return Err(ADAError::Crypto(
                        "DpiMorpher v2 inconsistent total_len".into(),
                    ));
                }
                Some(_) => {}
            }
            if assembled.len() + chunk_len > total_len {
                return Err(ADAError::Crypto(
                    "DpiMorpher v2 assembled length overflow".into(),
                ));
            }
            assembled.extend_from_slice(&plaintext[11..11 + chunk_len]);

            let more = (flags & FLAG_MORE_FRAGMENTS) != 0;
            expected_seq = expected_seq.checked_add(1).ok_or_else(|| {
                ADAError::Crypto("DpiMorpher v2 fragment counter overflow".into())
            })?;
            if !more {
                break;
            }
        }

        if offset != tls_frames.len() {
            return Err(ADAError::Network(
                "DpiMorpher v2 unexpected trailing bytes after final fragment".into(),
            ));
        }
        if assembled.len() != expected_total_len.unwrap_or(0) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 reassembled payload length mismatch".into(),
            ));
        }
        Ok(assembled)
    }

    /// Wrap any serializable data structure into TLS 1.3 records using bincode.
    pub fn wrap_record<T: Serialize>(&self, payload: &T) -> Result<Vec<u8>> {
        let raw = bincode::serialize(payload)?;
        self.wrap_bytes(&raw)
    }

    /// Unwrap TLS 1.3 records and deserialize into the target type using bincode.
    pub fn unwrap_record<T: DeserializeOwned>(&self, tls_frame: &[u8]) -> Result<T> {
        let bytes = self.unwrap_bytes(tls_frame)?;
        let val = bincode::deserialize(&bytes)?;
        Ok(val)
    }

    /// Calculate the Shannon entropy in bits/byte (0.0 to 8.0) of any byte buffer.
    pub fn shannon_entropy(data: &[u8]) -> f64 {
        calculate_shannon_entropy(data)
    }

    /// Process an inbound packet with active probing defense.
    pub fn process_with_probe_defense(
        &self,
        packet: &[u8],
        decoy_server: &str,
    ) -> ProbeDefenseResult {
        let defense = DpiProbeDefense::new(self.clone(), decoy_server);
        defense.process_inbound(packet)
    }
}

/// Forward-secret, AEAD-authenticated TLS 1.3 record-morphed bidirectional stream
/// (`DpiMorpher v2` / `ada-obfs-v2`).
///
/// Handshake:
/// - Client proves PSK knowledge + ephemeral X25519 pubkey + current UTC timestamp
///   inside a 512-byte authenticated TLS 1.3 record.
/// - Server validates AEAD tag (constant-time), timestamp window (`<= 60s`), and
///   bounded replay cache BEFORE responding — active probes get rejected silently.
/// - Session keys (`c2s`, `s2c`) are derived from `HKDF(client_salt || server_salt, psk || X25519_DH)`.
/// - Every application payload is framed with 4-byte length (`<= 4 MiB`), auto-fragmented
///   into `<= 16_384`-byte RFC 8446 §5.1 TLS records, and protected by ChaCha20-Poly1305
///   with monotonic 64-bit sequence numbers in both nonce and AAD.
pub struct DpiMorpherStream<S> {
    inner: S,
    tx_key: Zeroizing<[u8; 32]>,
    rx_key: Zeroizing<[u8; 32]>,
    tx_seq: u64,
    rx_seq: u64,
    timing: TimingProfile,
}

impl<S: AsyncRead + AsyncWrite + Unpin> DpiMorpherStream<S> {
    /// Perform the authenticated forward-secret client handshake over `stream`.
    pub async fn connect_client(
        mut stream: S,
        shared_secret: &[u8; 32],
        timing: TimingProfile,
    ) -> Result<Self> {
        if is_all_zero_key(shared_secret) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 stream refuses all-zero shared_secret".into(),
            ));
        }

        let client_sk = X25519StaticSecret::random_from_rng(OsRng);
        let client_pk = X25519PublicKey::from(&client_sk);
        let client_pk_bytes = *client_pk.as_bytes();
        let mut client_salt = [0u8; 16];
        OsRng.fill_bytes(&mut client_salt);
        let now_secs = unix_now_secs();

        // Build 512-byte TLS 1.3 handshake record (body = 16B salt + 496B AEAD ct = 512B).
        let tls_header = [
            TLS13_APP_DATA_PREFIX[0],
            TLS13_APP_DATA_PREFIX[1],
            TLS13_APP_DATA_PREFIX[2],
            ((HANDSHAKE_RECORD_BODY_LEN >> 8) & 0xFF) as u8,
            (HANDSHAKE_RECORD_BODY_LEN & 0xFF) as u8,
        ];
        let pt_len = HANDSHAKE_RECORD_BODY_LEN - 32; // 480 bytes
        let mut hs_pt = vec![0u8; pt_len];
        hs_pt[..4].copy_from_slice(HANDSHAKE_MAGIC);
        hs_pt[4..36].copy_from_slice(&client_pk_bytes);
        hs_pt[36..44].copy_from_slice(&now_secs.to_be_bytes());
        OsRng.fill_bytes(&mut hs_pt[44..]);

        let (hs_key, hs_nonce) =
            hkdf_derive_aead_key_nonce(&client_salt, shared_secret, b"ada/dpi-morpher-v2/hs-c2s")?;
        let cipher = ChaCha20Poly1305::new((&*hs_key).into());
        let hs_ct = cipher
            .encrypt(
                AeadNonce::from_slice(&hs_nonce),
                Payload {
                    msg: &hs_pt,
                    aad: &tls_header,
                },
            )
            .map_err(|_| {
                ADAError::Crypto("DpiMorpher v2 client handshake encrypt failed".into())
            })?;

        let mut client_hello = Vec::with_capacity(5 + HANDSHAKE_RECORD_BODY_LEN);
        client_hello.extend_from_slice(&tls_header);
        client_hello.extend_from_slice(&client_salt);
        client_hello.extend_from_slice(&hs_ct);

        timeout(HANDSHAKE_IO_TIMEOUT, stream.write_all(&client_hello))
            .await
            .map_err(|_| ADAError::Network("DpiMorpher v2 handshake write timeout".into()))?
            .map_err(|e| ADAError::Network(format!("DpiMorpher v2 handshake write: {e}")))?;

        // Read 517-byte authenticated server hello TLS record.
        let mut server_hello = vec![0u8; 5 + HANDSHAKE_RECORD_BODY_LEN];
        timeout(HANDSHAKE_IO_TIMEOUT, stream.read_exact(&mut server_hello))
            .await
            .map_err(|_| ADAError::Network("DpiMorpher v2 handshake read timeout".into()))?
            .map_err(|e| ADAError::Network(format!("DpiMorpher v2 handshake read: {e}")))?;

        if server_hello[..5] != tls_header {
            return Err(ADAError::Network(
                "DpiMorpher v2 server handshake header mismatch".into(),
            ));
        }
        let mut server_salt = [0u8; 16];
        server_salt.copy_from_slice(&server_hello[5..21]);
        let mut both_salts = [0u8; 32];
        both_salts[..16].copy_from_slice(&client_salt);
        both_salts[16..].copy_from_slice(&server_salt);

        let mut server_aad = [0u8; 37];
        server_aad[..5].copy_from_slice(&tls_header);
        server_aad[5..37].copy_from_slice(&client_pk_bytes);

        let (sh_key, sh_nonce) =
            hkdf_derive_aead_key_nonce(&both_salts, shared_secret, b"ada/dpi-morpher-v2/hs-s2c")?;
        let sh_cipher = ChaCha20Poly1305::new((&*sh_key).into());
        let sh_pt = sh_cipher
            .decrypt(
                AeadNonce::from_slice(&sh_nonce),
                Payload {
                    msg: &server_hello[21..],
                    aad: &server_aad,
                },
            )
            .map_err(|_| ADAError::Network("DpiMorpher v2 server authentication failed".into()))?;

        if sh_pt.len() < 36 || &sh_pt[..4] != HANDSHAKE_MAGIC {
            return Err(ADAError::Network(
                "DpiMorpher v2 server handshake payload invalid".into(),
            ));
        }
        let mut server_pk_bytes = [0u8; 32];
        server_pk_bytes.copy_from_slice(&sh_pt[4..36]);
        let server_pk = X25519PublicKey::from(server_pk_bytes);
        let dh = Zeroizing::new(*client_sk.diffie_hellman(&server_pk).as_bytes());
        if is_all_zero_key(&dh) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 non-contributory X25519 DH rejected".into(),
            ));
        }

        let mut ikm = Zeroizing::new([0u8; 64]);
        ikm[..32].copy_from_slice(shared_secret);
        ikm[32..].copy_from_slice(&*dh);
        let tx_key = hkdf_derive_key32(&both_salts, &*ikm, b"ada/dpi-morpher-v2/c2s")?;
        let rx_key = hkdf_derive_key32(&both_salts, &*ikm, b"ada/dpi-morpher-v2/s2c")?;

        Ok(Self {
            inner: stream,
            tx_key,
            rx_key,
            tx_seq: 0,
            rx_seq: 0,
            timing,
        })
    }

    /// Accept an inbound authenticated forward-secret stream (server side),
    /// validating timestamp freshness (`<= 60s`) and rejecting replayed handshakes
    /// or active probes before emitting any response bytes.
    pub async fn accept_server(
        mut stream: S,
        shared_secret: &[u8; 32],
        replay_cache: &HandshakeReplayCache,
        timing: TimingProfile,
    ) -> Result<Self> {
        if is_all_zero_key(shared_secret) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 server refuses all-zero shared_secret".into(),
            ));
        }

        let tls_header = [
            TLS13_APP_DATA_PREFIX[0],
            TLS13_APP_DATA_PREFIX[1],
            TLS13_APP_DATA_PREFIX[2],
            ((HANDSHAKE_RECORD_BODY_LEN >> 8) & 0xFF) as u8,
            (HANDSHAKE_RECORD_BODY_LEN & 0xFF) as u8,
        ];

        let mut client_hello = vec![0u8; 5 + HANDSHAKE_RECORD_BODY_LEN];
        timeout(HANDSHAKE_IO_TIMEOUT, stream.read_exact(&mut client_hello))
            .await
            .map_err(|_| ADAError::Network("DpiMorpher v2 active probe / read timeout".into()))?
            .map_err(|e| ADAError::Network(format!("DpiMorpher v2 client read: {e}")))?;

        if client_hello[..5] != tls_header {
            return Err(ADAError::Network(
                "DpiMorpher v2 active probe rejected (bad TLS header)".into(),
            ));
        }
        let mut client_salt = [0u8; 16];
        client_salt.copy_from_slice(&client_hello[5..21]);

        let (hs_key, hs_nonce) =
            hkdf_derive_aead_key_nonce(&client_salt, shared_secret, b"ada/dpi-morpher-v2/hs-c2s")?;
        let cipher = ChaCha20Poly1305::new((&*hs_key).into());
        let hs_pt = cipher
            .decrypt(
                AeadNonce::from_slice(&hs_nonce),
                Payload {
                    msg: &client_hello[21..],
                    aad: &tls_header,
                },
            )
            .map_err(|_| {
                ADAError::Network(
                    "DpiMorpher v2 client authentication failed (active probe)".into(),
                )
            })?;

        if hs_pt.len() < 44 || &hs_pt[..4] != HANDSHAKE_MAGIC {
            return Err(ADAError::Network(
                "DpiMorpher v2 handshake magic invalid".into(),
            ));
        }
        let mut client_pk_bytes = [0u8; 32];
        client_pk_bytes.copy_from_slice(&hs_pt[4..36]);
        let client_ts = u64::from_be_bytes(
            hs_pt[36..44]
                .try_into()
                .map_err(|_| ADAError::Network("DpiMorpher v2 timestamp decode".into()))?,
        );
        let now_secs = unix_now_secs();
        if now_secs.abs_diff(client_ts) > HANDSHAKE_MAX_SKEW_SECS {
            return Err(ADAError::Network(
                "DpiMorpher v2 handshake timestamp outside 60s window".into(),
            ));
        }
        replay_cache.check_and_insert(client_salt, now_secs)?;

        let server_sk = X25519StaticSecret::random_from_rng(OsRng);
        let server_pk = X25519PublicKey::from(&server_sk);
        let server_pk_bytes = *server_pk.as_bytes();
        let client_pk = X25519PublicKey::from(client_pk_bytes);
        let dh = Zeroizing::new(*server_sk.diffie_hellman(&client_pk).as_bytes());
        if is_all_zero_key(&dh) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 non-contributory X25519 DH rejected".into(),
            ));
        }

        let mut server_salt = [0u8; 16];
        OsRng.fill_bytes(&mut server_salt);
        let mut both_salts = [0u8; 32];
        both_salts[..16].copy_from_slice(&client_salt);
        both_salts[16..].copy_from_slice(&server_salt);

        let mut server_aad = [0u8; 37];
        server_aad[..5].copy_from_slice(&tls_header);
        server_aad[5..37].copy_from_slice(&client_pk_bytes);

        let pt_len = HANDSHAKE_RECORD_BODY_LEN - 32;
        let mut sh_pt = vec![0u8; pt_len];
        sh_pt[..4].copy_from_slice(HANDSHAKE_MAGIC);
        sh_pt[4..36].copy_from_slice(&server_pk_bytes);
        OsRng.fill_bytes(&mut sh_pt[36..]);

        let (sh_key, sh_nonce) =
            hkdf_derive_aead_key_nonce(&both_salts, shared_secret, b"ada/dpi-morpher-v2/hs-s2c")?;
        let sh_cipher = ChaCha20Poly1305::new((&*sh_key).into());
        let sh_ct = sh_cipher
            .encrypt(
                AeadNonce::from_slice(&sh_nonce),
                Payload {
                    msg: &sh_pt,
                    aad: &server_aad,
                },
            )
            .map_err(|_| {
                ADAError::Crypto("DpiMorpher v2 server handshake encrypt failed".into())
            })?;

        let mut server_hello = Vec::with_capacity(5 + HANDSHAKE_RECORD_BODY_LEN);
        server_hello.extend_from_slice(&tls_header);
        server_hello.extend_from_slice(&server_salt);
        server_hello.extend_from_slice(&sh_ct);

        timeout(HANDSHAKE_IO_TIMEOUT, stream.write_all(&server_hello))
            .await
            .map_err(|_| ADAError::Network("DpiMorpher v2 server handshake write timeout".into()))?
            .map_err(|e| ADAError::Network(format!("DpiMorpher v2 server handshake write: {e}")))?;

        let mut ikm = Zeroizing::new([0u8; 64]);
        ikm[..32].copy_from_slice(shared_secret);
        ikm[32..].copy_from_slice(&*dh);
        let rx_key = hkdf_derive_key32(&both_salts, &*ikm, b"ada/dpi-morpher-v2/c2s")?;
        let tx_key = hkdf_derive_key32(&both_salts, &*ikm, b"ada/dpi-morpher-v2/s2c")?;

        Ok(Self {
            inner: stream,
            tx_key,
            rx_key,
            tx_seq: 0,
            rx_seq: 0,
            timing,
        })
    }

    /// Send an arbitrarily sized logical message (up to 4 MiB) fragmented into
    /// RFC 8446 §5.1 `<= 16_384`-byte AEAD TLS 1.3 records.
    pub async fn send(&mut self, plaintext: &[u8]) -> Result<()> {
        if plaintext.len() > MAX_MORPHED_PAYLOAD_BYTES {
            return Err(ADAError::Network(format!(
                "DpiMorpher v2 send payload {} exceeds limit {}",
                plaintext.len(),
                MAX_MORPHED_PAYLOAD_BYTES
            )));
        }

        let total_len = plaintext.len() as u32;
        let chunks: Vec<&[u8]> = if plaintext.is_empty() {
            vec![&[]]
        } else {
            plaintext.chunks(MAX_STREAM_CHUNK_BYTES).collect()
        };
        let total_chunks = chunks.len();
        let cipher = ChaCha20Poly1305::new((&*self.tx_key).into());

        for (frag_idx, chunk) in chunks.iter().enumerate() {
            let more = frag_idx + 1 < total_chunks;
            let flags = if more { FLAG_MORE_FRAGMENTS } else { 0u8 };
            let bucket_size = bucket_size_for_body_min(STREAM_RECORD_OVERHEAD + chunk.len())?;
            let pt_len = bucket_size - 16; // 16B Poly1305 tag

            let tls_header = [
                TLS13_APP_DATA_PREFIX[0],
                TLS13_APP_DATA_PREFIX[1],
                TLS13_APP_DATA_PREFIX[2],
                ((bucket_size >> 8) & 0xFF) as u8,
                (bucket_size & 0xFF) as u8,
            ];
            let seq = self.tx_seq;
            self.tx_seq = self
                .tx_seq
                .checked_add(1)
                .ok_or_else(|| ADAError::Crypto("DpiMorpher v2 tx sequence exhausted".into()))?;
            let aad = build_record_aad(&tls_header, seq);
            let nonce_bytes = seq_to_nonce(seq);

            let mut pt = Vec::with_capacity(pt_len);
            pt.push(flags);
            pt.extend_from_slice(&(frag_idx as u32).to_be_bytes());
            pt.extend_from_slice(&total_len.to_be_bytes());
            pt.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
            pt.extend_from_slice(chunk);
            let pad_len = pt_len - pt.len();
            if pad_len > 0 {
                let start = pt.len();
                pt.resize(pt_len, 0u8);
                OsRng.fill_bytes(&mut pt[start..]);
            }

            let ct = cipher
                .encrypt(
                    AeadNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: &pt,
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("DpiMorpher v2 record encrypt failed".into()))?;

            let mut record = Vec::with_capacity(5 + ct.len());
            record.extend_from_slice(&tls_header);
            record.extend_from_slice(&ct);
            self.inner
                .write_all(&record)
                .await
                .map_err(|e| ADAError::Network(e.to_string()))?;

            if more {
                let delay = self.timing.inter_record_delay_ms();
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
            }
        }
        Ok(())
    }

    /// Receive, authenticate, and reassemble a logical message from one or more
    /// `<= 16_384`-byte TLS 1.3 records.
    pub async fn recv(&mut self) -> Result<Vec<u8>> {
        let cipher = ChaCha20Poly1305::new((&*self.rx_key).into());
        let mut expected_frag = 0u32;
        let mut expected_total_len: Option<usize> = None;
        let mut assembled = Vec::new();

        loop {
            let mut tls_header = [0u8; 5];
            self.inner
                .read_exact(&mut tls_header)
                .await
                .map_err(|e| ADAError::Network(e.to_string()))?;

            if tls_header[..3] != TLS13_APP_DATA_PREFIX {
                return Err(ADAError::Network(
                    "DpiMorpher v2 invalid TLS 1.3 record header".into(),
                ));
            }
            let record_len = u16::from_be_bytes([tls_header[3], tls_header[4]]) as usize;
            if record_len < STREAM_RECORD_OVERHEAD || record_len > MAX_TLS13_RECORD_BODY {
                return Err(ADAError::Network(format!(
                    "DpiMorpher v2 record length {} outside RFC 8446 bounds",
                    record_len
                )));
            }

            let mut ct = vec![0u8; record_len];
            self.inner
                .read_exact(&mut ct)
                .await
                .map_err(|e| ADAError::Network(e.to_string()))?;

            let seq = self.rx_seq;
            self.rx_seq = self
                .rx_seq
                .checked_add(1)
                .ok_or_else(|| ADAError::Crypto("DpiMorpher v2 rx sequence exhausted".into()))?;
            let aad = build_record_aad(&tls_header, seq);
            let nonce_bytes = seq_to_nonce(seq);

            let pt = cipher
                .decrypt(
                    AeadNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: &ct,
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("DpiMorpher v2 record AEAD tag invalid".into()))?;

            if pt.len() < 11 {
                return Err(ADAError::Crypto(
                    "DpiMorpher v2 record body truncated".into(),
                ));
            }
            let flags = pt[0];
            let frag_idx = u32::from_be_bytes([pt[1], pt[2], pt[3], pt[4]]);
            let total_len = u32::from_be_bytes([pt[5], pt[6], pt[7], pt[8]]) as usize;
            let chunk_len = u16::from_be_bytes([pt[9], pt[10]]) as usize;

            if frag_idx != expected_frag {
                return Err(ADAError::Crypto(
                    "DpiMorpher v2 fragment index mismatch".into(),
                ));
            }
            if total_len > MAX_MORPHED_PAYLOAD_BYTES {
                return Err(ADAError::Network(
                    "DpiMorpher v2 message exceeds 4 MiB limit".into(),
                ));
            }
            if 11 + chunk_len > pt.len() {
                return Err(ADAError::Crypto(
                    "DpiMorpher v2 chunk length out of bounds".into(),
                ));
            }
            match expected_total_len {
                None => {
                    expected_total_len = Some(total_len);
                    assembled.reserve(total_len.min(65_536));
                }
                Some(prev) if prev != total_len => {
                    return Err(ADAError::Crypto(
                        "DpiMorpher v2 total_len mismatch across fragments".into(),
                    ));
                }
                Some(_) => {}
            }
            if assembled.len() + chunk_len > total_len {
                return Err(ADAError::Crypto("DpiMorpher v2 fragment overflow".into()));
            }
            assembled.extend_from_slice(&pt[11..11 + chunk_len]);

            let more = (flags & FLAG_MORE_FRAGMENTS) != 0;
            expected_frag = expected_frag.checked_add(1).ok_or_else(|| {
                ADAError::Crypto("DpiMorpher v2 fragment counter overflow".into())
            })?;
            if !more {
                break;
            }
        }

        if assembled.len() != expected_total_len.unwrap_or(0) {
            return Err(ADAError::Crypto(
                "DpiMorpher v2 incomplete message reassembly".into(),
            ));
        }
        Ok(assembled)
    }
}

/// Computes the Shannon entropy in bits per byte (0.0 to 8.0) of a byte slice.
pub fn calculate_shannon_entropy(data: &[u8]) -> f64 {
    if data.is_empty() {
        return 0.0;
    }
    let mut counts = [0usize; 256];
    for &b in data {
        counts[b as usize] += 1;
    }
    let len_f = data.len() as f64;
    let mut entropy = 0.0;
    for &c in &counts {
        if c > 0 {
            let p = c as f64 / len_f;
            entropy -= p * p.log2();
        }
    }
    entropy
}

/// Detected protocol classification produced by DPI traffic sniffer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DetectedProtocol {
    /// Valid TLS 1.2 / 1.3 Record (0x14..=0x18, 0x03, 0x01..=0x03)
    TlsRecord {
        content_type: u8,
        version: (u8, u8),
        record_len: usize,
    },
    /// Plaintext HTTP request (GET, POST, HEAD, OPTIONS)
    HttpPlaintext { method: String, path: String },
    /// WireGuard handshake initiation packet (type 0x01, 3 zero bytes, 148 bytes total)
    WireguardHandshake,
    /// BitTorrent P2P handshake (starts with \x13BitTorrent protocol)
    BitTorrentP2p,
    /// Raw unmasked QUIC Initial packet (0xC0..=0xFF with QUIC version)
    RawQuicInitial,
    /// High entropy (> 7.5 bits/byte) without valid TLS framing (Shadowsocks/VMess signature)
    UnstructuredHighEntropy,
    /// Structured or plain binary / unknown low-entropy payload
    UnknownPlaintext,
}

impl DetectedProtocol {
    /// Sniff protocol characteristics and heuristics from a raw packet.
    pub fn sniff(data: &[u8]) -> Self {
        if data.is_empty() {
            return DetectedProtocol::UnknownPlaintext;
        }

        if data.len() >= 5 {
            let ct = data[0];
            let v_major = data[1];
            let v_minor = data[2];
            if (20..=24).contains(&ct) && v_major == 0x03 && (1..=3).contains(&v_minor) {
                let declared_len = u16::from_be_bytes([data[3], data[4]]) as usize;
                return DetectedProtocol::TlsRecord {
                    content_type: ct,
                    version: (v_major, v_minor),
                    record_len: declared_len,
                };
            }
        }

        if data.len() == 148
            && data[0] == 0x01
            && data[1] == 0x00
            && data[2] == 0x00
            && data[3] == 0x00
        {
            return DetectedProtocol::WireguardHandshake;
        }

        if data.len() >= 20 && data.starts_with(b"\x13BitTorrent protocol") {
            return DetectedProtocol::BitTorrentP2p;
        }

        if data.starts_with(b"GET ")
            || data.starts_with(b"POST ")
            || data.starts_with(b"HEAD ")
            || data.starts_with(b"OPTIONS ")
        {
            let line = String::from_utf8_lossy(&data[..data.len().min(128)]);
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 {
                return DetectedProtocol::HttpPlaintext {
                    method: parts[0].to_string(),
                    path: parts[1].to_string(),
                };
            }
        }

        if data.len() >= 9 && (data[0] & 0x80) != 0 {
            let version = u32::from_be_bytes([data[1], data[2], data[3], data[4]]);
            if version == 0x00000001 || version == 0x6b333e36 || version == 0x709a50c4 {
                return DetectedProtocol::RawQuicInitial;
            }
        }

        let entropy = calculate_shannon_entropy(data);
        if entropy > 7.5 && data.len() >= 32 {
            DetectedProtocol::UnstructuredHighEntropy
        } else {
            DetectedProtocol::UnknownPlaintext
        }
    }
}

/// Verdict issued by the DPI censorship emulator when inspecting a packet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CensorVerdict {
    Pass {
        protocol: DetectedProtocol,
        entropy: f64,
    },
    Block {
        reason: String,
        detected: DetectedProtocol,
        entropy: f64,
    },
    TriggerActiveProbe {
        probe_type: ActiveProbeType,
        reason: String,
    },
}

/// Category of active probe dispatched by a censor middlebox (e.g. TSPU / GFW).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActiveProbeType {
    HttpGetProbe,
    TlsClientHelloProbe,
    RandomGarbageProbe,
}

/// Policy configuration for DPI censorship middlebox emulation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CensorPolicy {
    pub block_known_signatures: bool,
    pub block_unstructured_high_entropy: bool,
    pub enforce_packet_size_quantization: bool,
    pub high_entropy_threshold: f64,
    pub active_probing_enabled: bool,
}

impl Default for CensorPolicy {
    fn default() -> Self {
        Self {
            block_known_signatures: true,
            block_unstructured_high_entropy: true,
            enforce_packet_size_quantization: false,
            high_entropy_threshold: 7.5,
            active_probing_enabled: true,
        }
    }
}

/// DPI censorship emulator modeling modern middlebox inspection (TSPU / GFW).
#[derive(Clone, Debug, Default)]
pub struct DpiCensorEmulator {
    policy: CensorPolicy,
}

impl DpiCensorEmulator {
    pub fn new(policy: CensorPolicy) -> Self {
        Self { policy }
    }

    pub fn inspect_packet(&self, packet: &[u8]) -> CensorVerdict {
        if packet.is_empty() {
            return CensorVerdict::Pass {
                protocol: DetectedProtocol::UnknownPlaintext,
                entropy: 0.0,
            };
        }

        let entropy = calculate_shannon_entropy(packet);
        let detected = DetectedProtocol::sniff(packet);

        if self.policy.block_known_signatures {
            match &detected {
                DetectedProtocol::WireguardHandshake => {
                    return CensorVerdict::Block {
                        reason: "Signature match: WireGuard Handshake blocked by DPI".into(),
                        detected,
                        entropy,
                    };
                }
                DetectedProtocol::BitTorrentP2p => {
                    return CensorVerdict::Block {
                        reason: "Signature match: BitTorrent P2P protocol blocked by DPI".into(),
                        detected,
                        entropy,
                    };
                }
                DetectedProtocol::RawQuicInitial => {
                    return CensorVerdict::Block {
                        reason: "Signature match: Raw uncamouflaged QUIC protocol blocked by DPI"
                            .into(),
                        detected,
                        entropy,
                    };
                }
                _ => {}
            }
        }

        if self.policy.block_unstructured_high_entropy {
            if let DetectedProtocol::UnstructuredHighEntropy = detected {
                if self.policy.active_probing_enabled {
                    return CensorVerdict::TriggerActiveProbe {
                        probe_type: ActiveProbeType::TlsClientHelloProbe,
                        reason: format!(
                            "Unstructured high entropy ({:.2} bits/byte) without TLS record header -> trigger active probe",
                            entropy
                        ),
                    };
                } else {
                    return CensorVerdict::Block {
                        reason: format!(
                            "Unstructured high entropy ({:.2} bits/byte) blocked (suspected raw proxy)",
                            entropy
                        ),
                        detected,
                        entropy,
                    };
                }
            }
        }

        if let DetectedProtocol::TlsRecord { record_len, .. } = detected {
            if record_len > MAX_TLS13_RECORD_BODY {
                return CensorVerdict::Block {
                    reason: format!(
                        "TLS record length {} violates RFC 8446 max ({})",
                        record_len, MAX_TLS13_RECORD_BODY
                    ),
                    detected,
                    entropy,
                };
            }
            if packet.len() != 5 + record_len {
                return CensorVerdict::Block {
                    reason: format!(
                        "TLS record framing corrupted: declared {}, packet body {}",
                        record_len,
                        packet.len().saturating_sub(5)
                    ),
                    detected,
                    entropy,
                };
            }

            if self.policy.enforce_packet_size_quantization {
                let valid_bucket = [517, 1029, 2053, 3077, 4101]
                    .iter()
                    .any(|&b| b == packet.len())
                    || (packet.len() > 2053 && (packet.len() - 5) % 1024 == 0);
                if !valid_bucket {
                    return CensorVerdict::Block {
                        reason: format!(
                            "Packet length {} violates discrete bucket quantum policy",
                            packet.len()
                        ),
                        detected,
                        entropy,
                    };
                }
            }

            return CensorVerdict::Pass {
                protocol: detected,
                entropy,
            };
        }

        CensorVerdict::Pass {
            protocol: detected,
            entropy,
        }
    }
}

/// Result of evaluating an inbound packet with active probe defense.
#[derive(Clone, Debug, PartialEq)]
pub enum ProbeDefenseResult {
    ValidTraffic(Vec<u8>),
    DecoyResponse {
        probe_detected: String,
        response_bytes: Vec<u8>,
    },
    Drop {
        reason: String,
    },
}

/// Active probing defense system with AEAD-authenticated verification and
/// realistic decoy responses (Nginx / Cloudflare HTTP or RFC TLS Alerts).
#[derive(Clone, Debug)]
pub struct DpiProbeDefense {
    morpher: DpiMorpher,
    decoy_server_name: String,
}

impl DpiProbeDefense {
    pub fn new(morpher: DpiMorpher, decoy_server_name: &str) -> Self {
        Self {
            morpher,
            decoy_server_name: decoy_server_name.to_string(),
        }
    }

    pub fn inspect_probe(&self, packet: &[u8]) -> Option<ProbeDefenseResult> {
        let detected = DetectedProtocol::sniff(packet);
        match detected {
            DetectedProtocol::HttpPlaintext { method, path } => {
                let decoy_http = self.generate_http_decoy(&method, &path);
                Some(ProbeDefenseResult::DecoyResponse {
                    probe_detected: format!("HTTP {} {}", method, path),
                    response_bytes: decoy_http,
                })
            }
            DetectedProtocol::TlsRecord { content_type, .. }
                if content_type == 22 || content_type == 24 =>
            {
                let tls_alert_decoy = vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28];
                Some(ProbeDefenseResult::DecoyResponse {
                    probe_detected: "Active TLS Probe".into(),
                    response_bytes: tls_alert_decoy,
                })
            }
            DetectedProtocol::UnknownPlaintext | DetectedProtocol::UnstructuredHighEntropy => {
                let tls_alert_decoy = vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28];
                Some(ProbeDefenseResult::DecoyResponse {
                    probe_detected: "Active Binary Probe".into(),
                    response_bytes: tls_alert_decoy,
                })
            }
            _ => None,
        }
    }

    pub fn process_inbound(&self, packet: &[u8]) -> ProbeDefenseResult {
        if let Some(decoy) = self.inspect_probe(packet) {
            return decoy;
        }

        if packet.len() >= 5 + STATELESS_RECORD_OVERHEAD
            && packet.starts_with(&TLS13_APP_DATA_PREFIX)
        {
            if let Ok(unwrapped) = self.morpher.unwrap_bytes(packet) {
                return ProbeDefenseResult::ValidTraffic(unwrapped);
            }
        }

        ProbeDefenseResult::Drop {
            reason: "Unrecognized or unauthenticated traffic".into(),
        }
    }

    pub fn generate_http_decoy(&self, _method: &str, path: &str) -> Vec<u8> {
        let (status_code, body) = if path == "/" || path == "/index.html" {
            (
                "200 OK",
                "<!DOCTYPE html>\n<html>\n<head><title>Welcome</title></head>\n<body>\n<h1>Welcome to the server.</h1>\n<p>System operational.</p>\n</body>\n</html>\n",
            )
        } else {
            (
                "404 Not Found",
                "<!DOCTYPE html>\n<html>\n<head><title>404 Not Found</title></head>\n<body>\n<center><h1>404 Not Found</h1></center>\n<hr><center>nginx</center>\n</body>\n</html>\n",
            )
        };

        format!(
            "HTTP/1.1 {}\r\nServer: {}\r\nContent-Type: text/html; charset=UTF-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            status_code,
            self.decoy_server_name,
            body.len(),
            body
        )
        .into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_roundtrip() {
        let payload = b"hello ADA";
        let padded = apply_padding(payload, 64);
        let recovered = strip_padding(&padded).unwrap();
        assert_eq!(recovered, payload);
    }

    #[test]
    fn test_dpi_morpher_v2_roundtrip_and_auto_fragmentation() {
        let morpher = DpiMorpher::new("test-passphrase-ada-2026");

        for payload in [
            vec![],
            b"Top secret decentralised chat message".to_vec(),
            vec![0x42u8; 1500],
            vec![0xA5u8; 10_000],
            // Larger than 16 KiB RFC 8446 record limit -> MUST auto-fragment into <= 16384 B records!
            vec![0x5Au8; 75_000],
        ] {
            let wrapped = morpher.wrap_bytes(&payload).unwrap();

            // Verify every single TLS 1.3 record on the wire is strictly <= 16,384 bytes!
            let mut off = 0;
            let mut record_count = 0;
            while off < wrapped.len() {
                assert_eq!(&wrapped[off..off + 3], &[0x17, 0x03, 0x03]);
                let rec_len = u16::from_be_bytes([wrapped[off + 3], wrapped[off + 4]]) as usize;
                assert!(
                    rec_len <= MAX_TLS13_RECORD_BODY,
                    "record {} exceeded 16 KiB RFC 8446 limit: {}",
                    record_count,
                    rec_len
                );
                off += 5 + rec_len;
                record_count += 1;
            }
            assert_eq!(off, wrapped.len());
            if payload.len() > MAX_STATELESS_CHUNK_BYTES {
                assert!(
                    record_count >= 5,
                    "75KB payload must split into >= 5 TLS records"
                );
            }

            let unwrapped = morpher.unwrap_bytes(&wrapped).unwrap();
            assert_eq!(unwrapped, payload);
        }
    }

    #[test]
    fn test_dpi_morpher_v2_aead_rejects_any_bitflip_or_wrong_key_or_zero_key() {
        assert!(DpiMorpher::try_from_key([0u8; 32]).is_err());
        let zero = DpiMorpher::from_key([0u8; 32]);
        assert!(zero.wrap_bytes(b"hello").is_err());

        let alice = DpiMorpher::new("alice-secret");
        let eve = DpiMorpher::new("eve-different-secret");
        let mut wrapped = alice.wrap_bytes(b"Sensitive text").unwrap();

        // Wrong key MUST fail AEAD authentication (never return garbage!)
        assert!(eve.unwrap_bytes(&wrapped).is_err());

        // Single bitflip in ciphertext MUST fail AEAD authentication
        let idx = wrapped.len() / 2;
        wrapped[idx] ^= 0x01;
        assert!(alice.unwrap_bytes(&wrapped).is_err());
        wrapped[idx] ^= 0x01;

        // Single bitflip in TLS header length/type MUST fail (AAD bound)
        wrapped[0] = 0x16;
        assert!(alice.unwrap_bytes(&wrapped).is_err());
    }

    #[test]
    fn test_dpi_morpher_bucket_sizes() {
        let morpher = DpiMorpher::new("bucket-test");

        let w1 = morpher.wrap_bytes(&vec![0u8; 10]).unwrap();
        assert_eq!(w1.len(), 5 + 512);

        let w2 = morpher.wrap_bytes(&vec![0u8; 500]).unwrap();
        assert_eq!(w2.len(), 5 + 1024);

        let w3 = morpher.wrap_bytes(&vec![0u8; 1500]).unwrap();
        assert_eq!(w3.len(), 5 + 2048);

        let w4 = morpher.wrap_bytes(&vec![0u8; 2500]).unwrap();
        assert_eq!(w4.len(), 5 + 3072);
    }

    #[test]
    fn test_dpi_morpher_roundtrip_record() {
        #[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
        struct TestPacket {
            id: u64,
            sender: String,
            data: Vec<u8>,
        }

        let morpher = DpiMorpher::new("record-passphrase");
        let packet = TestPacket {
            id: 123456789,
            sender: "alice_peer".to_string(),
            data: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };

        let wrapped = morpher.wrap_record(&packet).unwrap();
        let unwrapped: TestPacket = morpher.unwrap_record(&wrapped).unwrap();
        assert_eq!(unwrapped, packet);
    }

    #[tokio::test]
    async fn test_dpi_morpher_v2_stream_fs_roundtrip_large_payload_and_replay_rejection() {
        let secret = [0x37u8; 32];
        let replay_cache = HandshakeReplayCache::default();

        // 1. Roundtrip including >64 KiB payload (90 KiB) over duplex stream
        let (client_io, server_io) = tokio::io::duplex(256 * 1024);
        let cache_clone = replay_cache.clone();
        let server_task = tokio::spawn(async move {
            let mut srv = DpiMorpherStream::accept_server(
                server_io,
                &secret,
                &cache_clone,
                TimingProfile::BurstSafe,
            )
            .await
            .expect("server handshake ok");
            let msg = srv.recv().await.expect("server recv large payload");
            assert_eq!(msg.len(), 90_000);
            srv.send(&msg).await.expect("server echo large payload");
        });

        let mut cli =
            DpiMorpherStream::connect_client(client_io, &secret, TimingProfile::BurstSafe)
                .await
                .expect("client handshake ok");
        let big = vec![0xCDu8; 90_000];
        cli.send(&big).await.expect("client send large payload");
        let echoed = cli.recv().await.expect("client recv echo");
        assert_eq!(echoed, big);
        server_task.await.unwrap();

        // 2. Active probe (HTTP GET / wrong key) must be rejected before server replies
        let (mut probe_cli, probe_srv) = tokio::io::duplex(4096);
        let cache_clone2 = replay_cache.clone();
        let probe_task = tokio::spawn(async move {
            DpiMorpherStream::accept_server(
                probe_srv,
                &secret,
                &cache_clone2,
                TimingProfile::BurstSafe,
            )
            .await
        });
        probe_cli
            .write_all(&[0x47u8; 5 + HANDSHAKE_RECORD_BODY_LEN])
            .await
            .unwrap();
        assert!(
            probe_task.await.unwrap().is_err(),
            "active probe must be rejected"
        );

        // 3. Replaying a captured valid client hello must be rejected by replay cache!
        let (cap_cli, mut cap_srv) = tokio::io::duplex(4096);
        let secret_copy = secret;
        let _cli_handle = tokio::spawn(async move {
            let _ =
                DpiMorpherStream::connect_client(cap_cli, &secret_copy, TimingProfile::BurstSafe)
                    .await;
        });
        let mut captured_hello = vec![0u8; 5 + HANDSHAKE_RECORD_BODY_LEN];
        cap_srv.read_exact(&mut captured_hello).await.unwrap();
        drop(cap_srv);

        // First presentation -> succeeds on server up to sending server hello
        let (mut replay1_cli, replay1_srv) = tokio::io::duplex(4096);
        replay1_cli.write_all(&captured_hello).await.unwrap();
        let first = DpiMorpherStream::accept_server(
            replay1_srv,
            &secret,
            &replay_cache,
            TimingProfile::BurstSafe,
        )
        .await;
        assert!(
            first.is_ok(),
            "first presentation of handshake must succeed"
        );

        // Second presentation (exact replay) -> MUST fail!
        let (mut replay2_cli, replay2_srv) = tokio::io::duplex(4096);
        replay2_cli.write_all(&captured_hello).await.unwrap();
        let second = DpiMorpherStream::accept_server(
            replay2_srv,
            &secret,
            &replay_cache,
            TimingProfile::BurstSafe,
        )
        .await;
        assert!(second.is_err(), "replayed handshake must be rejected");
    }

    #[test]
    fn test_dpi_censor_emulator_passes_dpi_morpher() {
        let emulator = DpiCensorEmulator::new(CensorPolicy {
            enforce_packet_size_quantization: true,
            ..Default::default()
        });
        let morpher = DpiMorpher::new("ada-network-secret");

        let secret_msg = b"Confidential mesh message across active DPI firewalls";
        let morphed_packet = morpher.wrap_bytes(secret_msg).unwrap();

        let entropy = calculate_shannon_entropy(&morphed_packet);
        assert!(entropy > 7.5);

        let verdict = emulator.inspect_packet(&morphed_packet);
        assert!(matches!(
            verdict,
            CensorVerdict::Pass {
                protocol: DetectedProtocol::TlsRecord {
                    content_type: 0x17,
                    ..
                },
                ..
            }
        ));
    }

    #[test]
    fn test_dpi_probe_defense_valid_and_decoys() {
        let morpher = DpiMorpher::new("defense-passphrase");
        let defense = DpiProbeDefense::new(morpher.clone(), "cloudflare");

        let payload = b"Authentic encrypted ADA telemetry";
        let frame = morpher.wrap_bytes(payload).unwrap();
        assert_eq!(
            defense.process_inbound(&frame),
            ProbeDefenseResult::ValidTraffic(payload.to_vec())
        );

        let http_probe = b"GET / HTTP/1.1\r\nHost: example.com\r\n\r\n";
        let result = defense
            .inspect_probe(http_probe)
            .expect("HTTP probe detected");
        assert!(matches!(result, ProbeDefenseResult::DecoyResponse { .. }));

        let raw_probe = [0x16, 0x03, 0x01, 0x00, 0x30, 0x01, 0x00, 0x00];
        let tls_res = defense
            .inspect_probe(&raw_probe)
            .expect("TLS probe detected");
        assert!(matches!(tls_res, ProbeDefenseResult::DecoyResponse { .. }));
    }
}
