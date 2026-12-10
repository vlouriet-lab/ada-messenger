//! Off-Grid Multi-Radio Mesh Engine for ADA Messenger.
//!
//! Provides compact binary framing (14-byte header), fragmentation, reassembly,
//! score-based multi-path radio routing, Ed25519-signed rotating ephemeral beacons
//! (zero cleartext `PeerId` leakage in the air), bounded anti-DoS caches, and
//! ACK-confirmed DTN (Store-and-Forward) persistence.

use bytes::{Buf, BufMut, Bytes, BytesMut};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;

/// Compact frame header size:
/// [0]      : Version (4 bits) | FrameType (4 bits)
/// [1..5]   : Sender short ID (4 bytes Blake3, or rotating ephemeral prefix for BeaconV2)
/// [5..9]   : Recipient short ID (4 bytes, 0xFFFFFFFF for broadcast)
/// [9..11]  : Message ID (u16)
/// [11]     : Fragment Index (u8)
/// [12]     : Fragment Total (u8)
/// [13]     : TTL / Hop limit (u8, strictly 1..=MAX_MESH_TTL)
pub const COMPACT_HEADER_SIZE: usize = 14;

/// Broadcast short ID representing all peers in radio range.
pub const BROADCAST_SHORT_ID: u32 = 0xFFFF_FFFF;

/// Maximum multi-hop TTL allowed on wire frames (prevents amplification storms).
pub const MAX_MESH_TTL: u8 = 5;

/// Default expiration time for stale fragment reassembly buffers.
pub const FRAGMENT_EXPIRY_SECS: u64 = 60;

/// Default expiration time for inactive radio routes.
pub const ROUTE_EXPIRY_SECS: u64 = 30;

/// Deduplication window for `seen_cache` and beacon replay protection.
pub const SEEN_CACHE_EXPIRY_SECS: u64 = 120;

/// Hard anti-DoS cap on deduplication cache entries.
pub const MAX_SEEN_CACHE_ENTRIES: usize = 2_048;

/// Hard anti-DoS cap on concurrent fragment reassembly sessions.
pub const MAX_REASSEMBLY_ENTRIES: usize = 64;

/// Hard anti-DoS cap on total bytes buffered across all incomplete fragments (2 MiB).
pub const MAX_REASSEMBLY_TOTAL_BYTES: usize = 2 * 1024 * 1024;

/// Hard cap on a single incoming radio frame payload (4 KiB).
pub const MAX_FRAGMENT_PAYLOAD_BYTES: usize = 4_096;

/// Hard cap on queued DTN bundles per recipient and globally.
pub const MAX_DTN_BUNDLES_PER_PEER: usize = 64;
pub const MAX_DTN_TOTAL_BUNDLES: usize = 512;

/// Minimum interval between re-sending the same unacknowledged DTN bundle on repeated beacons.
pub const DTN_RESEND_COOLDOWN_SECS: u64 = 10;

/// Rotating BeaconV2 constants:
/// Payload layout (97 bytes total, fits inside BLE Coded PHY 180B MTU & Wi-Fi Aware 255B):
///   [0]      : beacon version (0x02)
///   [1..9]   : epoch (u64 BE = unix_secs / 900)
///   [9..17]  : random 8-byte nonce (prevents correlation even within the same epoch)
///   [17..33] : 16-byte ephemeral tag = Blake3(BEACON_TAG_DOMAIN || peer_id || epoch || nonce)[0..16]
///   [33..97] : 64-byte Ed25519 signature over (BEACON_SIG_DOMAIN || epoch || nonce || tag || short_id)
pub const BEACON_V2_VERSION: u8 = 2;
pub const BEACON_V2_PAYLOAD_LEN: usize = 1 + 8 + 8 + 16 + 64;
pub const BEACON_EPOCH_SECS: u64 = 900;
const BEACON_TAG_DOMAIN: &[u8] = b"ADA-MESH-BEACON-TAG-v2:";
const BEACON_SIG_DOMAIN: &[u8] = b"ADA-MESH-BEACON-SIG-v2:";

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// Computes the rotating per-beacon 16-byte ephemeral discovery tag for a peer.
///
/// Unlinkable to passive sniffers who do not know `peer_id` because `nonce` is fresh
/// on every broadcast; any known contact can check `compute_beacon_tag` in ~100ns.
pub fn compute_beacon_tag(peer_id: &[u8; 32], epoch: u64, nonce: &[u8; 8]) -> [u8; 16] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(BEACON_TAG_DOMAIN);
    hasher.update(peer_id);
    hasher.update(&epoch.to_be_bytes());
    hasher.update(nonce);
    let out = hasher.finalize();
    let mut tag = [0u8; 16];
    tag.copy_from_slice(&out.as_bytes()[..16]);
    tag
}

fn beacon_v2_sign_input(epoch: u64, nonce: &[u8; 8], tag: &[u8; 16], short_id: u32) -> Vec<u8> {
    let mut msg = Vec::with_capacity(BEACON_SIG_DOMAIN.len() + 8 + 8 + 16 + 4);
    msg.extend_from_slice(BEACON_SIG_DOMAIN);
    msg.extend_from_slice(&epoch.to_be_bytes());
    msg.extend_from_slice(nonce);
    msg.extend_from_slice(tag);
    msg.extend_from_slice(&short_id.to_be_bytes());
    msg
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WireError {
    #[error("Packet smaller than compact header size (14 bytes)")]
    PacketTooShort,
    #[error("Unsupported protocol version: {0}")]
    InvalidVersion(u8),
    #[error("Unknown frame type: {0}")]
    UnknownFrameType(u8),
    #[error("Payload exceeds maximum allowed capacity")]
    PayloadTooLarge,
    #[error("Invalid fragment parameters: index {0} >= total {1}")]
    InvalidFragmentIndex(u8, u8),
    #[error("Invalid mesh TTL {0} (must be 1..={MAX_MESH_TTL})")]
    InvalidTtl(u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum RadioTransportKind {
    /// 2.4 GHz Long Range BLE 5.0+ with S=8 coding (L2CAP CoC / Extended Adv)
    BleCodedPhy = 1,
    /// Wi-Fi Aware (NAN) / Apple AWDL / Windows WFDS P2P channel
    WifiAwareNan = 2,
    /// 3GPP Rel-16/17 PC5 (Sidelink / C-V2X / ProSe) — passive telemetry detection only
    CellularSidelink = 3,
    /// Local subnet / link-local UDP multicast
    LanMulticast = 4,
}

impl RadioTransportKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::BleCodedPhy),
            2 => Some(Self::WifiAwareNan),
            3 => Some(Self::CellularSidelink),
            4 => Some(Self::LanMulticast),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::BleCodedPhy => "ble_coded_phy",
            Self::WifiAwareNan => "wifi_aware_nan",
            Self::CellularSidelink => "cellular_sidelink",
            Self::LanMulticast => "lan_multicast",
        }
    }

    pub fn default_mtu(&self) -> usize {
        LinkMetrics::default_for(*self).mtu
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkMetrics {
    /// RSSI in dBm (-30..-105 dBm)
    pub rssi_dbm: i8,
    /// Round-trip latency estimate in milliseconds
    pub rtt_ms: u32,
    /// Maximum transmission unit without fragmentation
    pub mtu: usize,
    /// Estimated bandwidth in kbps
    pub bandwidth_kbps: u32,
}

impl LinkMetrics {
    pub fn new(rssi_dbm: i8, rtt_ms: u32, mtu: usize, bandwidth_kbps: u32) -> Self {
        Self {
            rssi_dbm,
            rtt_ms,
            mtu,
            bandwidth_kbps,
        }
    }

    /// Default baseline metrics for each transport kind.
    pub fn default_for(kind: RadioTransportKind) -> Self {
        match kind {
            RadioTransportKind::BleCodedPhy => Self {
                rssi_dbm: -85,
                rtt_ms: 100,
                mtu: 180,            // Safe L2CAP frame for BLE S=8
                bandwidth_kbps: 100, // Effective throughput on 125 kbps PHY
            },
            RadioTransportKind::WifiAwareNan => Self {
                rssi_dbm: -65,
                rtt_ms: 10,
                mtu: 1450,
                bandwidth_kbps: 25_000, // 25+ Mbps direct peer-to-peer
            },
            RadioTransportKind::CellularSidelink => Self {
                rssi_dbm: -75,
                rtt_ms: 15,
                mtu: 1350,
                bandwidth_kbps: 2_000, // 2 Mbps in 5.9 GHz ITS band
            },
            RadioTransportKind::LanMulticast => Self {
                rssi_dbm: -50,
                rtt_ms: 5,
                mtu: 1400,
                bandwidth_kbps: 50_000,
            },
        }
    }

    /// Scores the route for a given payload size. Higher score = better candidate.
    pub fn score_for_payload(&self, payload_len: usize) -> i64 {
        let signal_factor = (self.rssi_dbm as i64 + 110) * 10;
        let tx_time_ms = (payload_len as i64 * 8) / (self.bandwidth_kbps.max(1) as i64);
        signal_factor - tx_time_ms - (self.rtt_ms as i64 / 2)
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameType {
    /// Peer discovery beacon (BeaconV2: rotating ephemeral tag + Ed25519 signature)
    Beacon = 0x01,
    /// Cryptographic handshake (PQXDH / Noise)
    Handshake = 0x02,
    /// Data requiring link-layer confirmation (ACK)
    DataConfirm = 0x03,
    /// Unreliable data streaming (realtime voice / telemetry)
    DataNonConf = 0x04,
    /// Link-layer acknowledgement
    Ack = 0x05,
}

impl FrameType {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x01 => Some(Self::Beacon),
            0x02 => Some(Self::Handshake),
            0x03 => Some(Self::DataConfirm),
            0x04 => Some(Self::DataNonConf),
            0x05 => Some(Self::Ack),
            _ => None,
        }
    }
}

/// 14-byte compact physical/data-link frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompactFrame {
    pub version: u8,
    pub frame_type: FrameType,
    pub sender_short_id: u32,
    pub recipient_short_id: u32,
    pub msg_id: u16,
    pub frag_index: u8,
    pub frag_total: u8,
    pub ttl: u8,
    pub payload: Bytes,
}

impl CompactFrame {
    /// Encodes the frame into a compact wire buffer.
    pub fn encode(&self) -> Bytes {
        let mut buf = BytesMut::with_capacity(COMPACT_HEADER_SIZE + self.payload.len());
        let ver_type = ((self.version & 0x0F) << 4) | (self.frame_type as u8 & 0x0F);

        buf.put_u8(ver_type);
        buf.put_u32(self.sender_short_id);
        buf.put_u32(self.recipient_short_id);
        buf.put_u16(self.msg_id);
        buf.put_u8(self.frag_index);
        buf.put_u8(self.frag_total);
        buf.put_u8(self.ttl.clamp(1, MAX_MESH_TTL));
        buf.put_slice(&self.payload);

        buf.freeze()
    }

    /// Decodes a compact frame from wire bytes, rejecting invalid versions, fragment
    /// indices, oversized frames, and out-of-range TTLs (`ttl == 0 || ttl > MAX_MESH_TTL`).
    pub fn decode(mut raw: Bytes) -> Result<Self, WireError> {
        if raw.len() < COMPACT_HEADER_SIZE {
            return Err(WireError::PacketTooShort);
        }

        let ver_type = raw.get_u8();
        let version = (ver_type >> 4) & 0x0F;
        if version != 1 {
            return Err(WireError::InvalidVersion(version));
        }

        let frame_type = FrameType::from_u8(ver_type & 0x0F)
            .ok_or(WireError::UnknownFrameType(ver_type & 0x0F))?;

        let sender_short_id = raw.get_u32();
        let recipient_short_id = raw.get_u32();
        let msg_id = raw.get_u16();
        let frag_index = raw.get_u8();
        let frag_total = raw.get_u8();
        let ttl = raw.get_u8();

        if ttl == 0 || ttl > MAX_MESH_TTL {
            return Err(WireError::InvalidTtl(ttl));
        }

        if frag_total == 0 || frag_index >= frag_total {
            return Err(WireError::InvalidFragmentIndex(frag_index, frag_total));
        }

        if raw.len() > MAX_FRAGMENT_PAYLOAD_BYTES {
            return Err(WireError::PayloadTooLarge);
        }

        let payload = raw;

        Ok(Self {
            version,
            frame_type,
            sender_short_id,
            recipient_short_id,
            msg_id,
            frag_index,
            frag_total,
            ttl,
            payload,
        })
    }

    /// Splits a payload into fragments bounded by `mtu` with TTL clamped to `1..=MAX_MESH_TTL`.
    pub fn fragment_payload(
        frame_type: FrameType,
        sender_id: u32,
        recipient_id: u32,
        msg_id: u16,
        payload: Bytes,
        mtu: usize,
        ttl: u8,
    ) -> Result<Vec<Self>, WireError> {
        let max_chunk = mtu
            .saturating_sub(COMPACT_HEADER_SIZE)
            .clamp(16, MAX_FRAGMENT_PAYLOAD_BYTES);
        let total_chunks = (payload.len() + max_chunk - 1) / max_chunk;
        let total_chunks = total_chunks.max(1);

        if total_chunks > u8::MAX as usize {
            return Err(WireError::PayloadTooLarge);
        }

        let hop_limit = ttl.clamp(1, MAX_MESH_TTL);

        if payload.is_empty() {
            return Ok(vec![Self {
                version: 1,
                frame_type,
                sender_short_id: sender_id,
                recipient_short_id: recipient_id,
                msg_id,
                frag_index: 0,
                frag_total: 1,
                ttl: hop_limit,
                payload: Bytes::new(),
            }]);
        }

        let mut frames = Vec::with_capacity(total_chunks);
        for (idx, chunk) in payload.chunks(max_chunk).enumerate() {
            frames.push(Self {
                version: 1,
                frame_type,
                sender_short_id: sender_id,
                recipient_short_id: recipient_id,
                msg_id,
                frag_index: idx as u8,
                frag_total: total_chunks as u8,
                ttl: hop_limit,
                payload: Bytes::copy_from_slice(chunk),
            });
        }

        Ok(frames)
    }

    /// Creates a privacy-preserving, Ed25519-signed rotating discovery beacon (`BeaconV2`).
    ///
    /// Never broadcasts the raw 32-byte Ed25519 public key or static 4-byte short ID:
    /// every beacon carries a fresh random nonce, a rotating 16-byte Blake3 tag derivable
    /// only by contacts who already know our `PeerId`, and an Ed25519 signature proving
    /// possession of the identity private key (eliminating route-poisoning spoofing).
    pub fn new_signed_beacon(signing_key: &SigningKey, msg_id: u16, now_secs: u64) -> Self {
        let epoch = now_secs / BEACON_EPOCH_SECS;
        let nonce: [u8; 8] = rand::random();
        let peer_id = signing_key.verifying_key().to_bytes();
        let tag = compute_beacon_tag(&peer_id, epoch, &nonce);
        let ephemeral_short_id = u32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]]);
        let sign_input = beacon_v2_sign_input(epoch, &nonce, &tag, ephemeral_short_id);
        let signature = signing_key.sign(&sign_input).to_bytes();

        let mut payload = BytesMut::with_capacity(BEACON_V2_PAYLOAD_LEN);
        payload.put_u8(BEACON_V2_VERSION);
        payload.put_u64(epoch);
        payload.put_slice(&nonce);
        payload.put_slice(&tag);
        payload.put_slice(&signature);

        Self {
            version: 1,
            frame_type: FrameType::Beacon,
            sender_short_id: ephemeral_short_id,
            recipient_short_id: BROADCAST_SHORT_ID,
            msg_id,
            frag_index: 0,
            frag_total: 1,
            ttl: 1,
            payload: payload.freeze(),
        }
    }

    /// Creates a link-layer acknowledgement frame for a given message.
    pub fn new_ack(local_short_id: u32, recipient_short_id: u32, msg_id: u16, ttl: u8) -> Self {
        Self {
            version: 1,
            frame_type: FrameType::Ack,
            sender_short_id: local_short_id,
            recipient_short_id,
            msg_id,
            frag_index: 0,
            frag_total: 1,
            ttl: ttl.clamp(1, MAX_MESH_TTL),
            payload: Bytes::new(),
        }
    }
}

/// Computes the canonical 4-byte short ID from a 32-byte Ed25519 public key via Blake3.
pub fn compute_short_id(peer_id_bytes: &[u8; 32]) -> u32 {
    let hash = blake3::hash(peer_id_bytes);
    let b = hash.as_bytes();
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// An active radio path discovered for a given peer via an authenticated beacon.
#[derive(Debug, Clone)]
pub struct ActiveRoute {
    pub transport: RadioTransportKind,
    pub hardware_addr: String,
    pub metrics: LinkMetrics,
    pub last_seen: Instant,
}

/// Serializable snapshot of an active authenticated radio route for Kotlin/Desktop UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteSnapshot {
    pub peer_id: [u8; 32],
    pub transport: u8,
    pub hw_addr: String,
    pub rssi_dbm: i8,
}

/// DTN (Delay/Disruption Tolerant Networking) Store-and-Forward bundle.
#[derive(Debug, Clone)]
pub struct DtnBundle {
    pub bundle_id: String,
    pub msg_id: u16,
    pub recipient: [u8; 32],
    pub encrypted_payload: Bytes,
    pub created_at: Instant,
    pub ttl: Duration,
}

#[derive(Debug, Clone)]
pub struct FragmentBuffer {
    pub total: u8,
    pub chunks: BTreeMap<u8, Bytes>,
    pub total_bytes: usize,
    pub created_at: Instant,
}

/// Outcome of processing an incoming compact frame.
#[derive(Debug)]
pub enum MeshProcessResult {
    /// A known contact announced itself via a cryptographically verified `BeaconV2`.
    BeaconDiscovered {
        peer_id: [u8; 32],
        short_id: u32,
        transport: RadioTransportKind,
        hardware_addr: String,
    },
    /// A full multi-fragment payload has completed reassembly.
    PayloadComplete {
        sender_id: Option<[u8; 32]>,
        sender_short_id: u32,
        msg_id: u16,
        payload: Bytes,
        needs_ack: bool,
    },
    /// A link-layer ACK was received for an earlier sent message.
    AckReceived {
        sender_short_id: u32,
        msg_id: u16,
    },
    /// An intermediate fragment was absorbed; waiting for remaining chunks.
    FragmentBuffered {
        sender_short_id: u32,
        msg_id: u16,
        received_chunks: usize,
        total_chunks: usize,
    },
    /// Multi-hop epidemic mesh packet forwarded to next hops.
    Forward {
        forward_frame: Bytes,
        recipient_short_id: u32,
        ttl: u8,
        jitter_ms: u64,
    },
    /// Duplicate frame dropped to suppress broadcast storm or routing loop.
    DuplicateSuppressed,
    /// The frame was ignored (unverified beacon, unknown/forged sender, TTL exhausted, or buffer cap).
    Ignored,
}

/// Thread-safe multi-transport radio mesh router and DTN coordinator.
pub struct MeshRadioRouter {
    local_peer_id: [u8; 32],
    local_short_id: u32,
    relay_enabled: AtomicBool,
    known_peers: RwLock<HashSet<[u8; 32]>>,
    peer_routes: RwLock<HashMap<[u8; 32], Vec<ActiveRoute>>>,
    short_id_map: RwLock<HashMap<u32, [u8; 32]>>,
    dtn_queue: RwLock<HashMap<[u8; 32], Vec<DtnBundle>>>,
    /// Tracks `(recipient_short_id, wire_msg_id) -> Vec<bundle_id>` so ACK deletes from SQLite.
    in_flight_dtn: RwLock<HashMap<(u32, u16), Vec<String>>>,
    /// Prevents spamming identical unacknowledged DTN bundles on consecutive beacons.
    dtn_last_sent: RwLock<HashMap<String, Instant>>,
    reassembly_buf: RwLock<HashMap<(u32, u16), FragmentBuffer>>,
    reassembly_total_bytes: RwLock<usize>,
    seen_cache: RwLock<HashMap<(u32, u16, u8), Instant>>,
    seen_beacons: RwLock<HashMap<([u8; 8], [u8; 8]), Instant>>,
    persistent_store: RwLock<Option<Arc<crate::storage::KeyValueStore>>>,
}

impl MeshRadioRouter {
    pub fn new(local_peer_id: [u8; 32]) -> Self {
        let local_short_id = compute_short_id(&local_peer_id);
        Self {
            local_peer_id,
            local_short_id,
            relay_enabled: AtomicBool::new(true),
            known_peers: RwLock::new(HashSet::new()),
            peer_routes: RwLock::new(HashMap::new()),
            short_id_map: RwLock::new(HashMap::new()),
            dtn_queue: RwLock::new(HashMap::new()),
            in_flight_dtn: RwLock::new(HashMap::new()),
            dtn_last_sent: RwLock::new(HashMap::new()),
            reassembly_buf: RwLock::new(HashMap::new()),
            reassembly_total_bytes: RwLock::new(0),
            seen_cache: RwLock::new(HashMap::new()),
            seen_beacons: RwLock::new(HashMap::new()),
            persistent_store: RwLock::new(None),
        }
    }

    /// Attaches the persistent SQLite encrypted database for offline DTN storage.
    pub fn set_persistent_store(&self, store: Arc<crate::storage::KeyValueStore>) {
        *self.persistent_store.write() = Some(store);
    }

    /// Enables or disables multi-hop epidemic relay forwarding (wired to Android/Desktop UI).
    pub fn set_relay_enabled(&self, enabled: bool) {
        self.relay_enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn is_relay_enabled(&self) -> bool {
        self.relay_enabled.load(Ordering::Relaxed)
    }

    pub fn local_peer_id(&self) -> &[u8; 32] {
        &self.local_peer_id
    }

    pub fn local_short_id(&self) -> u32 {
        self.local_short_id
    }

    /// Registers a known contact so rotating `BeaconV2` tags from this peer can be matched
    /// and Ed25519-verified without broadcasting cleartext `PeerId`s over the air.
    pub fn register_known_peer(&self, peer_id: [u8; 32]) {
        if peer_id == self.local_peer_id {
            return;
        }
        let short_id = compute_short_id(&peer_id);
        self.known_peers.write().insert(peer_id);
        self.short_id_map.write().insert(short_id, peer_id);
    }

    /// Registers a peer's 4-byte short ID to their 32-byte public key (also registers as known).
    pub fn register_peer(&self, short_id: u32, peer_id: [u8; 32]) {
        if peer_id != self.local_peer_id {
            self.known_peers.write().insert(peer_id);
        }
        self.short_id_map.write().insert(short_id, peer_id);
    }

    /// Updates or inserts an active route discovered from an authenticated beacon or explicit link event.
    pub fn update_route(
        &self,
        peer_id: [u8; 32],
        transport: RadioTransportKind,
        hw_addr: String,
        rssi: i8,
    ) {
        let short_id = compute_short_id(&peer_id);
        if peer_id != self.local_peer_id {
            self.known_peers.write().insert(peer_id);
        }
        self.short_id_map.write().insert(short_id, peer_id);

        let mut metrics = LinkMetrics::default_for(transport);
        metrics.rssi_dbm = rssi;

        let mut guard = self.peer_routes.write();
        let routes = guard.entry(peer_id).or_default();

        if let Some(existing) = routes.iter_mut().find(|r| r.transport == transport) {
            existing.hardware_addr = hw_addr;
            existing.metrics = metrics;
            existing.last_seen = Instant::now();
        } else {
            routes.push(ActiveRoute {
                transport,
                hardware_addr: hw_addr,
                metrics,
                last_seen: Instant::now(),
            });
        }
    }

    /// Returns all currently active (non-expired) authenticated radio routes.
    pub fn active_routes_snapshot(&self) -> Vec<RouteSnapshot> {
        let guard = self.peer_routes.read();
        let now = Instant::now();
        let mut out = Vec::new();
        for (peer_id, routes) in guard.iter() {
            for r in routes {
                if now.duration_since(r.last_seen) < Duration::from_secs(ROUTE_EXPIRY_SECS) {
                    out.push(RouteSnapshot {
                        peer_id: *peer_id,
                        transport: r.transport as u8,
                        hw_addr: r.hardware_addr.clone(),
                        rssi_dbm: r.metrics.rssi_dbm,
                    });
                }
            }
        }
        out
    }

    /// Selects the highest-scoring live route for a given payload size.
    pub fn select_best_route(
        &self,
        recipient: &[u8; 32],
        payload_len: usize,
    ) -> Option<ActiveRoute> {
        let guard = self.peer_routes.read();
        let routes = guard.get(recipient)?;
        let now = Instant::now();

        routes
            .iter()
            .filter(|r| now.duration_since(r.last_seen) < Duration::from_secs(ROUTE_EXPIRY_SECS))
            .max_by_key(|r| r.metrics.score_for_payload(payload_len))
            .cloned()
    }

    /// Enqueues an encrypted message in the DTN Store-and-Forward queue (bounded + persisted).
    pub fn enqueue_dtn(
        &self,
        recipient: [u8; 32],
        msg_id: u16,
        encrypted_payload: Bytes,
        ttl: Duration,
    ) -> String {
        let now_secs = unix_now_secs();
        let nonce_suffix: u32 = rand::random();
        let bundle_id = format!(
            "{}_{}_{}_{:08x}",
            hex::encode(recipient),
            msg_id,
            now_secs,
            nonce_suffix
        );

        let mut queue_guard = self.dtn_queue.write();
        let total_existing: usize = queue_guard.values().map(|v| v.len()).sum();
        if total_existing >= MAX_DTN_TOTAL_BUNDLES {
            // Drop oldest bundle from the largest peer queue to enforce global RAM cap.
            if let Some((_k, largest)) = queue_guard.iter_mut().max_by_key(|(_, v)| v.len()) {
                if !largest.is_empty() {
                    let dropped = largest.remove(0);
                    if let Some(store) = self.persistent_store.read().as_ref() {
                        let _ = store.delete_dtn_bundle(&dropped.bundle_id);
                    }
                }
            }
        }

        let peer_queue = queue_guard.entry(recipient).or_default();
        while peer_queue.len() >= MAX_DTN_BUNDLES_PER_PEER {
            let dropped = peer_queue.remove(0);
            if let Some(store) = self.persistent_store.read().as_ref() {
                let _ = store.delete_dtn_bundle(&dropped.bundle_id);
            }
        }

        if let Some(store) = self.persistent_store.read().as_ref() {
            let _ = store.save_dtn_bundle(
                &bundle_id,
                &recipient,
                msg_id,
                &encrypted_payload,
                now_secs,
                ttl.as_secs(),
                1,
            );
        }

        peer_queue.push(DtnBundle {
            bundle_id: bundle_id.clone(),
            msg_id,
            recipient,
            encrypted_payload,
            created_at: Instant::now(),
            ttl,
        });

        bundle_id
    }

    /// Collects all unexpired DTN bundles for `recipient` from both RAM and SQLite,
    /// purging expired SQLite rows. Bundles remain persisted until `ack_dtn` confirms delivery.
    fn collect_unexpired_dtn(&self, recipient: &[u8; 32]) -> Vec<DtnBundle> {
        let now = Instant::now();
        let mut valid_bundles: Vec<DtnBundle> = {
            let mut guard = self.dtn_queue.write();
            if let Some(list) = guard.get_mut(recipient) {
                list.retain(|b| now.duration_since(b.created_at) <= b.ttl);
                list.clone()
            } else {
                Vec::new()
            }
        };

        if let Some(store) = self.persistent_store.read().as_ref() {
            if let Ok(persisted) = store.load_dtn_bundles_for_recipient(recipient) {
                let now_secs = unix_now_secs();
                for p in persisted {
                    if p.created_at_secs.saturating_add(p.ttl_secs) < now_secs {
                        let _ = store.delete_dtn_bundle(&p.bundle_id);
                    } else if !valid_bundles.iter().any(|b| b.bundle_id == p.bundle_id) {
                        let remaining = p
                            .created_at_secs
                            .saturating_add(p.ttl_secs)
                            .saturating_sub(now_secs);
                        valid_bundles.push(DtnBundle {
                            bundle_id: p.bundle_id,
                            msg_id: p.msg_id,
                            recipient: p.recipient_id,
                            encrypted_payload: Bytes::from(p.payload),
                            created_at: Instant::now(),
                            ttl: Duration::from_secs(remaining.max(1)),
                        });
                    }
                }
            }
        }

        valid_bundles
    }

    /// Returns unexpired DTN bundles ready to be sent to `recipient` upon Beacon discovery.
    ///
    /// Keeps bundles safely stored in SQLite until a link-layer ACK calls `ack_dtn()`, while
    /// enforcing `DTN_RESEND_COOLDOWN_SECS` so repeated beacons don't spam duplicates.
    pub fn peek_due_dtn(&self, recipient: &[u8; 32]) -> Vec<DtnBundle> {
        let candidates = self.collect_unexpired_dtn(recipient);
        let now = Instant::now();
        let cooldown = Duration::from_secs(DTN_RESEND_COOLDOWN_SECS);
        let mut last_sent = self.dtn_last_sent.write();
        last_sent.retain(|_, ts| now.duration_since(*ts) < Duration::from_secs(3600));

        let mut due = Vec::new();
        for bundle in candidates {
            let recently_sent = last_sent
                .get(&bundle.bundle_id)
                .map(|t| now.duration_since(*t) < cooldown)
                .unwrap_or(false);
            if !recently_sent {
                last_sent.insert(bundle.bundle_id.clone(), now);
                due.push(bundle);
            }
        }
        due
    }

    /// Drains all unexpired in-memory DTN bundles for `recipient` (persisted SQLite rows
    /// remain durable and tracked in `in_flight_dtn` until `ack_dtn` confirms delivery).
    pub fn drain_dtn(&self, recipient: &[u8; 32]) -> Vec<DtnBundle> {
        let valid = self.collect_unexpired_dtn(recipient);
        self.dtn_queue.write().remove(recipient);

        let recipient_short = compute_short_id(recipient);
        let mut in_flight = self.in_flight_dtn.write();
        for b in &valid {
            in_flight
                .entry((recipient_short, b.msg_id))
                .or_default()
                .push(b.bundle_id.clone());
        }
        valid
    }

    /// Binds an outgoing radio transmission to any matching queued DTN bundle (by payload hash)
    /// so that when the peer's link-layer `Ack(msg_id)` returns, `ack_dtn` purges the bundle
    /// from SQLite and memory.
    pub fn bind_dtn_transmission(
        &self,
        recipient: &[u8; 32],
        wire_bytes: &[u8],
        fallback_msg_id: u16,
    ) -> u16 {
        let target_hash = blake3::hash(wire_bytes);
        let candidates = self.collect_unexpired_dtn(recipient);
        let mut matched_ids = Vec::new();
        let mut chosen_msg_id = fallback_msg_id;

        for b in candidates {
            if blake3::hash(&b.encrypted_payload) == target_hash {
                chosen_msg_id = b.msg_id;
                matched_ids.push(b.bundle_id);
            }
        }

        if !matched_ids.is_empty() {
            let recipient_short = compute_short_id(recipient);
            let mut in_flight = self.in_flight_dtn.write();
            let entry = in_flight.entry((recipient_short, chosen_msg_id)).or_default();
            for id in matched_ids {
                if !entry.contains(&id) {
                    entry.push(id);
                }
            }
        }

        chosen_msg_id
    }

    /// Confirms link-layer delivery of `msg_id` from `sender_short_id`, permanently deleting
    /// matching DTN bundles from both in-memory queues and SQLite persistent storage.
    pub fn ack_dtn(&self, sender_short_id: u32, msg_id: u16) -> usize {
        let mut deleted = 0usize;
        let tracked_ids = self
            .in_flight_dtn
            .write()
            .remove(&(sender_short_id, msg_id))
            .unwrap_or_default();

        if let Some(store) = self.persistent_store.read().as_ref() {
            for bundle_id in &tracked_ids {
                if store.delete_dtn_bundle(bundle_id).is_ok() {
                    deleted += 1;
                }
            }
        }

        if !tracked_ids.is_empty() {
            let mut last_sent = self.dtn_last_sent.write();
            for id in &tracked_ids {
                last_sent.remove(id);
            }
        }

        if let Some(peer_id) = self.resolve_peer_id(sender_short_id) {
            {
                let mut q = self.dtn_queue.write();
                if let Some(list) = q.get_mut(&peer_id) {
                    let before = list.len();
                    list.retain(|b| b.msg_id != msg_id && !tracked_ids.contains(&b.bundle_id));
                    deleted = deleted.max(before.saturating_sub(list.len()));
                }
            }
            if let Some(store) = self.persistent_store.read().as_ref() {
                if let Ok(rows) = store.delete_dtn_bundles_for_recipient_msg(&peer_id, msg_id) {
                    deleted = deleted.max(rows);
                }
            }
        }

        deleted
    }

    /// Resolves a 4-byte short ID back to the canonical 32-byte Ed25519 identity key.
    pub fn resolve_peer_id(&self, short_id: u32) -> Option<[u8; 32]> {
        self.short_id_map.read().get(&short_id).copied()
    }

    /// Verifies a signed rotating `BeaconV2` frame against known contacts.
    ///
    /// Rejects legacy unsigned 32-byte cleartext beacons, stale epochs (> 1 epoch skew),
    /// replayed `(tag, nonce)` pairs, unknown senders, and invalid Ed25519 signatures.
    fn verify_beacon_v2(&self, frame: &CompactFrame, now_secs: u64) -> Option<[u8; 32]> {
        if frame.payload.len() != BEACON_V2_PAYLOAD_LEN || frame.payload[0] != BEACON_V2_VERSION {
            return None;
        }

        let epoch = u64::from_be_bytes(frame.payload[1..9].try_into().ok()?);
        let now_epoch = now_secs / BEACON_EPOCH_SECS;
        if epoch.abs_diff(now_epoch) > 1 {
            return None;
        }

        let nonce: [u8; 8] = frame.payload[9..17].try_into().ok()?;
        let tag: [u8; 16] = frame.payload[17..33].try_into().ok()?;
        let sig_bytes: [u8; 64] = frame.payload[33..97].try_into().ok()?;

        // Header sender_short_id must match rotating tag prefix (no static short_id in beacons).
        let expected_ephemeral_short = u32::from_be_bytes([tag[0], tag[1], tag[2], tag[3]]);
        if frame.sender_short_id != expected_ephemeral_short {
            return None;
        }

        // Bounded replay protection for beacons.
        {
            let tag_prefix: [u8; 8] = tag[0..8].try_into().ok()?;
            let replay_key = (tag_prefix, nonce);
            let mut seen_b = self.seen_beacons.write();
            let now = Instant::now();
            if seen_b.len() >= MAX_SEEN_CACHE_ENTRIES {
                seen_b.retain(|_, t| now.duration_since(*t) < Duration::from_secs(SEEN_CACHE_EXPIRY_SECS));
                if seen_b.len() >= MAX_SEEN_CACHE_ENTRIES {
                    if let Some(oldest_key) = seen_b.iter().min_by_key(|(_, t)| *t).map(|(k, _)| *k) {
                        seen_b.remove(&oldest_key);
                    }
                }
            }
            if let Some(prev) = seen_b.get(&replay_key) {
                if prev.elapsed() < Duration::from_secs(SEEN_CACHE_EXPIRY_SECS) {
                    return None;
                }
            }
            seen_b.insert(replay_key, now);
        }

        // Match rotating tag against known contacts (never our own PeerId).
        let matched_peer = {
            let peers = self.known_peers.read();
            peers.iter().copied().find(|candidate| {
                *candidate != self.local_peer_id
                    && compute_beacon_tag(candidate, epoch, &nonce) == tag
            })
        }?;

        // Cryptographically verify Ed25519 signature over the rotating beacon transcript.
        let verifying_key = VerifyingKey::from_bytes(&matched_peer).ok()?;
        let signature = Signature::from_bytes(&sig_bytes);
        let sign_input = beacon_v2_sign_input(epoch, &nonce, &tag, frame.sender_short_id);
        verifying_key.verify(&sign_input, &signature).ok()?;

        Some(matched_peer)
    }

    /// Inserts into `seen_cache` with a strict hard cap (`MAX_SEEN_CACHE_ENTRIES`).
    /// Returns `true` if the entry was already seen (duplicate).
    fn check_and_record_seen(&self, key: (u32, u16, u8)) -> bool {
        let mut seen = self.seen_cache.write();
        let now = Instant::now();
        let window = Duration::from_secs(SEEN_CACHE_EXPIRY_SECS);

        if let Some(seen_at) = seen.get(&key) {
            if now.duration_since(*seen_at) < window {
                return true;
            }
        }

        if seen.len() >= MAX_SEEN_CACHE_ENTRIES {
            seen.retain(|_, t| now.duration_since(*t) < window);
            while seen.len() >= MAX_SEEN_CACHE_ENTRIES {
                if let Some(oldest_key) = seen.iter().min_by_key(|(_, t)| *t).map(|(k, _)| *k) {
                    seen.remove(&oldest_key);
                } else {
                    break;
                }
            }
        }

        seen.insert(key, now);
        false
    }

    /// Processes an incoming raw frame and advances fragmentation/DTN/multi-hop state.
    pub fn process_incoming_frame(
        &self,
        raw_bytes: Bytes,
        transport: RadioTransportKind,
        hw_addr: String,
        rssi: i8,
    ) -> Result<MeshProcessResult, WireError> {
        let frame = CompactFrame::decode(raw_bytes)?;

        // 1. Process Beacon frames (Signed rotating BeaconV2 only — rejects unsigned cleartext beacons)
        if frame.frame_type == FrameType::Beacon {
            if let Some(peer_id) = self.verify_beacon_v2(&frame, unix_now_secs()) {
                let canonical_short = compute_short_id(&peer_id);
                self.update_route(peer_id, transport, hw_addr.clone(), rssi);
                return Ok(MeshProcessResult::BeaconDiscovered {
                    peer_id,
                    short_id: canonical_short,
                    transport,
                    hardware_addr: hw_addr,
                });
            }
            return Ok(MeshProcessResult::Ignored);
        }

        // Loop detection / Broadcast storm mitigation via strictly bounded SeenCache
        if self.check_and_record_seen((frame.sender_short_id, frame.msg_id, frame.frag_index)) {
            return Ok(MeshProcessResult::DuplicateSuppressed);
        }

        // Multi-hop routing: if packet is not for us and not broadcast, forward ONLY when
        // relay_enabled is active and TTL is strictly within 2..=MAX_MESH_TTL.
        if frame.recipient_short_id != self.local_short_id
            && frame.recipient_short_id != BROADCAST_SHORT_ID
        {
            if self.is_relay_enabled() && frame.ttl > 1 && frame.ttl <= MAX_MESH_TTL {
                let mut forwarded = frame.clone();
                forwarded.ttl = frame.ttl.saturating_sub(1);
                let forward_frame = forwarded.encode();
                let jitter_ms = 50 + (rand::random::<u64>() % 200);
                return Ok(MeshProcessResult::Forward {
                    forward_frame,
                    recipient_short_id: frame.recipient_short_id,
                    ttl: forwarded.ttl,
                    jitter_ms,
                });
            } else {
                return Ok(MeshProcessResult::Ignored);
            }
        }

        // Security note: DO NOT update `peer_routes` on unauthenticated Data/Ack frames here —
        // routes are only updated after cryptographic authentication (BeaconV2 or E2EE verify).

        // 2. Process ACK frames
        if frame.frame_type == FrameType::Ack {
            return Ok(MeshProcessResult::AckReceived {
                sender_short_id: frame.sender_short_id,
                msg_id: frame.msg_id,
            });
        }

        // 3. Process Data frames (strictly bounded fragment reassembly)
        if frame.frame_type == FrameType::DataConfirm || frame.frame_type == FrameType::DataNonConf
        {
            if frame.frag_total == 0 || frame.frag_index >= frame.frag_total {
                return Ok(MeshProcessResult::Ignored);
            }
            let key = (frame.sender_short_id, frame.msg_id);
            let mut complete_bytes = None;
            let total = frame.frag_total as usize;
            let received_chunks;

            {
                let mut reassembly = self.reassembly_buf.write();
                let mut total_bytes_guard = self.reassembly_total_bytes.write();
                let now = Instant::now();
                let expiry = Duration::from_secs(FRAGMENT_EXPIRY_SECS);

                // Always purge expired entries when approaching limits.
                if reassembly.len() >= MAX_REASSEMBLY_ENTRIES
                    || total_bytes_guard.saturating_add(frame.payload.len())
                        > MAX_REASSEMBLY_TOTAL_BYTES
                {
                    reassembly.retain(|_, v| {
                        let keep = now.duration_since(v.created_at) < expiry;
                        if !keep {
                            *total_bytes_guard = total_bytes_guard.saturating_sub(v.total_bytes);
                        }
                        keep
                    });
                }

                // Enforce hard anti-DoS cap on concurrent sessions and total buffered RAM.
                if !reassembly.contains_key(&key) && reassembly.len() >= MAX_REASSEMBLY_ENTRIES {
                    return Ok(MeshProcessResult::Ignored);
                }

                let incoming_len = frame.payload.len();
                let already_present_len = reassembly
                    .get(&key)
                    .and_then(|e| e.chunks.get(&frame.frag_index))
                    .map(|b| b.len())
                    .unwrap_or(0);
                let projected_total = total_bytes_guard
                    .saturating_sub(already_present_len)
                    .saturating_add(incoming_len);
                if projected_total > MAX_REASSEMBLY_TOTAL_BYTES {
                    return Ok(MeshProcessResult::Ignored);
                }

                let entry = reassembly.entry(key).or_insert_with(|| FragmentBuffer {
                    total: frame.frag_total,
                    chunks: BTreeMap::new(),
                    total_bytes: 0,
                    created_at: now,
                });

                if entry.total != frame.frag_total {
                    return Ok(MeshProcessResult::Ignored);
                }

                if let Some(old) = entry.chunks.insert(frame.frag_index, frame.payload) {
                    entry.total_bytes = entry.total_bytes.saturating_sub(old.len());
                    *total_bytes_guard = total_bytes_guard.saturating_sub(old.len());
                }
                entry.total_bytes = entry.total_bytes.saturating_add(incoming_len);
                *total_bytes_guard = total_bytes_guard.saturating_add(incoming_len);
                received_chunks = entry.chunks.len();

                if received_chunks == total {
                    let mut combined = BytesMut::with_capacity(entry.total_bytes);
                    for (_, chunk) in entry.chunks.iter() {
                        combined.extend_from_slice(chunk);
                    }
                    complete_bytes = Some(combined.freeze());
                }
            }

            if let Some(payload) = complete_bytes {
                let mut reassembly = self.reassembly_buf.write();
                if let Some(removed) = reassembly.remove(&key) {
                    let mut total_bytes_guard = self.reassembly_total_bytes.write();
                    *total_bytes_guard = total_bytes_guard.saturating_sub(removed.total_bytes);
                }
                let sender_id = self.resolve_peer_id(frame.sender_short_id);
                let needs_ack = frame.frame_type == FrameType::DataConfirm;

                return Ok(MeshProcessResult::PayloadComplete {
                    sender_id,
                    sender_short_id: frame.sender_short_id,
                    msg_id: frame.msg_id,
                    payload,
                    needs_ack,
                });
            }

            return Ok(MeshProcessResult::FragmentBuffered {
                sender_short_id: frame.sender_short_id,
                msg_id: frame.msg_id,
                received_chunks,
                total_chunks: total,
            });
        }

        Ok(MeshProcessResult::Ignored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signing_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn test_short_id_deterministic() {
        let peer_a = [7u8; 32];
        let peer_b = [8u8; 32];
        let id_a1 = compute_short_id(&peer_a);
        let id_a2 = compute_short_id(&peer_a);
        let id_b = compute_short_id(&peer_b);

        assert_eq!(id_a1, id_a2);
        assert_ne!(id_a1, id_b);
    }

    #[test]
    fn test_compact_frame_encode_decode_and_ttl_limit() {
        let frame = CompactFrame {
            version: 1,
            frame_type: FrameType::DataConfirm,
            sender_short_id: 0x12345678,
            recipient_short_id: 0x87654321,
            msg_id: 42,
            frag_index: 2,
            frag_total: 5,
            ttl: MAX_MESH_TTL,
            payload: Bytes::from_static(b"ADA Offgrid Mesh"),
        };

        let encoded = frame.encode();
        assert_eq!(encoded.len(), COMPACT_HEADER_SIZE + 16);

        let decoded = CompactFrame::decode(encoded.clone()).expect("decode failed");
        assert_eq!(decoded, frame);

        // Tamper TTL to > MAX_MESH_TTL (e.g. 255) -> must be rejected
        let mut bad = encoded.to_vec();
        bad[13] = 255;
        assert_eq!(
            CompactFrame::decode(Bytes::from(bad)),
            Err(WireError::InvalidTtl(255))
        );

        // Tamper TTL to 0 -> must be rejected
        let mut zero_ttl = encoded.to_vec();
        zero_ttl[13] = 0;
        assert_eq!(
            CompactFrame::decode(Bytes::from(zero_ttl)),
            Err(WireError::InvalidTtl(0))
        );
    }

    #[test]
    fn test_signed_beacon_v2_is_unlinkable_and_rejects_forgery_and_legacy() {
        let alice_sk = signing_key(1);
        let bob_sk = signing_key(2);
        let alice_pub = alice_sk.verifying_key().to_bytes();
        let bob_pub = bob_sk.verifying_key().to_bytes();

        let router = MeshRadioRouter::new(alice_pub);
        router.register_known_peer(bob_pub);

        let now = unix_now_secs();
        let b1 = CompactFrame::new_signed_beacon(&bob_sk, 1, now);
        let b2 = CompactFrame::new_signed_beacon(&bob_sk, 2, now);

        // Two beacons from the same peer must be completely unlinkable on the wire
        // and must NOT contain Bob's cleartext 32-byte PeerId.
        assert_ne!(b1.sender_short_id, b2.sender_short_id);
        assert_ne!(b1.payload, b2.payload);
        let raw1 = b1.encode();
        assert!(
            !raw1.windows(32).any(|w| w == bob_pub),
            "BeaconV2 leaked cleartext PeerId!"
        );

        // Valid signed beacon is accepted
        let res = router
            .process_incoming_frame(raw1.clone(), RadioTransportKind::BleCodedPhy, "ble-bob".into(), -70)
            .unwrap();
        match res {
            MeshProcessResult::BeaconDiscovered { peer_id, short_id, .. } => {
                assert_eq!(peer_id, bob_pub);
                assert_eq!(short_id, compute_short_id(&bob_pub));
            }
            other => panic!("expected BeaconDiscovered, got {other:?}"),
        }

        // Exact replay of the same beacon must be ignored
        let replay = router
            .process_incoming_frame(raw1.clone(), RadioTransportKind::BleCodedPhy, "ble-bob".into(), -70)
            .unwrap();
        assert!(matches!(replay, MeshProcessResult::Ignored));

        // Tampered signature must be ignored
        let mut tampered = b2.encode().to_vec();
        let last = tampered.len() - 1;
        tampered[last] ^= 0xFF;
        let forged = router
            .process_incoming_frame(
                Bytes::from(tampered),
                RadioTransportKind::BleCodedPhy,
                "attacker".into(),
                -40,
            )
            .unwrap();
        assert!(matches!(forged, MeshProcessResult::Ignored));

        // Legacy unsigned 32-byte cleartext beacon must be rejected
        let legacy_frame = CompactFrame {
            version: 1,
            frame_type: FrameType::Beacon,
            sender_short_id: compute_short_id(&bob_pub),
            recipient_short_id: BROADCAST_SHORT_ID,
            msg_id: 99,
            frag_index: 0,
            frag_total: 1,
            ttl: 1,
            payload: Bytes::copy_from_slice(&bob_pub),
        };
        let legacy_res = router
            .process_incoming_frame(
                legacy_frame.encode(),
                RadioTransportKind::BleCodedPhy,
                "spoofed".into(),
                -40,
            )
            .unwrap();
        assert!(matches!(legacy_res, MeshProcessResult::Ignored));
    }

    #[test]
    fn test_fragmentation_and_reassembly() {
        let alice_sk = signing_key(1);
        let bob_sk = signing_key(2);
        let alice_pub = alice_sk.verifying_key().to_bytes();
        let bob_pub = bob_sk.verifying_key().to_bytes();
        let bob_short = compute_short_id(&bob_pub);

        let router = MeshRadioRouter::new(alice_pub);
        router.register_known_peer(bob_pub);

        // Authenticate sender route via signed BeaconV2
        let beacon = CompactFrame::new_signed_beacon(&bob_sk, 1, unix_now_secs());
        let res = router
            .process_incoming_frame(
                beacon.encode(),
                RadioTransportKind::BleCodedPhy,
                "AA:BB:CC:DD:EE:FF".into(),
                -70,
            )
            .unwrap();
        assert!(matches!(res, MeshProcessResult::BeaconDiscovered { peer_id, .. } if peer_id == bob_pub));

        // Create large payload: 450 bytes -> with BLE MTU 180 (166 payload per chunk) -> 3 fragments
        let large_payload = Bytes::from(vec![42u8; 450]);
        let fragments = CompactFrame::fragment_payload(
            FrameType::DataConfirm,
            bob_short,
            router.local_short_id(),
            100,
            large_payload.clone(),
            180,
            4,
        )
        .unwrap();

        assert_eq!(fragments.len(), 3);

        // Feed fragments out of order: 1, 0, 2
        let r1 = router
            .process_incoming_frame(fragments[1].encode(), RadioTransportKind::BleCodedPhy, "addr".into(), -75)
            .unwrap();
        assert!(matches!(r1, MeshProcessResult::FragmentBuffered { .. }));

        let r0 = router
            .process_incoming_frame(fragments[0].encode(), RadioTransportKind::BleCodedPhy, "addr".into(), -75)
            .unwrap();
        assert!(matches!(r0, MeshProcessResult::FragmentBuffered { .. }));

        let r2 = router
            .process_incoming_frame(fragments[2].encode(), RadioTransportKind::BleCodedPhy, "addr".into(), -75)
            .unwrap();

        match r2 {
            MeshProcessResult::PayloadComplete {
                sender_id,
                msg_id,
                payload,
                needs_ack,
                ..
            } => {
                assert_eq!(sender_id, Some(bob_pub));
                assert_eq!(msg_id, 100);
                assert_eq!(payload, large_payload);
                assert!(needs_ack);
            }
            other => panic!("expected PayloadComplete, got {other:?}"),
        }
    }

    #[test]
    fn test_link_metrics_route_scoring() {
        let router = MeshRadioRouter::new([1u8; 32]);
        let peer = [9u8; 32];

        router.update_route(peer, RadioTransportKind::BleCodedPhy, "ble-mac".into(), -90);
        router.update_route(peer, RadioTransportKind::WifiAwareNan, "nan-handle".into(), -60);

        let best_for_large = router.select_best_route(&peer, 100_000).unwrap();
        assert_eq!(best_for_large.transport, RadioTransportKind::WifiAwareNan);

        let best_for_small = router.select_best_route(&peer, 20).unwrap();
        assert_eq!(best_for_small.transport, RadioTransportKind::WifiAwareNan);
    }

    #[test]
    fn test_dtn_persistence_and_delete_on_ack() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("dtn_test.db");
        let kv = Arc::new(
            crate::storage::KeyValueStore::open_encrypted(&db_path, &[0x42u8; 32]).unwrap(),
        );

        let router = MeshRadioRouter::new([1u8; 32]);
        router.set_persistent_store(kv.clone());
        let peer = [5u8; 32];
        router.register_known_peer(peer);

        let p1 = Bytes::from_static(b"Offline Encrypted Message 1");
        let p2 = Bytes::from_static(b"Offline Encrypted Message 2");
        router.enqueue_dtn(peer, 10, p1.clone(), Duration::from_secs(3600));
        router.enqueue_dtn(peer, 20, p2.clone(), Duration::from_secs(3600));

        // Persisted in SQLite
        assert_eq!(kv.load_dtn_bundles_for_recipient(&peer).unwrap().len(), 2);

        // Beacon wakes up DTN delivery via peek_due_dtn; rows remain in SQLite until ACK
        let due = router.peek_due_dtn(&peer);
        assert_eq!(due.len(), 2);
        // Cooldown suppresses immediate duplicate flush
        assert!(router.peek_due_dtn(&peer).is_empty());

        // Bind outgoing frames to msg_id and simulate ACK for message 1
        let bound_id_1 = router.bind_dtn_transmission(&peer, &p1, 999);
        assert_eq!(bound_id_1, 10);
        assert_eq!(kv.load_dtn_bundles_for_recipient(&peer).unwrap().len(), 2);

        let removed = router.ack_dtn(compute_short_id(&peer), bound_id_1);
        assert!(removed >= 1);
        let remaining = kv.load_dtn_bundles_for_recipient(&peer).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].msg_id, 20);
    }

    #[test]
    fn test_multihop_forwarding_ttl_and_relay_toggle() {
        let node_a_pub = [10u8; 32];
        let node_b_pub = [20u8; 32];
        let node_c_pub = [30u8; 32];

        let short_a = compute_short_id(&node_a_pub);
        let short_c = compute_short_id(&node_c_pub);

        let router_b = MeshRadioRouter::new(node_b_pub);

        let frame = CompactFrame {
            version: 1,
            frame_type: FrameType::DataNonConf,
            sender_short_id: short_a,
            recipient_short_id: short_c,
            msg_id: 777,
            frag_index: 0,
            frag_total: 1,
            ttl: 3,
            payload: Bytes::from_static(b"Multi-hop Payload"),
        };

        let res = router_b
            .process_incoming_frame(
                frame.encode(),
                RadioTransportKind::BleCodedPhy,
                "mac-a".into(),
                -70,
            )
            .unwrap();

        match res {
            MeshProcessResult::Forward {
                forward_frame,
                recipient_short_id,
                ttl,
                jitter_ms,
            } => {
                assert_eq!(recipient_short_id, short_c);
                assert_eq!(ttl, 2);
                assert!(jitter_ms >= 50 && jitter_ms <= 250);

                let decoded = CompactFrame::decode(forward_frame).unwrap();
                assert_eq!(decoded.ttl, 2);
                assert_eq!(decoded.sender_short_id, short_a);
            }
            other => panic!("Expected MeshProcessResult::Forward, got {other:?}"),
        }

        // Duplicate suppressed
        let dup = router_b
            .process_incoming_frame(
                frame.encode(),
                RadioTransportKind::BleCodedPhy,
                "mac-a".into(),
                -70,
            )
            .unwrap();
        assert!(matches!(dup, MeshProcessResult::DuplicateSuppressed));

        // Disabling relay must stop multi-hop forwarding
        router_b.set_relay_enabled(false);
        let frame2 = CompactFrame {
            msg_id: 778,
            ..frame
        };
        let blocked = router_b
            .process_incoming_frame(
                frame2.encode(),
                RadioTransportKind::BleCodedPhy,
                "mac-a".into(),
                -70,
            )
            .unwrap();
        assert!(matches!(blocked, MeshProcessResult::Ignored));
    }

    #[test]
    fn test_seen_cache_and_reassembly_hard_caps() {
        let router = MeshRadioRouter::new([1u8; 32]);
        let dst = router.local_short_id();

        // Flood reassembly_buf with > MAX_REASSEMBLY_ENTRIES incomplete messages
        for i in 0..(MAX_REASSEMBLY_ENTRIES + 40) {
            let f = CompactFrame {
                version: 1,
                frame_type: FrameType::DataNonConf,
                sender_short_id: 0x1000 + i as u32,
                recipient_short_id: dst,
                msg_id: i as u16,
                frag_index: 0,
                frag_total: 2,
                ttl: 2,
                payload: Bytes::from(vec![0xAAu8; 64]),
            };
            let _ = router.process_incoming_frame(
                f.encode(),
                RadioTransportKind::LanMulticast,
                "flood".into(),
                -50,
            );
        }
        assert!(router.reassembly_buf.read().len() <= MAX_REASSEMBLY_ENTRIES);

        // Flood seen_cache with > MAX_SEEN_CACHE_ENTRIES unique packets
        for i in 0..(MAX_SEEN_CACHE_ENTRIES + 200) {
            let _ = router.check_and_record_seen((i as u32, (i & 0xFFFF) as u16, 0));
        }
        assert!(router.seen_cache.read().len() <= MAX_SEEN_CACHE_ENTRIES);
    }
}
