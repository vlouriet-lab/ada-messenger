//! iroh unicast transport for cross-network DM delivery.
//!
//! ## Why iroh?
//!
//! - **Public relay infra** by n0 — no own server required
//! - **QUIC transport** — lower latency, runs on 443 (stealth)
//! - **Relay-first + hole-punch** — works through symmetric NAT
//! - **NodeId = Ed25519 public key** = ADA `PeerId` bytes — no extra exchange
//! - **Automatic discovery** via `PkarrPublisher` + `DnsDiscovery` on n0's
//!   public pkarr/DNS — peers find each other by NodeId alone
//!
//! ## Connection lifecycle
//!
//! iroh QUIC connections are long-lived and multiplexed.  Sending many messages
//! to the same peer should reuse the same underlying QUIC connection rather than
//! performing a new handshake + relay lookup each time.  `IrohTransport` keeps a
//! `conn_cache` keyed by NodeId bytes.  On cache hit the message is sent over an
//! already-established stream in ~1 ms; on cache miss the full connect (relay
//! lookup + QUIC handshake) runs once and the connection is cached.  On a stale
//! connection error the entry is evicted and exactly one reconnect is attempted.
//!
//! ## Fallback
//! If iroh send fails after retry, the message is queued in the offline relay
//! for automatic retry when the peer next comes online.

use crate::error::{ADAError, Result};
use iroh::address_lookup::{DnsAddressLookup, MdnsAddressLookup, PkarrPublisher};
use iroh::endpoint::Connection;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMap, RelayMode, RelayUrl, SecretKey,
    TransportAddr,
};
use n0_watcher::Watcher;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, RwLock};

/// ALPN protocol identifier for ADA direct messages over iroh.
/// Both DM (uni-stream) and Blob (bidi-stream) traffic share this connection;
/// the stream direction is how the two sub-protocols are distinguished.
pub const ADA_DM_ALPN: &[u8] = b"ada/dm/1.0";

/// Maximum size of a single DM message delivered over a uni-stream.
/// 4 MiB is sufficient for any text message + signaling payload.
/// A remote peer sending a larger frame is either buggy or malicious;
/// rejecting it prevents a single QUIC stream from exhausting mobile RAM.
const MAX_MSG_BYTES: usize = 4 * 1024 * 1024; // 4 MiB max DM size

/// Maximum blob size accepted over a bidi-stream.
/// 512 MiB is a generous upper bound for file attachments on mobile.
/// Raise at the operator level if large-file sharing is required.
const MAX_BLOB_BYTES: usize = 512 * 1024 * 1024; // 512 MiB

/// Timeout for reading blob length prefix from remote peer.
const BLOB_FETCH_HEADER_TIMEOUT: Duration = Duration::from_secs(30);
/// Lower/upper bounds for adaptive blob payload read timeout.
const BLOB_FETCH_MIN_TIMEOUT: Duration = Duration::from_secs(60);
const BLOB_FETCH_MAX_TIMEOUT: Duration = Duration::from_secs(1800); // 30 minutes
const BLOB_FETCH_ATTEMPTS: usize = 10;

/// Magic header for E2EE streaming Iroh Blobs (`ADA-BLOB-v1`).
pub const BLOB_E2EE_MAGIC: &[u8; 8] = b"ADABLB01";
/// Plaintext chunk size for streaming XChaCha20-Poly1305 blob encryption (64 KiB).
const BLOB_STREAM_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum concurrent outbound blob transfers served simultaneously.
const MAX_CONCURRENT_BLOB_SERVES: usize = 4;

/// Build the per-chunk 24-byte XChaCha20-Poly1305 nonce: `base_nonce(16) || chunk_idx(8 LE)`.
fn blob_chunk_nonce(base_nonce: &[u8; 16], chunk_idx: u64) -> [u8; 24] {
    let mut nonce = [0u8; 24];
    nonce[..16].copy_from_slice(base_nonce);
    nonce[16..24].copy_from_slice(&chunk_idx.to_le_bytes());
    nonce
}

/// Build the per-chunk AAD: `b"ADA-BLOB-v1" || chunk_idx(8 LE) || [is_final]`.
fn blob_chunk_aad(chunk_idx: u64, is_final: bool) -> [u8; 20] {
    let mut aad = [0u8; 20];
    aad[..11].copy_from_slice(b"ADA-BLOB-v1");
    aad[11..19].copy_from_slice(&chunk_idx.to_le_bytes());
    aad[19] = u8::from(is_final);
    aad
}

/// Encrypt an in-memory blob payload using chunked XChaCha20-Poly1305 (`ADABLB01`).
/// Returns `(ciphertext_bytes, ciphertext_blake3, plaintext_blake3)`.
pub fn encrypt_blob_bytes(
    plaintext: &[u8],
    key: &[u8; 32],
) -> Result<(Vec<u8>, [u8; 32], [u8; 32])> {
    use chacha20poly1305::aead::{Aead, Payload};
    use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
    use rand::RngCore;

    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| ADAError::Crypto(format!("blob cipher init: {}", e)))?;
    let mut base_nonce = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut base_nonce);

    let plaintext_hash = *blake3::hash(plaintext).as_bytes();
    let mut out = Vec::with_capacity(
        28 + plaintext.len() + (plaintext.len() / BLOB_STREAM_CHUNK_BYTES + 1) * 20,
    );
    out.extend_from_slice(BLOB_E2EE_MAGIC);
    out.extend_from_slice(&base_nonce);
    out.extend_from_slice(&(BLOB_STREAM_CHUNK_BYTES as u32).to_le_bytes());

    if plaintext.is_empty() {
        let nonce_bytes = blob_chunk_nonce(&base_nonce, 0);
        let aad = blob_chunk_aad(0, true);
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &[],
                    aad: &aad,
                },
            )
            .map_err(|_| ADAError::Crypto("blob chunk encrypt failed".into()))?;
        out.extend_from_slice(&(ct.len() as u32).to_le_bytes());
        out.extend_from_slice(&ct);
    } else {
        let total_chunks = plaintext.len().div_ceil(BLOB_STREAM_CHUNK_BYTES);
        for (idx, chunk) in plaintext.chunks(BLOB_STREAM_CHUNK_BYTES).enumerate() {
            let is_final = idx + 1 == total_chunks;
            let nonce_bytes = blob_chunk_nonce(&base_nonce, idx as u64);
            let aad = blob_chunk_aad(idx as u64, is_final);
            let ct = cipher
                .encrypt(
                    XNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: chunk,
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("blob chunk encrypt failed".into()))?;
            out.extend_from_slice(&(ct.len() as u32).to_le_bytes());
            out.extend_from_slice(&ct);
        }
    }

    let ciphertext_hash = *blake3::hash(&out).as_bytes();
    Ok((out, ciphertext_hash, plaintext_hash))
}

/// Decrypt an in-memory `ADABLB01` blob payload and verify `expected_plaintext_hash`.
pub fn decrypt_blob_bytes(
    ciphertext: &[u8],
    key: &[u8; 32],
    expected_plaintext_hash: &[u8; 32],
) -> Result<Vec<u8>> {
    use chacha20poly1305::aead::{Aead, Payload};
    use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};

    if ciphertext.len() < 28 || &ciphertext[..8] != BLOB_E2EE_MAGIC {
        return Err(ADAError::Crypto("Invalid encrypted blob header".into()));
    }
    let mut base_nonce = [0u8; 16];
    base_nonce.copy_from_slice(&ciphertext[8..24]);
    let chunk_size = u32::from_le_bytes(ciphertext[24..28].try_into().unwrap()) as usize;
    if chunk_size == 0 || chunk_size > 1024 * 1024 {
        return Err(ADAError::Crypto("Invalid encrypted blob chunk size".into()));
    }

    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| ADAError::Crypto(format!("blob cipher init: {}", e)))?;

    let mut pos = 28usize;
    let mut chunk_idx = 0u64;
    let mut plaintext = Vec::with_capacity(ciphertext.len().saturating_sub(28));
    let mut saw_final = false;

    while pos < ciphertext.len() {
        if pos + 4 > ciphertext.len() {
            return Err(ADAError::Crypto(
                "Truncated encrypted blob frame header".into(),
            ));
        }
        let frame_len = u32::from_le_bytes(ciphertext[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if frame_len < 16 || frame_len > chunk_size + 16 || pos + frame_len > ciphertext.len() {
            return Err(ADAError::Crypto(
                "Invalid encrypted blob frame length".into(),
            ));
        }
        let frame = &ciphertext[pos..pos + frame_len];
        pos += frame_len;
        let is_final = pos == ciphertext.len();
        let nonce_bytes = blob_chunk_nonce(&base_nonce, chunk_idx);
        let aad = blob_chunk_aad(chunk_idx, is_final);
        let pt_chunk = cipher
            .decrypt(
                XNonce::from_slice(&nonce_bytes),
                Payload {
                    msg: frame,
                    aad: &aad,
                },
            )
            .map_err(|_| ADAError::Crypto("Encrypted blob authentication failed".into()))?;
        plaintext.extend_from_slice(&pt_chunk);
        chunk_idx = chunk_idx.saturating_add(1);
        if is_final {
            saw_final = true;
        }
    }

    if !saw_final {
        return Err(ADAError::Crypto("Empty encrypted blob payload".into()));
    }
    let actual_pt_hash = *blake3::hash(&plaintext).as_bytes();
    if actual_pt_hash != *expected_plaintext_hash {
        return Err(ADAError::Crypto(
            "Decrypted blob plaintext hash mismatch".into(),
        ));
    }
    Ok(plaintext)
}

/// Stream-encrypt a file from `src_path` to `dst_path` in 64 KiB chunks (`O(1)` RAM).
/// Returns `(ciphertext_hash, plaintext_hash, ciphertext_size)`.
pub async fn encrypt_blob_file_streaming(
    src_path: &std::path::Path,
    dst_path: &std::path::Path,
    key: &[u8; 32],
) -> Result<([u8; 32], [u8; 32], u64)> {
    use chacha20poly1305::aead::{Aead, Payload};
    use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
    use rand::RngCore;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut src = tokio::fs::File::open(src_path)
        .await
        .map_err(|e| ADAError::Network(format!("open blob source: {}", e)))?;
    let total_plain_len = src
        .metadata()
        .await
        .map_err(|e| ADAError::Network(format!("stat blob source: {}", e)))?
        .len();
    if total_plain_len > MAX_BLOB_BYTES as u64 {
        return Err(ADAError::Network(format!(
            "blob source exceeds max size {} B",
            MAX_BLOB_BYTES
        )));
    }

    let mut dst = tokio::fs::File::create(dst_path)
        .await
        .map_err(|e| ADAError::Network(format!("create encrypted blob file: {}", e)))?;

    let cipher = XChaCha20Poly1305::new_from_slice(key)
        .map_err(|e| ADAError::Crypto(format!("blob cipher init: {}", e)))?;
    let mut base_nonce = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut base_nonce);

    let mut header = [0u8; 28];
    header[..8].copy_from_slice(BLOB_E2EE_MAGIC);
    header[8..24].copy_from_slice(&base_nonce);
    header[24..28].copy_from_slice(&(BLOB_STREAM_CHUNK_BYTES as u32).to_le_bytes());

    let mut pt_hasher = blake3::Hasher::new();
    let mut ct_hasher = blake3::Hasher::new();
    let mut ct_total = 0u64;

    dst.write_all(&header)
        .await
        .map_err(|e| ADAError::Network(format!("write blob header: {}", e)))?;
    ct_hasher.update(&header);
    ct_total += header.len() as u64;

    if total_plain_len == 0 {
        let nonce_bytes = blob_chunk_nonce(&base_nonce, 0);
        let aad = blob_chunk_aad(0, true);
        let ct = cipher
            .encrypt(
                XNonce::from_slice(&nonce_bytes),
                Payload {
                    msg: &[],
                    aad: &aad,
                },
            )
            .map_err(|_| ADAError::Crypto("blob empty chunk encrypt failed".into()))?;
        let len_le = (ct.len() as u32).to_le_bytes();
        dst.write_all(&len_le)
            .await
            .map_err(|e| ADAError::Network(format!("write blob len: {}", e)))?;
        dst.write_all(&ct)
            .await
            .map_err(|e| ADAError::Network(format!("write blob ct: {}", e)))?;
        ct_hasher.update(&len_le);
        ct_hasher.update(&ct);
        ct_total += 4 + ct.len() as u64;
    } else {
        let mut buf = vec![0u8; BLOB_STREAM_CHUNK_BYTES];
        let mut read_total = 0u64;
        let mut chunk_idx = 0u64;
        while read_total < total_plain_len {
            let mut filled = 0usize;
            while filled < buf.len() && (read_total + filled as u64) < total_plain_len {
                let n = src
                    .read(&mut buf[filled..])
                    .await
                    .map_err(|e| ADAError::Network(format!("read blob source: {}", e)))?;
                if n == 0 {
                    break;
                }
                filled += n;
            }
            if filled == 0 {
                break;
            }
            read_total += filled as u64;
            let is_final = read_total >= total_plain_len;
            pt_hasher.update(&buf[..filled]);

            let nonce_bytes = blob_chunk_nonce(&base_nonce, chunk_idx);
            let aad = blob_chunk_aad(chunk_idx, is_final);
            let ct = cipher
                .encrypt(
                    XNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: &buf[..filled],
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("blob stream encrypt failed".into()))?;
            let len_le = (ct.len() as u32).to_le_bytes();
            dst.write_all(&len_le)
                .await
                .map_err(|e| ADAError::Network(format!("write blob frame len: {}", e)))?;
            dst.write_all(&ct)
                .await
                .map_err(|e| ADAError::Network(format!("write blob frame ct: {}", e)))?;
            ct_hasher.update(&len_le);
            ct_hasher.update(&ct);
            ct_total += 4 + ct.len() as u64;
            chunk_idx = chunk_idx.saturating_add(1);
        }
    }

    dst.flush()
        .await
        .map_err(|e| ADAError::Network(format!("flush encrypted blob: {}", e)))?;
    Ok((
        *ct_hasher.finalize().as_bytes(),
        *pt_hasher.finalize().as_bytes(),
        ct_total,
    ))
}

/// Stream-decrypt an `ADABLB01` ciphertext file to `dst_path` in `O(1)` RAM, verifying
/// every Poly1305 tag, final-chunk flag, and full plaintext blake3 hash.
pub async fn decrypt_blob_file_streaming(
    src_path: &std::path::Path,
    dst_path: &std::path::Path,
    key: &[u8; 32],
    expected_plaintext_hash: &[u8; 32],
) -> Result<()> {
    use chacha20poly1305::aead::{Aead, Payload};
    use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let outcome: Result<()> = async {
        let mut src = tokio::fs::File::open(src_path)
            .await
            .map_err(|e| ADAError::Network(format!("open encrypted blob: {}", e)))?;
        let total_ct_len = src
            .metadata()
            .await
            .map_err(|e| ADAError::Network(format!("stat encrypted blob: {}", e)))?
            .len();
        if total_ct_len < 28 || total_ct_len > MAX_BLOB_BYTES as u64 {
            return Err(ADAError::Crypto(
                "Invalid encrypted blob file length".into(),
            ));
        }

        let mut header = [0u8; 28];
        src.read_exact(&mut header)
            .await
            .map_err(|e| ADAError::Crypto(format!("read encrypted blob header: {}", e)))?;
        if &header[..8] != BLOB_E2EE_MAGIC {
            return Err(ADAError::Crypto("Invalid encrypted blob magic".into()));
        }
        let mut base_nonce = [0u8; 16];
        base_nonce.copy_from_slice(&header[8..24]);
        let chunk_size = u32::from_le_bytes(header[24..28].try_into().unwrap()) as usize;
        if chunk_size == 0 || chunk_size > 1024 * 1024 {
            return Err(ADAError::Crypto("Invalid encrypted blob chunk size".into()));
        }

        let cipher = XChaCha20Poly1305::new_from_slice(key)
            .map_err(|e| ADAError::Crypto(format!("blob cipher init: {}", e)))?;
        let mut dst = tokio::fs::File::create(dst_path)
            .await
            .map_err(|e| ADAError::Network(format!("create decrypted dest file: {}", e)))?;

        let mut pt_hasher = blake3::Hasher::new();
        let mut pos = 28u64;
        let mut chunk_idx = 0u64;
        let mut saw_final = false;

        while pos < total_ct_len {
            let mut len_buf = [0u8; 4];
            src.read_exact(&mut len_buf)
                .await
                .map_err(|_| ADAError::Crypto("Truncated encrypted blob frame header".into()))?;
            let frame_len = u32::from_le_bytes(len_buf) as usize;
            pos += 4;
            if frame_len < 16
                || frame_len > chunk_size + 16
                || pos.saturating_add(frame_len as u64) > total_ct_len
            {
                return Err(ADAError::Crypto(
                    "Invalid encrypted blob frame length".into(),
                ));
            }
            let mut frame = vec![0u8; frame_len];
            src.read_exact(&mut frame)
                .await
                .map_err(|_| ADAError::Crypto("Truncated encrypted blob frame body".into()))?;
            pos += frame_len as u64;
            let is_final = pos == total_ct_len;

            let nonce_bytes = blob_chunk_nonce(&base_nonce, chunk_idx);
            let aad = blob_chunk_aad(chunk_idx, is_final);
            let pt = cipher
                .decrypt(
                    XNonce::from_slice(&nonce_bytes),
                    Payload {
                        msg: &frame,
                        aad: &aad,
                    },
                )
                .map_err(|_| ADAError::Crypto("Encrypted blob authentication failed".into()))?;
            pt_hasher.update(&pt);
            dst.write_all(&pt)
                .await
                .map_err(|e| ADAError::Network(format!("write decrypted blob: {}", e)))?;
            chunk_idx = chunk_idx.saturating_add(1);
            if is_final {
                saw_final = true;
            }
        }

        if !saw_final {
            return Err(ADAError::Crypto("Empty encrypted blob".into()));
        }
        let actual_pt_hash = *pt_hasher.finalize().as_bytes();
        if actual_pt_hash != *expected_plaintext_hash {
            return Err(ADAError::Crypto(
                "Decrypted blob plaintext hash mismatch".into(),
            ));
        }
        dst.flush()
            .await
            .map_err(|e| ADAError::Network(format!("flush decrypted blob: {}", e)))?;
        Ok(())
    }
    .await;

    if outcome.is_err() {
        let _ = tokio::fs::remove_file(dst_path).await;
    }
    outcome
}

/// Content-addressed blob payload (either in-memory or streamed from disk).
#[derive(Clone)]
pub enum BlobData {
    Memory(Vec<u8>),
    File(std::path::PathBuf),
}

/// Blob store entry with optional per-recipient TLS NodeId ACL.
#[derive(Clone)]
pub struct BlobEntry {
    pub data: BlobData,
    /// When `Some(peer)`, ONLY that TLS-authenticated iroh NodeId may fetch this blob.
    pub allowed_recipient: Option<[u8; 32]>,
    /// If `true`, `BlobData::File(path)` is a temporary encrypted file removed on eviction.
    pub delete_file_on_evict: bool,
}

pub type BlobStore = Arc<RwLock<HashMap<[u8; 32], BlobEntry>>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DiscoveryMode {
    N0Dns { mdns: bool },
    Disabled,
}

impl DiscoveryMode {
    fn label(self) -> &'static str {
        match self {
            Self::N0Dns { mdns: true } => "n0-dns+mdns",
            Self::N0Dns { mdns: false } => "n0-dns",
            Self::Disabled => "disabled",
        }
    }
}

/// Timeout for establishing an iroh QUIC connection on cache miss.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout covering `write_all` + `finish` on an already-open stream.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout for `read_to_end` on the receiver side.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum number of live QUIC connections kept in `conn_cache`.
///
/// When the cache exceeds this limit on a new connection insert, stale
/// (closed) entries are evicted first.  If no stale entries exist, the
/// oldest live connection is closed and removed to make room.  This bounds
/// memory usage for long-running nodes that communicate with many unique peers.
/// 128 is generous for a mobile app; raise for relay/bridge nodes if needed.
const MAX_CONN_CACHE_SIZE: usize = 128;

/// A message received on the iroh endpoint.
pub struct IrohMessage {
    /// Ed25519 public key of the sender (= their ADA `PeerId` bytes).
    /// Verified by iroh's TLS layer — not self-reported.
    pub from: [u8; 32],
    /// Raw wire bytes (bincode-encoded `EncryptedWire`).
    pub data: Vec<u8>,
}

/// Actual runtime transport route used for a peer's media/file session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaRouteKind {
    Relay,
    DirectP2p,
}

impl MediaRouteKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Relay => "relay",
            Self::DirectP2p => "direct_p2p",
        }
    }
}

/// Startup options for dual-circuit [`IrohTransport`].
#[derive(Clone, Debug)]
pub struct IrohStartOptions {
    /// Enable mDNS LAN discovery (forced off whenever `relay_only_circuit_a` or `global_relay_only` is true).
    pub enable_mdns: bool,
    /// User- or community-operated custom DERP relay URLs (`https://...`).
    pub custom_relay_urls: Vec<String>,
    /// Include default n0.computer DERP relays alongside `custom_relay_urls`.
    pub use_default_n0_relays: bool,
    /// Clear all IP transports on Circuit A (`.clear_ip_transports()`), guaranteeing zero IP leaks
    /// for text DMs, signaling, gossip, and background traffic.
    pub relay_only_circuit_a: bool,
    /// Global relay-only / strict privacy override (prevents Circuit B Direct Endpoint from starting).
    pub global_relay_only: bool,
}

impl Default for IrohStartOptions {
    fn default() -> Self {
        Self {
            enable_mdns: false,
            custom_relay_urls: Vec::new(),
            use_default_n0_relays: true,
            relay_only_circuit_a: true,
            global_relay_only: false,
        }
    }
}

const MAX_RELAY_URL_LEN: usize = 512;

fn is_forbidden_relay_host(host_lower: &str) -> bool {
    let bare = host_lower.trim_matches(|c| c == '[' || c == ']');
    if bare.is_empty() {
        return true;
    }
    // Reject IPv4 / IPv6 literal hosts (prevents SSRF to arbitrary IPs, loopback, RFC1918, link-local).
    if bare.parse::<std::net::IpAddr>().is_ok() {
        return true;
    }
    // Reject single-label hosts or numeric-only labels (e.g. `localhost`, `2130706433`, `0x7f000001`).
    if !bare.contains('.') {
        return true;
    }
    let Some(tld) = bare.rsplit('.').next() else {
        return true;
    };
    if tld.len() < 2 || !tld.chars().all(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    // Reject local/private DNS suffixes.
    if bare == "localhost"
        || bare.ends_with(".localhost")
        || bare.ends_with(".local")
        || bare.ends_with(".localdomain")
        || bare.ends_with(".internal")
        || bare.ends_with(".home.arpa")
        || bare.ends_with(".lan")
        || bare.ends_with(".intranet")
        || bare.ends_with(".corp")
    {
        return true;
    }
    false
}

fn is_trusted_n0_relay_host(host_lower: &str) -> bool {
    host_lower == "relay.iroh.network"
        || host_lower.ends_with(".relay.iroh.network")
        || host_lower == "iroh.link"
        || host_lower.ends_with(".iroh.link")
}

/// Validate a user- or community-configured custom DERP relay URL.
///
/// Requires `https://`, rejects embedded credentials, IP literals, loopback,
/// single-label hosts, and private/local suffixes (anti-SSRF).
pub fn validate_custom_relay_url(url_str: &str) -> Result<RelayUrl> {
    let trimmed = url_str.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_RELAY_URL_LEN {
        return Err(ADAError::Network("invalid relay URL length".into()));
    }
    let relay_url: RelayUrl = trimmed
        .parse()
        .map_err(|e| ADAError::Network(format!("invalid relay URL '{}': {}", trimmed, e)))?;
    if relay_url.scheme() != "https" {
        return Err(ADAError::Network(format!(
            "relay URL must use https:// (got '{}')",
            relay_url.scheme()
        )));
    }
    if !relay_url.username().is_empty() || relay_url.password().is_some() {
        return Err(ADAError::Network(
            "relay URL must not contain embedded credentials".into(),
        ));
    }
    let host = relay_url
        .host_str()
        .ok_or_else(|| ADAError::Network("relay URL missing host".into()))?;
    let host_lower = host.to_ascii_lowercase();
    if is_forbidden_relay_host(&host_lower) {
        return Err(ADAError::Network(format!(
            "relay URL host '{}' is forbidden (IP literals and local/private hosts rejected)",
            host
        )));
    }
    Ok(relay_url)
}

/// Validate an untrusted peer-supplied relay hint (`IrohHint` or `PublicBundle.relay_url`).
///
/// In addition to [`validate_custom_relay_url`], enforces an allowlist: only trusted
/// default n0 relay domains (`*.relay.iroh.network` / `*.iroh.link`) OR hosts matching
/// the user's own configured custom/community relays are accepted. This closes SSRF and
/// IP-probing attacks via malicious `IrohHint` messages.
pub fn validate_peer_relay_hint(
    url_str: &str,
    allowed_custom_relays: &[RelayUrl],
) -> Result<RelayUrl> {
    let relay_url = validate_custom_relay_url(url_str)?;
    let host_lower = relay_url
        .host_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let port = relay_url.port_or_known_default();

    let matches_custom = allowed_custom_relays.iter().any(|allowed| {
        allowed
            .host_str()
            .map(|h| h.eq_ignore_ascii_case(&host_lower))
            .unwrap_or(false)
            && allowed.port_or_known_default() == port
    });

    if is_trusted_n0_relay_host(&host_lower) || matches_custom {
        Ok(relay_url)
    } else {
        Err(ADAError::Network(format!(
            "peer relay hint '{}' is not in trusted/custom relay allowlist",
            host_lower
        )))
    }
}

fn build_relay_mode(custom_relays: &[RelayUrl], use_default_n0_relays: bool) -> RelayMode {
    if custom_relays.is_empty() {
        return RelayMode::Default;
    }
    let map = if use_default_n0_relays {
        let m = RelayMode::Default.relay_map();
        for url in custom_relays {
            m.insert(url.clone(), Arc::new(RelayConfig::from(url.clone())));
        }
        m
    } else {
        RelayMap::from_iter(custom_relays.iter().cloned())
    };
    RelayMode::Custom(map)
}

#[derive(Clone, Debug)]
struct DirectPeerTarget {
    remote_ephemeral_id: [u8; 32],
    relay_url: Option<RelayUrl>,
}

/// Circuit B: lazily bound direct P2P endpoint with an ephemeral NodeId.
/// Never publishes direct IPs to Pkarr DNS and is torn down as soon as no peer
/// holds an active mutually-consented media/file direct grant.
struct DirectCircuit {
    endpoint: Endpoint,
    ephemeral_node_id: [u8; 32],
    conn_cache: RwLock<HashMap<[u8; 32], Connection>>,
}

/// iroh transport handle (Dual-Circuit Anti-Deanon IP Shield v2).
///
/// - **Circuit A (`endpoint`)**: Relay-Only endpoint (`.clear_ip_transports()` in production)
///   for all text DMs, signaling, `iroh-gossip`, background sync, and relay-only media/files.
///   Never advertises or dials direct IP addresses.
/// - **Circuit B (`direct_circuit`)**: Lazy on-demand Direct Endpoint bound with a fresh
///   ephemeral `SecretKey` ONLY when an active call/file session has mutual direct P2P consent
///   and global `relay_only` is off. Never advertises IPs to public Pkarr DNS and tears down
///   automatically once grants end.
pub struct IrohTransport {
    endpoint: Endpoint,
    relay_only_circuit_a: bool,
    /// Cached Circuit A connections keyed by remote EndpointId bytes.
    conn_cache: RwLock<HashMap<[u8; 32], Connection>>,
    /// Content-addressed blob store for Iroh Blobs transfers.
    pub blob_store: BlobStore,
    /// Shared semaphore bounding concurrent outbound blob transfers across Circuits A & B.
    blob_serve_semaphore: Arc<tokio::sync::Semaphore>,
    /// Inbound message channel shared by Circuits A & B.
    inbound_tx: mpsc::Sender<IrohMessage>,
    /// Direct socket addresses registered via `add_peer_addr()` (tests/LAN only).
    peer_addrs: RwLock<HashMap<[u8; 32], std::net::SocketAddr>>,
    /// Validated relay hints learned from peers via `IrohHint` / saved bundles.
    peer_relays: RwLock<HashMap<[u8; 32], RelayUrl>>,
    /// Set of real PeerIds currently authorized for Circuit B direct media/file transfer.
    pub trusted_direct_peers: Arc<RwLock<HashSet<[u8; 32]>>>,
    /// Authorized Circuit B targets: real `PeerId` -> remote ephemeral `NodeId` + optional relay hint.
    direct_peer_routes: Arc<RwLock<HashMap<[u8; 32], DirectPeerTarget>>>,
    /// Reverse ACL map for Circuit B accept loop: remote ephemeral `NodeId` -> authenticated real `PeerId`.
    direct_peer_by_ephemeral: Arc<RwLock<HashMap<[u8; 32], [u8; 32]>>>,
    /// Lazily initialized Circuit B Direct Endpoint (`None` whenever no direct sessions are active).
    direct_circuit: Arc<RwLock<Option<Arc<DirectCircuit>>>>,
    /// Global relay-only / strict privacy override (blocks Circuit B creation & tears it down).
    global_relay_only: Arc<AtomicBool>,
    /// User/community custom DERP relays active in this transport's RelayMap.
    custom_relays: Arc<RwLock<Vec<RelayUrl>>>,
    /// Whether default n0.computer DERP relays remain enabled in RelayMap.
    use_default_n0_relays: Arc<AtomicBool>,
    /// Gossip subsystem for group messaging and call signaling overlay (always on Circuit A).
    pub gossip: iroh_gossip::net::Gossip,
}

impl IrohTransport {
    fn connection_is_alive(connection: &Connection) -> bool {
        connection.close_reason().is_none()
    }

    async fn invalidate_connection(&self, peer_id: &[u8; 32]) {
        self.conn_cache.write().await.remove(peer_id);
    }

    async fn bind_endpoint(
        secret_key: SecretKey,
        discovery_mode: DiscoveryMode,
        relay_mode: RelayMode,
        relay_only_circuit_a: bool,
    ) -> Result<Endpoint> {
        let mut builder = Endpoint::builder()
            .secret_key(secret_key)
            .relay_mode(relay_mode)
            .alpns(vec![
                ADA_DM_ALPN.to_vec(),
                crate::network::gossip::GOSSIP_ALPN.to_vec(),
            ])
            .clear_address_lookup();

        if relay_only_circuit_a {
            // Circuit A: remove all IP transports so zero direct IPs are bound,
            // dialed, accepted, or published to Pkarr DNS.
            builder = builder.clear_ip_transports();
        }

        let bind_result = match discovery_mode {
            DiscoveryMode::N0Dns { mdns } => {
                builder = builder
                    .address_lookup(PkarrPublisher::n0_dns())
                    .address_lookup(DnsAddressLookup::n0_dns());
                if mdns && !relay_only_circuit_a {
                    builder = builder.address_lookup(MdnsAddressLookup::builder());
                    tracing::info!("iroh: mDNS address lookup enabled");
                }
                builder.bind().await
            }
            DiscoveryMode::Disabled => builder.bind().await,
        };

        bind_result.map_err(|e| {
            ADAError::Network(format!(
                "iroh bind (discovery={}, relay_only_circuit_a={}): {}",
                discovery_mode.label(),
                relay_only_circuit_a,
                e
            ))
        })
    }

    async fn spawn_connection_stream_loop(
        conn: Connection,
        peer_id_bytes: [u8; 32],
        tx: mpsc::Sender<IrohMessage>,
        blob_store: BlobStore,
        blob_sem: Arc<tokio::sync::Semaphore>,
    ) {
        // Loop over uni- and bi-directional streams from this peer.
        // Uni-streams carry DMs/WebRTC proxy frames; bidi-streams carry blob fetch requests.
        loop {
            tokio::select! {
                result = conn.accept_uni() => match result {
                    Ok(mut recv) => {
                        let tx2 = tx.clone();
                        tokio::spawn(async move {
                            match tokio::time::timeout(
                                READ_TIMEOUT,
                                recv.read_to_end(MAX_MSG_BYTES),
                            ).await {
                                Ok(Ok(data)) if !data.is_empty() => {
                                    tracing::debug!(
                                        "iroh recv {} B from {}",
                                        data.len(),
                                        hex::encode(peer_id_bytes)
                                    );
                                    let _ = tx2.send(IrohMessage {
                                        from: peer_id_bytes,
                                        data,
                                    }).await;
                                }
                                Ok(Ok(_)) => {}
                                Ok(Err(e)) => {
                                    tracing::debug!("iroh stream read error: {}", e);
                                }
                                Err(_) => {
                                    tracing::debug!(
                                        "iroh read_to_end timeout from {}",
                                        hex::encode(peer_id_bytes)
                                    );
                                }
                            }
                        });
                    }
                    Err(_) => break,
                },
                result = conn.accept_bi() => match result {
                    Ok((mut send, mut recv)) => {
                        let blob_store2 = blob_store.clone();
                        let blob_sem2 = blob_sem.clone();
                        tokio::spawn(async move {
                            let Ok(Ok(_permit)) = tokio::time::timeout(
                                Duration::from_secs(10),
                                blob_sem2.acquire_owned(),
                            ).await else {
                                let _ = send.write_all(&0u64.to_le_bytes()).await;
                                let _ = send.finish();
                                return;
                            };
                            let mut hash_buf = [0u8; 32];
                            if tokio::time::timeout(
                                Duration::from_secs(10),
                                recv.read_exact(&mut hash_buf),
                            ).await.is_err() {
                                return;
                            }
                            let entry = blob_store2.read().await.get(&hash_buf).cloned();
                            let Some(entry) = entry else {
                                let _ = send.write_all(&0u64.to_le_bytes()).await;
                                let _ = send.finish();
                                tracing::debug!(
                                    "iroh blob not found hash={}",
                                    hex::encode(hash_buf)
                                );
                                return;
                            };
                            // Recipient ACL: only the authorized TLS NodeId may fetch this blob.
                            if let Some(allowed) = entry.allowed_recipient {
                                if allowed != peer_id_bytes {
                                    tracing::warn!(
                                        "iroh blob ACL denied: requester={} != allowed={} hash={}",
                                        hex::encode(peer_id_bytes),
                                        hex::encode(allowed),
                                        hex::encode(hash_buf)
                                    );
                                    let _ = send.write_all(&0u64.to_le_bytes()).await;
                                    let _ = send.finish();
                                    return;
                                }
                            }
                            match entry.data {
                                BlobData::Memory(data) => {
                                    if data.len() > MAX_BLOB_BYTES {
                                        let _ = send.write_all(&0u64.to_le_bytes()).await;
                                        let _ = send.finish();
                                        return;
                                    }
                                    let actual_hash = *blake3::hash(&data).as_bytes();
                                    if actual_hash != hash_buf {
                                        tracing::error!(
                                            "iroh blob hash mismatch: requested={} actual={} — refusing to serve",
                                            hex::encode(hash_buf),
                                            hex::encode(actual_hash),
                                        );
                                        let _ = send.write_all(&0u64.to_le_bytes()).await;
                                        let _ = send.finish();
                                        return;
                                    }
                                    let _ = send.write_all(&(data.len() as u64).to_le_bytes()).await;
                                    let _ = send.write_all(&data).await;
                                    let _ = send.finish();
                                    tracing::debug!(
                                        "iroh blob served {} B hash={}",
                                        data.len(), hex::encode(hash_buf)
                                    );
                                }
                                BlobData::File(path) => {
                                    use tokio::io::{AsyncReadExt, AsyncSeekExt};
                                    let Ok(mut file) = tokio::fs::File::open(&path).await else {
                                        let _ = send.write_all(&0u64.to_le_bytes()).await;
                                        let _ = send.finish();
                                        return;
                                    };
                                    let file_len = match file.metadata().await {
                                        Ok(m) if m.len() > 0 && m.len() <= MAX_BLOB_BYTES as u64 => m.len(),
                                        _ => {
                                            let _ = send.write_all(&0u64.to_le_bytes()).await;
                                            let _ = send.finish();
                                            return;
                                        }
                                    };
                                    let mut hasher = blake3::Hasher::new();
                                    let mut buf = vec![0u8; BLOB_STREAM_CHUNK_BYTES];
                                    let mut hashed_bytes = 0u64;
                                    loop {
                                        match file.read(&mut buf).await {
                                            Ok(0) => break,
                                            Ok(n) => {
                                                hasher.update(&buf[..n]);
                                                hashed_bytes += n as u64;
                                            }
                                            Err(_) => {
                                                let _ = send.write_all(&0u64.to_le_bytes()).await;
                                                let _ = send.finish();
                                                return;
                                            }
                                        }
                                    }
                                    let actual_hash = *hasher.finalize().as_bytes();
                                    if actual_hash != hash_buf || hashed_bytes != file_len {
                                        tracing::error!(
                                            "iroh blob file hash mismatch: requested={} actual={} path={:?}",
                                            hex::encode(hash_buf),
                                            hex::encode(actual_hash),
                                            path,
                                        );
                                        let _ = send.write_all(&0u64.to_le_bytes()).await;
                                        let _ = send.finish();
                                        return;
                                    }
                                    if file.seek(std::io::SeekFrom::Start(0)).await.is_err() {
                                        let _ = send.write_all(&0u64.to_le_bytes()).await;
                                        let _ = send.finish();
                                        return;
                                    }
                                    if send.write_all(&file_len.to_le_bytes()).await.is_err() {
                                        return;
                                    }
                                    loop {
                                        match file.read(&mut buf).await {
                                            Ok(0) => break,
                                            Ok(n) => {
                                                if tokio::time::timeout(
                                                    WRITE_TIMEOUT,
                                                    send.write_all(&buf[..n]),
                                                ).await.is_err() {
                                                    return;
                                                }
                                            }
                                            Err(_) => return,
                                        }
                                    }
                                    let _ = send.finish();
                                    tracing::debug!(
                                        "iroh blob streamed file {} B hash={}",
                                        file_len, hex::encode(hash_buf)
                                    );
                                }
                            }
                        });
                    }
                    Err(_) => break,
                },
            }
        }
    }

    async fn start_internal(
        secret_key: SecretKey,
        discovery_mode: DiscoveryMode,
        options: IrohStartOptions,
    ) -> Result<(Self, mpsc::Receiver<IrohMessage>)> {
        let (tx, rx) = mpsc::channel::<IrohMessage>(256);

        let mut parsed_custom_relays = Vec::new();
        for raw_url in &options.custom_relay_urls {
            match validate_custom_relay_url(raw_url) {
                Ok(parsed) => {
                    if !parsed_custom_relays.contains(&parsed) {
                        parsed_custom_relays.push(parsed);
                    }
                }
                Err(e) => {
                    tracing::warn!("iroh: ignoring invalid custom relay '{}': {}", raw_url, e);
                }
            }
        }
        let use_default_n0 = options.use_default_n0_relays || parsed_custom_relays.is_empty();
        let relay_mode = build_relay_mode(&parsed_custom_relays, use_default_n0);

        let endpoint = Self::bind_endpoint(
            secret_key,
            discovery_mode,
            relay_mode,
            options.relay_only_circuit_a,
        )
        .await?;
        let mut hyparview = iroh_gossip::proto::HyparviewConfig::default();
        // Stage 5: Doze-tuned HyParView shuffle interval (20s vs 60s default) so mobile
        // peers heal stale overlay views promptly after Doze without excessive churn.
        hyparview.shuffle_interval = std::time::Duration::from_secs(20);
        hyparview.neighbor_request_timeout = std::time::Duration::from_secs(2);
        let gossip = iroh_gossip::net::Gossip::builder()
            .max_message_size(256 * 1024)
            .membership_config(hyparview)
            .spawn(endpoint.clone());

        let trusted_direct_peers = Arc::new(RwLock::new(HashSet::new()));
        let direct_peer_routes = Arc::new(RwLock::new(HashMap::new()));
        let direct_peer_by_ephemeral = Arc::new(RwLock::new(HashMap::new()));
        let trusted_for_accept = trusted_direct_peers.clone();

        let blob_store: BlobStore = Arc::new(RwLock::new(HashMap::new()));
        let blob_serve_semaphore =
            Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_BLOB_SERVES));
        let ep = endpoint.clone();
        let tx_accept = tx.clone();
        let blob_store_srv = blob_store.clone();
        let blob_sem_srv = blob_serve_semaphore.clone();
        let gossip_srv = gossip.clone();
        let enforce_circuit_a_relay_only = options.relay_only_circuit_a;
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let tx = tx_accept.clone();
                let blob_store = blob_store_srv.clone();
                let blob_sem = blob_sem_srv.clone();
                let gossip_srv2 = gossip_srv.clone();
                let trusted_check = trusted_for_accept.clone();
                tokio::spawn(async move {
                    let conn = match incoming.await {
                        Ok(c) => c,
                        Err(e) => {
                            tracing::debug!("iroh incoming conn error: {}", e);
                            return;
                        }
                    };
                    let node_id_bytes = *conn.remote_id().as_bytes();
                    // Defense in depth: Circuit A never permits direct IP connections in production;
                    // in test mode (`!enforce_circuit_a_relay_only`), untrusted direct connections
                    // remain rejected as well.
                    let paths = conn.paths().get();
                    let is_direct = paths.iter().any(|p| {
                        p.is_selected() && matches!(p.remote_addr(), TransportAddr::Ip(_))
                    });
                    if is_direct {
                        let allowed_in_test_mode = !enforce_circuit_a_relay_only
                            && trusted_check.read().await.contains(&node_id_bytes);
                        if !allowed_in_test_mode {
                            tracing::warn!(
                                "iroh: rejecting direct IP connection on Circuit A from {}",
                                hex::encode(node_id_bytes)
                            );
                            conn.close(1u32.into(), b"circuit-a-relay-only");
                            return;
                        }
                    }

                    if conn.alpn() == crate::network::gossip::GOSSIP_ALPN {
                        if let Err(e) = gossip_srv2.handle_connection(conn).await {
                            tracing::debug!("iroh gossip handle_connection error: {}", e);
                        }
                        return;
                    }

                    Self::spawn_connection_stream_loop(
                        conn,
                        node_id_bytes,
                        tx,
                        blob_store,
                        blob_sem,
                    )
                    .await;
                });
            }
        });

        let node_id = *endpoint.id().as_bytes();
        tracing::info!(
            "iroh Circuit A ready - NodeId {} discovery={} relay_only_circuit_a={} custom_relays={} default_n0={}",
            hex::encode(node_id),
            discovery_mode.label(),
            options.relay_only_circuit_a,
            parsed_custom_relays.len(),
            use_default_n0,
        );

        Ok((
            IrohTransport {
                endpoint,
                relay_only_circuit_a: options.relay_only_circuit_a,
                conn_cache: RwLock::new(HashMap::new()),
                blob_store,
                blob_serve_semaphore,
                inbound_tx: tx,
                peer_addrs: RwLock::new(HashMap::new()),
                peer_relays: RwLock::new(HashMap::new()),
                trusted_direct_peers,
                direct_peer_routes,
                direct_peer_by_ephemeral,
                direct_circuit: Arc::new(RwLock::new(None)),
                global_relay_only: Arc::new(AtomicBool::new(options.global_relay_only)),
                custom_relays: Arc::new(RwLock::new(parsed_custom_relays)),
                use_default_n0_relays: Arc::new(AtomicBool::new(use_default_n0)),
                gossip,
            },
            rx,
        ))
    }

    /// Start the dual-circuit iroh transport with explicit [`IrohStartOptions`].
    pub async fn start_with_options(
        secret_key: SecretKey,
        options: IrohStartOptions,
    ) -> Result<(Self, mpsc::Receiver<IrohMessage>)> {
        let mdns = options.enable_mdns && !options.relay_only_circuit_a && !options.global_relay_only;
        match Self::start_internal(
            secret_key.clone(),
            DiscoveryMode::N0Dns { mdns },
            options.clone(),
        )
        .await
        {
            Ok(started) => Ok(started),
            Err(discovery_error) => {
                tracing::warn!(
                    "iroh startup with pkarr/DNS discovery failed: {}. retrying with discovery disabled",
                    discovery_error
                );
                Self::start_internal(secret_key, DiscoveryMode::Disabled, options)
                    .await
                    .map_err(|fallback_error| {
                        ADAError::Network(format!(
                            "iroh startup failed with discovery ({}) and without discovery ({})",
                            discovery_error, fallback_error
                        ))
                    })
            }
        }
    }

    /// Start the iroh endpoint in production Anti-Deanon IP Shield v2 mode
    /// (Circuit A Relay-Only, Circuit B lazy on-demand).
    pub async fn start(
        secret_key: SecretKey,
        enable_mdns: bool,
    ) -> Result<(Self, mpsc::Receiver<IrohMessage>)> {
        Self::start_with_options(
            secret_key,
            IrohStartOptions {
                enable_mdns,
                ..IrohStartOptions::default()
            },
        )
        .await
    }

    // -- Test helpers ---------------------------------------------------------

    /// Start an iroh endpoint **without** pkarr/DNS discovery (local loopback tests).
    #[cfg(any(test, feature = "test-helpers"))]
    pub async fn start_no_discovery(
        secret_key: SecretKey,
    ) -> crate::error::Result<(Self, tokio::sync::mpsc::Receiver<IrohMessage>)> {
        Self::start_internal(
            secret_key,
            DiscoveryMode::Disabled,
            IrohStartOptions {
                enable_mdns: false,
                custom_relay_urls: Vec::new(),
                use_default_n0_relays: true,
                relay_only_circuit_a: false,
                global_relay_only: false,
            },
        )
        .await
    }

    /// Returns the 32-byte NodeId (= ADA PeerId bytes) for this endpoint.
    pub fn node_id_bytes(&self) -> [u8; 32] {
        *self.endpoint.id().as_bytes()
    }

    /// Returns the local UDP socket address bound by this endpoint.
    ///
    /// Useful in tests to obtain the direct address for [`add_peer_addr`].
    pub fn bound_socket(&self) -> std::net::SocketAddr {
        let bound = self.endpoint.bound_sockets();
        bound
            .iter()
            .copied()
            .find(|addr| addr.is_ipv4())
            .or_else(|| bound.first().copied())
            .expect("iroh endpoint should bind at least one socket")
    }

    /// Pre-register a peer's direct socket address so connections can be
    /// established without DNS/pkarr discovery.
    ///
    /// Call this with the address returned by the remote endpoint's
    /// [`bound_socket`] before calling [`send`].
    pub fn add_peer_addr(
        &self,
        peer_id: &[u8; 32],
        addr: std::net::SocketAddr,
    ) -> crate::error::Result<()> {
        EndpointId::from_bytes(peer_id)
            .map_err(|e| crate::error::ADAError::Network(format!("invalid EndpointId: {}", e)))?;
        // Store the address locally so get_or_connect() can pass it
        // explicitly to endpoint.connect(), bypassing address lookup.
        if let Ok(mut map) = self.peer_addrs.try_write() {
            map.insert(*peer_id, addr);
        }
        Ok(())
    }

    // -- Connectivity helpers --------------------------------------------------

    /// Returns `true` if a live QUIC connection to `peer_id` is cached.
    /// Cache hit > `send()` will be near-instant (no new DNS lookup/handshake).
    pub async fn is_connected(&self, peer_id: &[u8; 32]) -> bool {
        {
            let cache = self.conn_cache.read().await;
            if let Some(connection) = cache.get(peer_id) {
                if Self::connection_is_alive(connection) {
                    return true;
                }
            } else {
                return false;
            }
        }

        self.invalidate_connection(peer_id).await;
        false
    }

    /// Returns the set of peer IDs that currently have a cached QUIC connection.
    pub async fn connected_peer_ids(&self) -> std::collections::HashSet<[u8; 32]> {
        let stale_peer_ids = {
            let cache = self.conn_cache.read().await;
            cache
                .iter()
                .filter_map(|(peer_id, connection)| {
                    (!Self::connection_is_alive(connection)).then_some(*peer_id)
                })
                .collect::<Vec<_>>()
        };

        if !stale_peer_ids.is_empty() {
            let mut cache = self.conn_cache.write().await;
            for peer_id in &stale_peer_ids {
                cache.remove(peer_id);
            }
        }

        self.conn_cache.read().await.keys().copied().collect()
    }

    /// Returns the local relay URL assigned by the n0 relay infrastructure, if any.
    /// Call this to populate the `relay_hint` field in outgoing `BlobRef` messages
    /// so receivers can contact us directly without waiting for pkarr DNS propagation.
    pub fn home_relay_url(&self) -> Option<String> {
        let relay_url = self.endpoint.addr().relay_urls().next().cloned();
        if relay_url.is_none() {
            tracing::debug!("iroh: home relay URL not yet assigned");
        }
        relay_url.map(|url| url.to_string())
    }

    /// Pre-register a peer's iroh relay URL so `get_or_connect` can reach them
    /// without a pkarr DNS lookup.
    ///
    /// Call this when a `BlobRef` message carries a `relay_hint` from the sender.
    /// The endpoint will use this hint on the next `connect()` call, bypassing the
    /// 15�60 s pkarr DNS round-trip that would otherwise block the first connection.
    pub fn add_peer_relay(
        &self,
        peer_id: &[u8; 32],
        relay_url_str: &str,
    ) -> crate::error::Result<()> {
        EndpointId::from_bytes(peer_id)
            .map_err(|e| ADAError::Network(format!("invalid EndpointId: {}", e)))?;
        let custom_snapshot: Vec<RelayUrl> = self
            .custom_relays
            .try_read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        let relay_url = validate_peer_relay_hint(relay_url_str, &custom_snapshot)?;
        if let Ok(mut map) = self.peer_relays.try_write() {
            map.insert(*peer_id, relay_url);
        }
        Ok(())
    }

    /// Add a user- or community-operated custom DERP relay to the live `RelayMap`
    /// of Circuit A (and Circuit B if active).
    pub async fn add_custom_relay(&self, relay_url_str: &str) -> Result<RelayUrl> {
        let relay_url = validate_custom_relay_url(relay_url_str)?;
        {
            let mut list = self.custom_relays.write().await;
            if !list.contains(&relay_url) {
                list.push(relay_url.clone());
            }
        }
        let cfg = Arc::new(RelayConfig::from(relay_url.clone()));
        self.endpoint
            .insert_relay(relay_url.clone(), cfg.clone())
            .await;
        if let Some(direct) = self.direct_circuit.read().await.as_ref() {
            direct.endpoint.insert_relay(relay_url.clone(), cfg).await;
        }
        tracing::info!("iroh: registered custom DERP relay {}", relay_url);
        Ok(relay_url)
    }

    /// Remove a custom DERP relay from the live `RelayMap`.
    /// Refuses to remove the last remaining custom relay if default n0 relays are disabled.
    pub async fn remove_custom_relay(&self, relay_url_str: &str) -> Result<bool> {
        let relay_url = validate_custom_relay_url(relay_url_str)?;
        let use_default = self.use_default_n0_relays.load(Ordering::Acquire);
        let removed = {
            let mut list = self.custom_relays.write().await;
            if !use_default && list.len() <= 1 && list.contains(&relay_url) {
                return Err(ADAError::Network(
                    "cannot remove last custom relay while default n0 relays are disabled".into(),
                ));
            }
            let before = list.len();
            list.retain(|u| u != &relay_url);
            list.len() < before
        };
        if removed {
            self.endpoint.remove_relay(&relay_url).await;
            if let Some(direct) = self.direct_circuit.read().await.as_ref() {
                direct.endpoint.remove_relay(&relay_url).await;
            }
            tracing::info!("iroh: removed custom DERP relay {}", relay_url);
        }
        Ok(removed)
    }

    /// Return the currently active custom/community DERP relay URLs.
    pub async fn list_custom_relays(&self) -> Vec<String> {
        self.custom_relays
            .read()
            .await
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    /// Whether default n0.computer DERP relays are currently enabled alongside custom relays.
    pub fn uses_default_n0_relays(&self) -> bool {
        self.use_default_n0_relays.load(Ordering::Acquire)
    }

    /// Enable or disable default n0.computer DERP relays at runtime.
    ///
    /// Disabling default n0 relays requires at least one configured custom/community DERP relay.
    pub async fn set_use_default_n0_relays(&self, enabled: bool) -> Result<()> {
        let custom = self.custom_relays.read().await.clone();
        if !enabled && custom.is_empty() {
            return Err(ADAError::Network(
                "add at least one custom DERP relay before disabling default n0 relays".into(),
            ));
        }
        self.use_default_n0_relays.store(enabled, Ordering::Release);
        let default_map = RelayMode::Default.relay_map();
        let default_urls: Vec<RelayUrl> = default_map.urls();
        let direct_opt = self.direct_circuit.read().await.clone();
        for url in default_urls {
            if enabled {
                let cfg = Arc::new(RelayConfig::from(url.clone()));
                self.endpoint.insert_relay(url.clone(), cfg.clone()).await;
                if let Some(direct) = direct_opt.as_ref() {
                    direct.endpoint.insert_relay(url, cfg).await;
                }
            } else if !custom.contains(&url) {
                self.endpoint.remove_relay(&url).await;
                if let Some(direct) = direct_opt.as_ref() {
                    direct.endpoint.remove_relay(&url).await;
                }
            }
        }
        tracing::info!("iroh: use_default_n0_relays = {}", enabled);
        Ok(())
    }

    /// Returns whether Circuit A was started with `.clear_ip_transports()` (zero IP sockets).
    pub fn is_circuit_a_relay_only(&self) -> bool {
        self.relay_only_circuit_a
    }

    /// Returns the number of local IP sockets bound by Circuit A (0 in production Relay-Only mode).
    pub fn circuit_a_bound_ip_socket_count(&self) -> usize {
        self.endpoint.bound_sockets().len()
    }

    /// Set the global relay-only / strict privacy override.
    /// When `true`, immediately revokes all Circuit B direct sessions and tears down Circuit B.
    pub async fn set_global_relay_only(&self, enabled: bool) {
        self.global_relay_only.store(enabled, Ordering::Release);
        if enabled {
            self.revoke_all_direct_peers().await;
            tracing::info!("iroh: global_relay_only=true — Circuit B torn down");
        }
    }

    /// Returns `true` if Circuit B (lazy on-demand direct endpoint) is currently active.
    pub async fn is_direct_circuit_active(&self) -> bool {
        self.direct_circuit.read().await.is_some()
    }

    /// Lazily bind Circuit B (on-demand Direct Endpoint with a fresh ephemeral `SecretKey`).
    ///
    /// Circuit B NEVER publishes to Pkarr DNS and NEVER runs mDNS; its accept loop
    /// rejects any incoming connection whose TLS NodeId is not in `direct_peer_by_ephemeral`.
    pub async fn ensure_direct_circuit(&self) -> Result<([u8; 32], Option<String>)> {
        if self.global_relay_only.load(Ordering::Acquire) {
            return Err(ADAError::Network(
                "direct P2P circuit blocked by global relay_only policy".into(),
            ));
        }

        if let Some(existing) = self.direct_circuit.read().await.as_ref() {
            let relay_url = existing
                .endpoint
                .addr()
                .relay_urls()
                .next()
                .map(ToString::to_string);
            return Ok((existing.ephemeral_node_id, relay_url));
        }

        let mut guard = self.direct_circuit.write().await;
        if let Some(existing) = guard.as_ref() {
            let relay_url = existing
                .endpoint
                .addr()
                .relay_urls()
                .next()
                .map(ToString::to_string);
            return Ok((existing.ephemeral_node_id, relay_url));
        }

        let mut key_bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut key_bytes);
        let ephemeral_key = SecretKey::from_bytes(&key_bytes);

        let custom = self.custom_relays.read().await.clone();
        let use_default = self.use_default_n0_relays.load(Ordering::Acquire) || custom.is_empty();
        let relay_mode = build_relay_mode(&custom, use_default);

        // Circuit B has IP transports + Relay (for hole-punch coordination ONLY),
        // with ZERO public address lookup publishers (no Pkarr, no mDNS, no gossip).
        let endpoint = Endpoint::builder()
            .secret_key(ephemeral_key)
            .relay_mode(relay_mode)
            .alpns(vec![ADA_DM_ALPN.to_vec()])
            .clear_address_lookup()
            .bind()
            .await
            .map_err(|e| ADAError::Network(format!("iroh Circuit B bind failed: {}", e)))?;

        let ephemeral_node_id = *endpoint.id().as_bytes();
        // A freshly bound endpoint needs a moment to attach to its home relay; the
        // remote side needs that URL to reach us without any address lookup.
        let mut relay_url = endpoint.addr().relay_urls().next().map(ToString::to_string);
        for _ in 0..40 {
            if relay_url.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
            relay_url = endpoint.addr().relay_urls().next().map(ToString::to_string);
        }

        // Spawn strict ACL accept loop for Circuit B.
        let ep = endpoint.clone();
        let reverse_acl = self.direct_peer_by_ephemeral.clone();
        let global_ro = self.global_relay_only.clone();
        let tx = self.inbound_tx.clone();
        let blob_store = self.blob_store.clone();
        let blob_sem = self.blob_serve_semaphore.clone();
        tokio::spawn(async move {
            while let Some(incoming) = ep.accept().await {
                let reverse_acl = reverse_acl.clone();
                let global_ro = global_ro.clone();
                let tx = tx.clone();
                let blob_store = blob_store.clone();
                let blob_sem = blob_sem.clone();
                tokio::spawn(async move {
                    let conn = match incoming.await {
                        Ok(c) => c,
                        Err(e) => {
                            tracing::debug!("iroh Circuit B incoming error: {}", e);
                            return;
                        }
                    };
                    if global_ro.load(Ordering::Acquire) {
                        conn.close(1u32.into(), b"global-relay-only");
                        return;
                    }
                    let remote_eph = *conn.remote_id().as_bytes();
                    let Some(real_peer_id) = reverse_acl.read().await.get(&remote_eph).copied()
                    else {
                        tracing::warn!(
                            "iroh Circuit B: rejecting unauthorized direct peer {}",
                            hex::encode(remote_eph)
                        );
                        conn.close(1u32.into(), b"direct-p2p-not-authorized");
                        return;
                    };
                    Self::spawn_connection_stream_loop(
                        conn,
                        real_peer_id,
                        tx,
                        blob_store,
                        blob_sem,
                    )
                    .await;
                });
            }
        });

        let circuit = Arc::new(DirectCircuit {
            endpoint,
            ephemeral_node_id,
            conn_cache: RwLock::new(HashMap::new()),
        });
        *guard = Some(circuit);
        tracing::info!(
            "iroh Circuit B (on-demand direct) bound ephemeral_id={}",
            hex::encode(ephemeral_node_id)
        );
        Ok((ephemeral_node_id, relay_url))
    }

    /// Authorize Circuit B direct media/file transport for a mutually consented peer.
    ///
    /// Binds Circuit B lazily if needed and records the authenticated `remote_direct_node_id`
    /// exchanged over E2EE signaling.
    pub async fn authorize_direct_peer(
        &self,
        peer_id: &[u8; 32],
        remote_direct_node_id: [u8; 32],
        relay_hint: Option<&str>,
    ) -> Result<([u8; 32], Option<String>)> {
        if self.global_relay_only.load(Ordering::Acquire) {
            return Err(ADAError::Network(
                "direct P2P blocked by global relay_only policy".into(),
            ));
        }
        EndpointId::from_bytes(&remote_direct_node_id)
            .map_err(|e| ADAError::Network(format!("invalid remote direct EndpointId: {}", e)))?;

        let validated_relay = match relay_hint {
            Some(raw) if !raw.trim().is_empty() => {
                let custom = self.custom_relays.read().await.clone();
                Some(validate_peer_relay_hint(raw, &custom)?)
            }
            _ => None,
        };

        let local_info = self.ensure_direct_circuit().await?;

        let prev_eph = self
            .direct_peer_routes
            .write()
            .await
            .insert(
                *peer_id,
                DirectPeerTarget {
                    remote_ephemeral_id: remote_direct_node_id,
                    relay_url: validated_relay,
                },
            )
            .map(|t| t.remote_ephemeral_id);

        {
            let mut rev = self.direct_peer_by_ephemeral.write().await;
            if let Some(old) = prev_eph {
                rev.remove(&old);
            }
            rev.insert(remote_direct_node_id, *peer_id);
        }
        self.trusted_direct_peers.write().await.insert(*peer_id);

        tracing::info!(
            "iroh Circuit B: authorized direct media/files for peer={} (ephemeral={})",
            hex::encode(peer_id),
            hex::encode(remote_direct_node_id)
        );
        Ok(local_info)
    }

    /// Revoke Circuit B direct P2P for one peer, closing their direct connection and
    /// tearing down Circuit B completely if no authorized direct peers remain.
    pub async fn revoke_direct_peer(&self, peer_id: &[u8; 32]) {
        self.trusted_direct_peers.write().await.remove(peer_id);
        let removed_target = self.direct_peer_routes.write().await.remove(peer_id);
        if let Some(target) = removed_target {
            self.direct_peer_by_ephemeral
                .write()
                .await
                .remove(&target.remote_ephemeral_id);
        }

        let no_direct_peers_left = self.direct_peer_routes.read().await.is_empty();
        if no_direct_peers_left {
            let taken = self.direct_circuit.write().await.take();
            if let Some(circuit) = taken {
                let mut cache = circuit.conn_cache.write().await;
                for (_, conn) in cache.drain() {
                    conn.close(0u32.into(), b"direct-p2p-revoked");
                }
                drop(cache);
                circuit.endpoint.close().await;
                tracing::info!("iroh Circuit B torn down (no active direct grants)");
            }
        } else if let Some(circuit) = self.direct_circuit.read().await.as_ref() {
            if let Some(old_conn) = circuit.conn_cache.write().await.remove(peer_id) {
                old_conn.close(0u32.into(), b"direct-p2p-revoked");
            }
        }
    }

    /// Immediately revoke all Circuit B direct peers and close Circuit B.
    pub async fn revoke_all_direct_peers(&self) {
        self.trusted_direct_peers.write().await.clear();
        self.direct_peer_routes.write().await.clear();
        self.direct_peer_by_ephemeral.write().await.clear();
        let taken = self.direct_circuit.write().await.take();
        if let Some(circuit) = taken {
            let mut cache = circuit.conn_cache.write().await;
            for (_, conn) in cache.drain() {
                conn.close(0u32.into(), b"direct-p2p-revoked-all");
            }
            drop(cache);
            circuit.endpoint.close().await;
        }
    }

    /// Actual live route for media/files with `peer_id`.
    pub async fn active_media_route(&self, peer_id: &[u8; 32]) -> MediaRouteKind {
        if self.global_relay_only.load(Ordering::Acquire) {
            return MediaRouteKind::Relay;
        }
        let has_route = self.direct_peer_routes.read().await.contains_key(peer_id);
        let has_circuit = self.direct_circuit.read().await.is_some();
        if has_route && has_circuit {
            MediaRouteKind::DirectP2p
        } else {
            MediaRouteKind::Relay
        }
    }

    /// Legacy toggle helper preserved for backward compatibility with existing callers/tests.
    /// When `allowed == false`, revokes Circuit B direct P2P and closes cached connections.
    pub async fn set_peer_direct_allowed(&self, peer_id: &[u8; 32], allowed: bool) {
        if allowed {
            if self.global_relay_only.load(Ordering::Acquire) {
                tracing::debug!(
                    "iroh: ignoring set_peer_direct_allowed(true) for {} while global_relay_only=true",
                    hex::encode(peer_id)
                );
                return;
            }
            self.trusted_direct_peers.write().await.insert(*peer_id);
        } else {
            self.revoke_direct_peer(peer_id).await;
            tracing::info!(
                "iroh: direct P2P revoked for peer {}, forcing relay-only",
                hex::encode(peer_id)
            );
            let mut cache = self.conn_cache.write().await;
            if let Some(old_conn) = cache.remove(peer_id) {
                old_conn.close(0u32.into(), b"direct-p2p-revoked");
            }
        }
    }

    /// Check if direct P2P is currently authorized for this peer.
    pub async fn is_peer_direct_allowed(&self, peer_id: &[u8; 32]) -> bool {
        if self.global_relay_only.load(Ordering::Acquire) {
            return false;
        }
        self.trusted_direct_peers.read().await.contains(peer_id)
    }

    /// Return all currently authorized direct peers.
    pub async fn get_trusted_direct_peers(&self) -> HashSet<[u8; 32]> {
        if self.global_relay_only.load(Ordering::Acquire) {
            return HashSet::new();
        }
        self.trusted_direct_peers.read().await.clone()
    }

    /// Proactively open (and cache) a QUIC connection to `peer_id`.
    ///
    /// Should be called in a background task right after we receive the first DM
    /// from a new peer � so by the time a `BlobAvailable` event fires, the
    /// connection is already cached and `fetch_blob` can skip the DNS lookup.
    /// Errors are silently swallowed (DNS may not be ready yet; the caller retries later).
    pub async fn warmup_connection(&self, peer_id: &[u8; 32]) {
        if self.is_connected(peer_id).await {
            return; // already connected; no-op
        }
        match self.get_or_connect(peer_id).await {
            Ok(_) => tracing::debug!("iroh warmup: connection to {} cached", hex::encode(peer_id)),
            Err(e) => tracing::debug!(
                "iroh warmup: {} not yet reachable ({})",
                hex::encode(peer_id),
                e
            ),
        }
    }

    // -- Blob API --------------------------------------------------------------

    /// Store `data` in the local blob cache and return its blake3 hash.
    ///
    /// The hash is used as the blob store key AND as the integrity check on the
    /// receiver side.  The caller should send a `MessageKind::BlobRef { hash, .. }`
    /// DM so the receiver can pull the bytes via `fetch_blob()`.
    ///
    /// Blobs stay in the store until `evict_blob()` is called.  On mobile, the
    /// application should evict after receiving an acknowledgment from the peer.
    pub async fn store_blob(&self, data: Vec<u8>) -> [u8; 32] {
        let hash = *blake3::hash(&data).as_bytes();
        let len = data.len();
        self.blob_store.write().await.insert(
            hash,
            BlobEntry {
                data: BlobData::Memory(data),
                allowed_recipient: None,
                delete_file_on_evict: false,
            },
        );
        tracing::debug!("iroh blob stored hash={} bytes={}", hex::encode(hash), len);
        hash
    }

    /// Encrypt `plaintext` with `key` (`ADABLB01`) and store it in memory restricted
    /// strictly to `allowed_recipient`. Returns `(ciphertext_hash, plaintext_hash)`.
    pub async fn store_encrypted_blob_for_peer(
        &self,
        plaintext: &[u8],
        allowed_recipient: [u8; 32],
        key: &[u8; 32],
    ) -> crate::error::Result<([u8; 32], [u8; 32])> {
        let (ct, ct_hash, pt_hash) = encrypt_blob_bytes(plaintext, key)?;
        let len = ct.len();
        self.blob_store.write().await.insert(
            ct_hash,
            BlobEntry {
                data: BlobData::Memory(ct),
                allowed_recipient: Some(allowed_recipient),
                delete_file_on_evict: false,
            },
        );
        tracing::debug!(
            "iroh encrypted blob stored hash={} bytes={} recipient={}",
            hex::encode(ct_hash),
            len,
            hex::encode(allowed_recipient)
        );
        Ok((ct_hash, pt_hash))
    }

    /// Stream-encrypt `src_path` with `key` (`ADABLB01`) into a temp file inside `temp_dir`
    /// and register it restricted strictly to `allowed_recipient`.
    /// Returns `(ciphertext_hash, plaintext_hash)`.
    pub async fn store_encrypted_blob_from_path_for_peer(
        &self,
        src_path: std::path::PathBuf,
        temp_dir: &std::path::Path,
        allowed_recipient: [u8; 32],
        key: &[u8; 32],
    ) -> crate::error::Result<([u8; 32], [u8; 32])> {
        let _ = tokio::fs::create_dir_all(temp_dir).await;
        let mut nonce_id = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce_id);
        let enc_path = temp_dir.join(format!("blob_enc_{}.bin", hex::encode(nonce_id)));
        let (ct_hash, pt_hash, ct_len) =
            encrypt_blob_file_streaming(&src_path, &enc_path, key).await?;
        self.blob_store.write().await.insert(
            ct_hash,
            BlobEntry {
                data: BlobData::File(enc_path),
                allowed_recipient: Some(allowed_recipient),
                delete_file_on_evict: true,
            },
        );
        tracing::debug!(
            "iroh encrypted file blob stored hash={} bytes={} recipient={}",
            hex::encode(ct_hash),
            ct_len,
            hex::encode(allowed_recipient)
        );
        Ok((ct_hash, pt_hash))
    }

    pub async fn store_blob_from_path(
        &self,
        path: std::path::PathBuf,
    ) -> crate::error::Result<[u8; 32]> {
        let mut file = tokio::fs::File::open(&path)
            .await
            .map_err(|e| crate::error::ADAError::Network(format!("Failed to open file: {}", e)))?;
        let mut hasher = blake3::Hasher::new();
        let mut buffer = [0u8; 65536];
        use tokio::io::AsyncReadExt;
        loop {
            let n = file.read(&mut buffer).await.map_err(|e| {
                crate::error::ADAError::Network(format!("Failed to read file: {}", e))
            })?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        let hash = *hasher.finalize().as_bytes();
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        self.blob_store.write().await.insert(
            hash,
            BlobEntry {
                data: BlobData::File(path),
                allowed_recipient: None,
                delete_file_on_evict: false,
            },
        );
        tracing::debug!(
            "iroh file blob stored hash={} bytes={}",
            hex::encode(hash),
            len
        );
        Ok(hash)
    }

    /// Remove a blob from the local store once the receiver confirms receipt or TTL expires.
    pub async fn evict_blob(&self, hash: &[u8; 32]) {
        if let Some(entry) = self.blob_store.write().await.remove(hash) {
            if entry.delete_file_on_evict {
                if let BlobData::File(path) = entry.data {
                    let _ = tokio::fs::remove_file(path).await;
                }
            }
        }
        tracing::debug!("iroh blob evicted hash={}", hex::encode(hash));
    }

    /// Fetch a blob over Circuit A (Relay-Only) by default.
    pub async fn fetch_blob(
        &self,
        peer_id: &[u8; 32],
        hash: &[u8; 32],
    ) -> crate::error::Result<Vec<u8>> {
        let (data, _) = self.fetch_blob_with_route(peer_id, hash, false).await?;
        Ok(data)
    }

    /// Fetch a blob, optionally using Circuit B (Direct P2P) if `allow_direct == true`
    /// and a mutually consented direct grant is active for `peer_id`.
    /// Falls back cleanly to Circuit A (Relay-Only) if Circuit B is unavailable.
    pub async fn fetch_blob_with_route(
        &self,
        peer_id: &[u8; 32],
        hash: &[u8; 32],
        allow_direct: bool,
    ) -> crate::error::Result<(Vec<u8>, MediaRouteKind)> {
        let mut last_err: Option<ADAError> = None;

        for attempt in 0..BLOB_FETCH_ATTEMPTS {
            let use_direct = allow_direct && attempt == 0;
            let outcome: crate::error::Result<(Vec<u8>, MediaRouteKind)> = async {
                let (conn, route) = self.get_media_or_relay_conn(peer_id, use_direct).await?;

                let (mut send, mut recv) = tokio::time::timeout(CONNECT_TIMEOUT, conn.open_bi())
                    .await
                    .map_err(|_| ADAError::Network("iroh blob open_bi timeout".into()))?
                    .map_err(|e| ADAError::Network(format!("iroh blob open_bi: {}", e)))?;

                tokio::time::timeout(WRITE_TIMEOUT, async {
                    send.write_all(hash)
                        .await
                        .map_err(|e| ADAError::Network(format!("iroh blob req write: {}", e)))?;
                    send.finish()
                        .map_err(|e| ADAError::Network(format!("iroh blob req finish: {}", e)))?;
                    Ok::<(), ADAError>(())
                })
                .await
                .map_err(|_| ADAError::Network("iroh blob req timeout".into()))??;

                let mut len_buf = [0u8; 8];
                tokio::time::timeout(BLOB_FETCH_HEADER_TIMEOUT, recv.read_exact(&mut len_buf))
                    .await
                    .map_err(|_| ADAError::Network("iroh blob len timeout".into()))?
                    .map_err(|e| ADAError::Network(format!("iroh blob len read: {}", e)))?;

                let size = u64::from_le_bytes(len_buf) as usize;
                if size == 0 {
                    return Err(ADAError::Network("blob not found on remote peer".into()));
                }
                if size > MAX_BLOB_BYTES {
                    return Err(ADAError::Network(format!(
                        "blob too large: {} bytes (max {})",
                        size, MAX_BLOB_BYTES
                    )));
                }

                let size_mib = ((size as u64) + (1024 * 1024 - 1)) / (1024 * 1024);
                let adaptive = Duration::from_secs(30 + size_mib.saturating_mul(2));
                let payload_timeout =
                    adaptive.clamp(BLOB_FETCH_MIN_TIMEOUT, BLOB_FETCH_MAX_TIMEOUT);

                let data = tokio::time::timeout(payload_timeout, recv.read_to_end(size))
                    .await
                    .map_err(|_| {
                        ADAError::Network(format!(
                            "iroh blob data timeout after {:?}",
                            payload_timeout
                        ))
                    })?
                    .map_err(|e| ADAError::Network(format!("iroh blob data read: {}", e)))?;

                let actual_hash = *blake3::hash(&data).as_bytes();
                if actual_hash != *hash {
                    return Err(ADAError::Network(format!(
                        "blob integrity failure: expected {} got {}",
                        hex::encode(hash),
                        hex::encode(actual_hash)
                    )));
                }

                Ok((data, route))
            }
            .await;

            match outcome {
                Ok((data, route)) => {
                    tracing::debug!(
                        "iroh blob fetched {} B hash={} route={}",
                        data.len(),
                        hex::encode(hash),
                        route.as_str()
                    );
                    return Ok((data, route));
                }
                Err(e) => {
                    self.invalidate_connection(peer_id).await;
                    tracing::warn!(
                        "iroh fetch_blob attempt {}/{} failed hash={}: {}",
                        attempt + 1,
                        BLOB_FETCH_ATTEMPTS,
                        hex::encode(hash),
                        e
                    );
                    last_err = Some(e);
                    if attempt + 1 < BLOB_FETCH_ATTEMPTS {
                        let backoff = Duration::from_millis(800 * (attempt as u64 + 1));
                        tokio::time::sleep(backoff).await;
                    }
                }
            }
        }

        Err(last_err.unwrap_or_else(|| ADAError::Network("blob fetch failed".into())))
    }

    pub async fn fetch_blob_to_file(
        &self,
        peer_id: &[u8; 32],
        hash: &[u8; 32],
        dest_path: &std::path::Path,
    ) -> crate::error::Result<()> {
        let _ = self
            .fetch_blob_to_file_with_route(peer_id, hash, dest_path, false)
            .await?;
        Ok(())
    }

    pub async fn fetch_blob_to_file_with_route(
        &self,
        peer_id: &[u8; 32],
        hash: &[u8; 32],
        dest_path: &std::path::Path,
        allow_direct: bool,
    ) -> crate::error::Result<MediaRouteKind> {
        let mut last_err: Option<ADAError> = None;
        use tokio::io::AsyncWriteExt;

        for attempt in 0..BLOB_FETCH_ATTEMPTS {
            let use_direct = allow_direct && attempt == 0;
            let outcome: crate::error::Result<MediaRouteKind> = async {
                let (conn, route) = self.get_media_or_relay_conn(peer_id, use_direct).await?;

                let (mut send, mut recv) = tokio::time::timeout(CONNECT_TIMEOUT, conn.open_bi())
                    .await
                    .map_err(|_| ADAError::Network("iroh blob open_bi timeout".into()))?
                    .map_err(|e| ADAError::Network(format!("iroh blob open_bi: {}", e)))?;

                tokio::time::timeout(WRITE_TIMEOUT, async {
                    send.write_all(hash)
                        .await
                        .map_err(|e| ADAError::Network(format!("iroh blob req write: {}", e)))?;
                    send.finish()
                        .map_err(|e| ADAError::Network(format!("iroh blob req finish: {}", e)))?;
                    Ok::<(), ADAError>(())
                })
                .await
                .map_err(|_| ADAError::Network("iroh blob req timeout".into()))??;

                let mut len_buf = [0u8; 8];
                tokio::time::timeout(BLOB_FETCH_HEADER_TIMEOUT, recv.read_exact(&mut len_buf))
                    .await
                    .map_err(|_| ADAError::Network("iroh blob len timeout".into()))?
                    .map_err(|e| ADAError::Network(format!("iroh blob len read: {}", e)))?;

                let size = u64::from_le_bytes(len_buf) as usize;
                if size == 0 {
                    return Err(ADAError::Network("blob not found on remote peer".into()));
                }
                if size > MAX_BLOB_BYTES {
                    return Err(ADAError::Network(format!(
                        "blob too large: {} bytes (max {})",
                        size, MAX_BLOB_BYTES
                    )));
                }

                let mut dest_file = tokio::fs::File::create(dest_path)
                    .await
                    .map_err(|e| ADAError::Network(format!("failed to create dest file: {}", e)))?;

                let mut hasher = blake3::Hasher::new();
                let mut buffer = [0u8; 65536];
                let mut remaining = size;

                while remaining > 0 {
                    let to_read = std::cmp::min(remaining, buffer.len());
                    let chunk_res = tokio::time::timeout(
                        Duration::from_secs(15),
                        recv.read(&mut buffer[..to_read]),
                    )
                    .await
                    .map_err(|_| ADAError::Network("blob chunk read timeout".into()))?
                    .map_err(|e| ADAError::Network(format!("blob chunk read err: {}", e)))?;

                    let n = match chunk_res {
                        Some(bytes_read) => bytes_read,
                        None => 0,
                    };

                    if n == 0 {
                        return Err(ADAError::Network("early EOF".into()));
                    }

                    hasher.update(&buffer[..n]);
                    dest_file
                        .write_all(&buffer[..n])
                        .await
                        .map_err(|e| ADAError::Network(format!("dest file write err: {}", e)))?;
                    remaining -= n;
                }

                let actual_hash = *hasher.finalize().as_bytes();
                if actual_hash != *hash {
                    return Err(ADAError::Network(format!(
                        "blob integrity failure: expected {} got {}",
                        hex::encode(hash),
                        hex::encode(actual_hash)
                    )));
                }

                dest_file
                    .flush()
                    .await
                    .map_err(|e| ADAError::Network(format!("flush: {}", e)))?;
                Ok(route)
            }
            .await;

            match outcome {
                Ok(route) => {
                    tracing::debug!(
                        "iroh blob fetched to file hash={} route={}",
                        hex::encode(hash),
                        route.as_str()
                    );
                    return Ok(route);
                }
                Err(e) => {
                    self.invalidate_connection(peer_id).await;
                    tracing::warn!(
                        "iroh fetch_blob_to_file attempt {}/{} failed hash={}: {}",
                        attempt + 1,
                        BLOB_FETCH_ATTEMPTS,
                        hex::encode(hash),
                        e
                    );
                    last_err = Some(e);
                    if attempt + 1 < BLOB_FETCH_ATTEMPTS {
                        let backoff = Duration::from_millis(800 * (attempt as u64 + 1));
                        tokio::time::sleep(backoff).await;
                    }
                }
            }
        }

        Err(last_err.unwrap_or_else(|| ADAError::Network("blob fetch_to_file failed".into())))
    }

    async fn get_or_connect_direct(&self, peer_id: &[u8; 32]) -> Result<Connection> {
        if self.global_relay_only.load(Ordering::Acquire) {
            return Err(ADAError::Network(
                "Circuit B disabled by global relay_only".into(),
            ));
        }
        let target = self
            .direct_peer_routes
            .read()
            .await
            .get(peer_id)
            .cloned()
            .ok_or_else(|| ADAError::Network("peer not authorized on Circuit B".into()))?;
        let circuit = self
            .direct_circuit
            .read()
            .await
            .clone()
            .ok_or_else(|| ADAError::Network("Circuit B is not active".into()))?;

        {
            let cache = circuit.conn_cache.read().await;
            if let Some(conn) = cache.get(peer_id) {
                if Self::connection_is_alive(conn) {
                    return Ok(conn.clone());
                }
            }
        }

        let node_id = EndpointId::from_bytes(&target.remote_ephemeral_id)
            .map_err(|e| ADAError::Network(format!("iroh bad direct EndpointId: {}", e)))?;
        let mut transports = Vec::new();
        if let Some(relay_url) = target.relay_url {
            transports.push(TransportAddr::Relay(relay_url));
        } else if let Some(relay_url) = self.peer_relays.read().await.get(peer_id).cloned() {
            transports.push(TransportAddr::Relay(relay_url));
        } else if let Some(home_url) = circuit.endpoint.addr().relay_urls().next().cloned() {
            transports.push(TransportAddr::Relay(home_url));
        }
        let node_addr = EndpointAddr::from_parts(node_id, transports);

        let conn = tokio::time::timeout(
            CONNECT_TIMEOUT,
            circuit.endpoint.connect(node_addr, ADA_DM_ALPN),
        )
        .await
        .map_err(|_| ADAError::Network("iroh Circuit B connect timeout".into()))?
        .map_err(|e| ADAError::Network(format!("iroh Circuit B connect: {}", e)))?;

        circuit
            .conn_cache
            .write()
            .await
            .insert(*peer_id, conn.clone());
        Ok(conn)
    }

    async fn get_media_or_relay_conn(
        &self,
        peer_id: &[u8; 32],
        allow_direct: bool,
    ) -> Result<(Connection, MediaRouteKind)> {
        if allow_direct && self.active_media_route(peer_id).await == MediaRouteKind::DirectP2p {
            match self.get_or_connect_direct(peer_id).await {
                Ok(conn) => return Ok((conn, MediaRouteKind::DirectP2p)),
                Err(e) => {
                    tracing::debug!(
                        "iroh Circuit B connect failed for {} ({}); falling back to Circuit A relay",
                        hex::encode(peer_id),
                        e
                    );
                }
            }
        }
        let conn = self.get_or_connect(peer_id).await?;
        Ok((conn, MediaRouteKind::Relay))
    }

    /// Send interactive media (`WebRtcProxy` payload) over Circuit B if mutually authorized,
    /// otherwise cleanly fall back to Circuit A (Relay-Only).
    pub async fn send_direct_media(
        &self,
        peer_id: &[u8; 32],
        data: Vec<u8>,
    ) -> Result<MediaRouteKind> {
        if self.active_media_route(peer_id).await == MediaRouteKind::DirectP2p {
            if let Ok(conn) = self.get_or_connect_direct(peer_id).await {
                if Self::send_on_conn(&conn, &data).await.is_ok() {
                    return Ok(MediaRouteKind::DirectP2p);
                }
                if let Some(circuit) = self.direct_circuit.read().await.as_ref() {
                    circuit.conn_cache.write().await.remove(peer_id);
                }
            }
        }
        self.send(peer_id, data).await?;
        Ok(MediaRouteKind::Relay)
    }

    /// Get a live connection to `peer_id`, reusing a cached one when available.
    ///
    /// Fast path (cache hit): returns immediately with a cloned `Connection` handle.
    /// Slow path (cache miss): performs DNS lookup + QUIC connect under `CONNECT_TIMEOUT`,
    /// then stores the connection for future messages.
    async fn get_or_connect(&self, peer_id: &[u8; 32]) -> Result<Connection> {
        // Fast path — read lock only.
        {
            let cache = self.conn_cache.read().await;
            if let Some(conn) = cache.get(peer_id) {
                return Ok(conn.clone());
            }
        }

        // Slow path � full connect.  iroh resolves relay URL via address lookup,
        // then establishes a QUIC connection (direct or relay-assisted).
        //
        // If the caller previously registered a direct address for this peer via
        // `add_peer_addr()` or `add_peer_relay()`, we embed that hint in the
        // `EndpointAddr` passed to `connect()` to bypass slow lookups when possible.
        let node_id = EndpointId::from_bytes(peer_id)
            .map_err(|e| ADAError::Network(format!("iroh bad EndpointId: {}", e)))?;

        let mut transports = Vec::new();
        if let Some(relay_url) = self.peer_relays.read().await.get(peer_id).cloned() {
            transports.push(TransportAddr::Relay(relay_url));
        }
        if !self.relay_only_circuit_a {
            // Local loopback test mode (`start_no_discovery`) uses explicitly registered SocketAddrs.
            if let Some(addr) = self.peer_addrs.read().await.get(peer_id).copied() {
                transports.push(TransportAddr::Ip(addr));
            }
        } else if transports.is_empty() {
            // Circuit A Relay-Only: provide home relay hint when no peer relay hint is cached.
            if let Some(home_url) = self.home_relay_url() {
                if let Ok(relay_url) = home_url.parse() {
                    transports.push(TransportAddr::Relay(relay_url));
                }
            }
        }
        let node_addr = EndpointAddr::from_parts(node_id, transports);

        let conn = tokio::time::timeout(
            CONNECT_TIMEOUT,
            self.endpoint.connect(node_addr, ADA_DM_ALPN),
        )
        .await
        .map_err(|_| ADAError::Network("iroh connect timeout".into()))?
        .map_err(|e| ADAError::Network(format!("iroh connect: {}", e)))?;

        // СРЕД-12: enforce cache size limit before inserting the new connection.
        // Without this, a long-running node accumulates dead Connection objects
        // for every unique peer it has ever spoken to.
        let mut cache = self.conn_cache.write().await;
        if cache.len() >= MAX_CONN_CACHE_SIZE {
            // First try to evict already-closed connections (free, no disruption).
            let stale: Vec<_> = cache
                .iter()
                .filter(|(_, c)| !Self::connection_is_alive(c))
                .map(|(k, _)| *k)
                .collect();
            for k in &stale {
                cache.remove(k);
            }
            // If still over limit, close and evict the first live entry.
            if cache.len() >= MAX_CONN_CACHE_SIZE {
                if let Some(oldest_key) = cache.keys().next().copied() {
                    if let Some(old_conn) = cache.remove(&oldest_key) {
                        old_conn.close(0u32.into(), b"cache-evict");
                        tracing::debug!(
                            "iroh conn_cache evicted {} (limit={})",
                            hex::encode(oldest_key),
                            MAX_CONN_CACHE_SIZE
                        );
                    }
                }
            }
        }
        cache.insert(*peer_id, conn.clone());
        Ok(conn)
    }

    /// Write `data` over a new uni-directional stream on `conn`.
    async fn send_on_conn(conn: &Connection, data: &[u8]) -> Result<()> {
        let mut send = conn
            .open_uni()
            .await
            .map_err(|e| ADAError::Network(format!("iroh open_uni: {}", e)))?;

        tokio::time::timeout(WRITE_TIMEOUT, async {
            send.write_all(data)
                .await
                .map_err(|e| ADAError::Network(format!("iroh write: {}", e)))?;
            send.finish()
                .map_err(|e| ADAError::Network(format!("iroh finish: {}", e)))?;
            Ok::<(), ADAError>(())
        })
        .await
        .map_err(|_| ADAError::Network("iroh write timeout".into()))??;

        Ok(())
    }

    /// Send `data` to the peer identified by their 32-byte Ed25519 public key.
    ///
    /// On the first message to a peer, iroh resolves their relay URL via pkarr DNS
    /// and establishes a QUIC connection (direct or relay-assisted) — this takes
    /// up to `CONNECT_TIMEOUT`.  All subsequent messages reuse the cached connection
    /// and open a new uni-directional QUIC stream on it in ~1 ms.
    ///
    /// If the cached connection turns out to be stale (peer reconnected), it is
    /// evicted and exactly one reconnect is attempted before returning an error.
    pub async fn send(&self, peer_id: &[u8; 32], data: Vec<u8>) -> Result<()> {
        let conn = self.get_or_connect(peer_id).await?;

        match Self::send_on_conn(&conn, &data).await {
            Ok(()) => Ok(()),
            Err(e) => {
                // Stale connection (peer went offline / IP changed).
                // Evict from cache and try once with a fresh connection.
                tracing::debug!("iroh: cached conn failed ({}); reconnecting", e);
                self.conn_cache.write().await.remove(peer_id);
                let conn = self.get_or_connect(peer_id).await?;
                Self::send_on_conn(&conn, &data).await
            }
        }
    }

    /// Notify iroh that the underlying network interface has been restored
    /// (e.g. WiFi reconnected after Doze or airplane mode).
    ///
    /// This does two things:
    /// 1. Clears the QUIC connection cache — all cached connections are stale
    ///    after a network change, so the next send will open a fresh one.
    /// 2. Calls `endpoint.force_network_change(true)` which forces iroh's
    ///    magicsock to re-probe all local interfaces and triggers an immediate
    ///    fresh pkarr publish, bypassing whatever backoff was accumulating.
    ///
    /// Without this, pkarr may hold a backoff of 27+ seconds after network
    /// restore, delaying peer discovery by the full backoff window.
    pub async fn notify_network_available(&self) {
        self.conn_cache.write().await.clear();
        self.endpoint.network_change().await;
        if let Some(direct) = self.direct_circuit.read().await.as_ref() {
            direct.conn_cache.write().await.clear();
            direct.endpoint.network_change().await;
        }
        tracing::info!(
            "iroh: network restored — connection cache cleared and pkarr republish triggered"
        );
    }

    /// Notify iroh that the current network interface has been lost
    /// (e.g. WiFi disconnected before LTE takes over).
    pub async fn notify_network_lost(&self) {
        self.conn_cache.write().await.clear();
        if let Some(direct) = self.direct_circuit.read().await.as_ref() {
            direct.conn_cache.write().await.clear();
        }
        tracing::debug!("iroh: network lost — connection cache cleared");
    }

    /// Close both Circuit A and Circuit B gracefully, draining in-flight messages.
    pub async fn close(&self) {
        self.revoke_all_direct_peers().await;
        self.conn_cache.write().await.clear();
        self.endpoint.close().await;
    }
}

// -- Tests ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use iroh::SecretKey;

    fn random_secret_key() -> SecretKey {
        let mut bytes = [0u8; 32];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
        SecretKey::from_bytes(&bytes)
    }

    /// 9.18 basic � Verifies that IrohTransport starts, binds a UDP socket,
    /// and returns a valid NodeId.  Does NOT attempt any QUIC connection.
    #[tokio::test(flavor = "multi_thread")]
    async fn iroh_endpoint_starts() {
        let (transport, _rx) = IrohTransport::start_no_discovery(random_secret_key())
            .await
            .expect("start_no_discovery failed");

        let node_id = transport.node_id_bytes();
        assert_ne!(node_id, [0u8; 32], "NodeId should not be all-zeros");

        let addr = transport.bound_socket();
        assert_ne!(addr.port(), 0, "bound_socket should have a non-zero port");

        transport.close().await;
    }

    /// 9.18 � IrohTransport loopback: two endpoints on localhost, one sends to the other.
    ///
    /// NOTE: iroh 0.31 QUIC connections between two endpoints on the same host
    /// require a relay server for UDP hole-punching even on localhost.  Without
    /// a relay, `endpoint.connect()` times out.  This test is marked `#[ignore]`
    /// and must be run in an environment that has a relay server reachable (or
    /// a local iroh relay started via `iroh::test_utils::run_relay_server()`).
    /// Run with: cargo test iroh_loopback -- --ignored
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires iroh relay server (QUIC hole-punch not available on localhost without relay)"]
    async fn iroh_loopback_send_receive() {
        let (sender, _rx_sender) = IrohTransport::start_no_discovery(random_secret_key())
            .await
            .expect("sender start failed");
        let (receiver, mut rx_receiver) = IrohTransport::start_no_discovery(random_secret_key())
            .await
            .expect("receiver start failed");

        let sender_id = sender.node_id_bytes();
        let receiver_id = receiver.node_id_bytes();
        let sender_addr = sender.bound_socket();
        let receiver_addr = receiver.bound_socket();

        // Cross-register addresses.
        sender
            .add_peer_addr(&receiver_id, receiver_addr)
            .expect("add receiver addr");
        receiver
            .add_peer_addr(&sender_id, sender_addr)
            .expect("add sender addr");

        let payload = b"hello loopback".to_vec();
        sender
            .send(&receiver_id, payload.clone())
            .await
            .expect("send failed");

        let msg = tokio::time::timeout(Duration::from_secs(5), rx_receiver.recv())
            .await
            .expect("receive timed out")
            .expect("channel closed");

        assert_eq!(msg.data, payload, "payload mismatch");
        assert_eq!(msg.from, sender_id, "sender node_id mismatch");

        sender.close().await;
        receiver.close().await;
    }

    /// 2b.9 � Two distinct iroh endpoints exchange a message on localhost.
    ///
    /// NOTE: Same relay requirement as `iroh_loopback_send_receive`.
    /// Run with: cargo test iroh_two_endpoints -- --ignored
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires iroh relay server (QUIC hole-punch not available on localhost without relay)"]
    async fn iroh_two_endpoints_direct() {
        let (transport_a, mut rx_a) = IrohTransport::start_no_discovery(random_secret_key())
            .await
            .expect("start A failed");
        let (transport_b, mut rx_b) = IrohTransport::start_no_discovery(random_secret_key())
            .await
            .expect("start B failed");

        let id_a = transport_a.node_id_bytes();
        let id_b = transport_b.node_id_bytes();
        let addr_a = transport_a.bound_socket();
        let addr_b = transport_b.bound_socket();

        // Exchange direct addresses (simulates out-of-band contact exchange)
        transport_a
            .add_peer_addr(&id_b, addr_b)
            .expect("A add B addr");
        transport_b
            .add_peer_addr(&id_a, addr_a)
            .expect("B add A addr");

        // A > B
        let msg_ab = b"from_a_to_b".to_vec();
        transport_a
            .send(&id_b, msg_ab.clone())
            .await
            .expect("A>B send failed");

        let received_b = tokio::time::timeout(Duration::from_secs(5), rx_b.recv())
            .await
            .expect("B receive timed out")
            .expect("channel closed");
        assert_eq!(received_b.data, msg_ab);
        assert_eq!(received_b.from, id_a);

        // B > A
        let msg_ba = b"from_b_to_a".to_vec();
        transport_b
            .send(&id_a, msg_ba.clone())
            .await
            .expect("B>A send failed");

        let received_a = tokio::time::timeout(Duration::from_secs(5), rx_a.recv())
            .await
            .expect("A receive timed out")
            .expect("channel closed");
        assert_eq!(received_a.data, msg_ba);
        assert_eq!(received_a.from, id_b);

        transport_a.close().await;
        transport_b.close().await;
    }

    /// 9.18 variant � Blob store: store and evict a blob.
    #[tokio::test]
    async fn blob_store_insert_evict() {
        let (transport, _rx) = IrohTransport::start_no_discovery(random_secret_key())
            .await
            .expect("start failed");

        let data = b"test blob data".to_vec();
        let hash = transport.store_blob(data.clone()).await;

        // Hash must equal blake3 of the data
        let expected = *blake3::hash(&data).as_bytes();
        assert_eq!(hash, expected);

        // Data must be retrievable
        assert!(transport.blob_store.read().await.contains_key(&hash));

        transport.evict_blob(&hash).await;
        assert!(!transport.blob_store.read().await.contains_key(&hash));

        transport.close().await;
    }

    #[test]
    fn relay_url_validation_blocks_ssrf_and_untrusted_hints() {
        // Valid custom community DERP relay
        let custom = validate_custom_relay_url("https://derp.community.org:443")
            .expect("valid https community relay");

        // Reject http://, IP literals, loopback, RFC1918, private suffixes, credentials
        assert!(validate_custom_relay_url("http://derp.community.org").is_err());
        assert!(validate_custom_relay_url("https://127.0.0.1:443").is_err());
        assert!(validate_custom_relay_url("https://192.168.1.1").is_err());
        assert!(validate_custom_relay_url("https://[::1]:443").is_err());
        assert!(validate_custom_relay_url("https://localhost:443").is_err());
        assert!(validate_custom_relay_url("https://nas.local").is_err());
        assert!(validate_custom_relay_url("https://user:pass@derp.community.org").is_err());

        // Peer relay hints: trusted n0 domains and configured custom relays pass;
        // arbitrary unconfigured third-party domains are rejected (closes IrohHint SSRF).
        assert!(validate_peer_relay_hint("https://euw1-1.relay.iroh.network", &[]).is_ok());
        assert!(
            validate_peer_relay_hint("https://derp.community.org:443", &[custom.clone()]).is_ok()
        );
        assert!(validate_peer_relay_hint("https://attacker-logger.evil", &[custom]).is_err());
        assert!(validate_peer_relay_hint("https://10.0.0.1", &[]).is_err());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dual_circuit_relay_only_circuit_a_has_no_ip_sockets_and_lazy_circuit_b() {
        let (transport, _rx) = IrohTransport::start_internal(
            random_secret_key(),
            DiscoveryMode::Disabled,
            IrohStartOptions {
                enable_mdns: true, // must be forced off when relay_only_circuit_a == true
                custom_relay_urls: vec!["https://derp.example.org".into()],
                use_default_n0_relays: true,
                relay_only_circuit_a: true,
                global_relay_only: false,
            },
        )
        .await
        .expect("dual-circuit start");

        // Circuit A must have ZERO IP sockets bound and Circuit B must NOT be active at startup.
        assert!(transport.is_circuit_a_relay_only());
        assert_eq!(transport.circuit_a_bound_ip_socket_count(), 0);
        assert!(!transport.is_direct_circuit_active().await);

        let peer = *random_secret_key().public().as_bytes();
        let peer_eph = *random_secret_key().public().as_bytes();
        assert_eq!(
            transport.active_media_route(&peer).await,
            MediaRouteKind::Relay
        );

        // Authorizing direct media spins up Circuit B with a distinct ephemeral NodeId.
        let (local_eph, _) = transport
            .authorize_direct_peer(&peer, peer_eph, Some("https://derp.example.org"))
            .await
            .expect("authorize direct peer");
        assert_ne!(local_eph, transport.node_id_bytes());
        assert!(transport.is_direct_circuit_active().await);
        assert_eq!(
            transport.active_media_route(&peer).await,
            MediaRouteKind::DirectP2p
        );

        // Revoking the last direct peer immediately tears down Circuit B.
        transport.revoke_direct_peer(&peer).await;
        assert!(!transport.is_direct_circuit_active().await);
        assert_eq!(
            transport.active_media_route(&peer).await,
            MediaRouteKind::Relay
        );

        // Enabling global_relay_only prevents Circuit B from starting.
        transport.set_global_relay_only(true).await;
        assert!(transport
            .authorize_direct_peer(&peer, peer_eph, None)
            .await
            .is_err());
        assert!(!transport.is_direct_circuit_active().await);

        // Custom DERP relay management + n0 toggle safety.
        assert_eq!(transport.list_custom_relays().await.len(), 1);
        transport
            .set_use_default_n0_relays(false)
            .await
            .expect("disable default n0 when custom relay exists");
        assert!(!transport.uses_default_n0_relays());
        // Cannot remove the last custom relay while default n0 relays are disabled.
        assert!(transport
            .remove_custom_relay("https://derp.example.org")
            .await
            .is_err());

        transport.close().await;
    }
}
