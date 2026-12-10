//! ADA Core Public API
//!
//! ADACore is the main entry point. It owns and coordinates all subsystems.
//! Designed to be embedded in mobile apps via FFI or used as a Rust library.

use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};
use tokio::task::JoinHandle;

use crate::{
    bridge::BridgeManager,
    bridge::{
        mailbox::{
            fresh_bridge_auth, http_ack_challenge, http_pull_challenge, http_push_challenge,
            recv_frame, register_challenge, send_frame, verify_bridge_identity,
            BridgeDeliveryLane, BridgeEnvelope, BridgeFrame, BridgePushDisposition, HttpAckRequest,
            HttpAckResponse, HttpPullRequest, HttpPullResponse, HttpPushRequest, HttpPushResponse,
        },
        manifest::{BridgeManifestPayload, SignedBridgeManifest},
        BridgeConfig, BridgeProtocol,
    },
    config::{ADAConfig, ConnectionProfile},
    crypto::prekeys::PreKeyManager,
    error::{ADAError, Result},
    group::GroupManager,
    identity::{EphemeralContactKey, Identity, PeerId, PublicBundle},
    media::{
        call::{CallId, IceCandidate},
        CallManager,
    },
    messaging::{
        session::{EncryptedWire, SessionManager, WireEnvelope},
        store::{ConversationId, MessageStore},
        types::{Message, MessageKind, MessageStatus},
    },
    network::{dpi::ObfuscationMode, iroh_transport::IrohTransport, relay::RelayManager},
    storage::{IdentityStore, KeyValueStore},
    transfer::{TransferEvent, TransferManager},
    transport::{
        route_from_bridge_protocol, DeliveryClass, RouteAttempt, RouteCapabilities,
        TransportOutcome as RoutedTransportOutcome, TransportPolicy, TransportRoute,
        TransportRouter,
    },
};

const MESSAGE_TIMESTAMP_PAST_GRACE_SECS: u64 = 10 * 60;
const MESSAGE_TIMESTAMP_FUTURE_SKEW_SECS: u64 = 5 * 60;
const IROH_START_RETRY_SECS: u64 = 5;
/// After this many consecutive iroh send failures the core emits
/// `NetworkDisconnected` so the UI downgrades the connectivity indicator.
/// Number of consecutive iroh QUIC send failures before emitting a
/// `NetworkDisconnected` event.  Raised to 5 (from 3) to avoid spurious
/// disconnection events during brief WiFi↔LTE handoffs where 1-2 sends
/// may fail before `notify_network_available` re-opens the path.
const IROH_CONSECUTIVE_FAIL_THRESHOLD: u32 = 5;
/// Safety cap for concurrent background iroh warmups when many contacts are added.
const CONTACT_WARMUP_INFLIGHT_LIMIT: u32 = 16;
/// Minimum interval between automatic sync requests to the same peer.
const SYNC_REQUEST_COOLDOWN_MS: u64 = 15_000;
/// Max known IDs included in one sync request.
const SYNC_KNOWN_IDS_MAX: usize = 256;
/// Max missing messages included in one sync response.
const SYNC_MESSAGES_PER_RESPONSE_MAX: usize = 128;
/// Max consecutive paginated `has_more` sync rounds per peer (prevents infinite sync loops).
const SYNC_MAX_CONSECUTIVE_ROUNDS: u32 = 16;
/// Max chunk indices serviced per single `ChunkRequest` message.
const CHUNK_REQUEST_MAX_INDICES: usize = 64;
/// Max window scanned locally when building sync diff.
const SYNC_MESSAGES_SCAN_WINDOW: usize = SYNC_MESSAGES_PER_RESPONSE_MAX * 4;
/// Timeout budget for quick iroh attempt before switching to bridge path.
const IROH_FAST_FAILOVER_TIMEOUT_MS: u64 = 3_000;
const BRIDGE_HTTP_MAILBOX_TIMEOUT_SECS: u64 = 15;
/// Per-request budget when fetching bridge manifests.
///
/// Manifests are fetched from every configured operator in one pass, so a single
/// black-holed operator URL must not be able to stall the manifests that follow it.
/// KV key: JSON array of revoked built-in / user manifest publisher keys (hex).
const REVOKED_MANIFEST_KEYS_KV: &str = "config/revoked_manifest_keys_json";
/// Hard response size cap for HTTP/HTTPS bridge manifest fetches (512 KiB).
const MAX_MANIFEST_RESPONSE_BYTES: usize = 512 * 1024;
/// Per-request HTTP timeout for user-initiated manifest URL imports (12 s).
const MANIFEST_IMPORT_TIMEOUT_SECS: u64 = 12;

fn validate_manifest_fetch_url(url: &str) -> Result<reqwest::Url> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.len() > 2048 {
        return Err(ADAError::Bridge("manifest URL length out of bounds".into()));
    }
    let parsed = reqwest::Url::parse(trimmed)
        .map_err(|e| ADAError::Bridge(format!("invalid manifest URL: {}", e)))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ADAError::Bridge(
            "manifest URL must not contain embedded credentials".into(),
        ));
    }
    #[cfg(test)]
    if parsed.scheme() == "http"
        && matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost"))
    {
        return Ok(parsed);
    }
    if parsed.scheme() != "https" {
        return Err(ADAError::Bridge(format!(
            "manifest URL must use https:// (got '{}')",
            parsed.scheme()
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ADAError::Bridge("manifest URL missing host".into()))?;
    let bare = host.trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if bare.parse::<std::net::IpAddr>().is_ok()
        || !bare.contains('.')
        || bare == "localhost"
        || bare.ends_with(".localhost")
        || bare.ends_with(".local")
        || bare.ends_with(".internal")
        || bare.ends_with(".home.arpa")
        || bare.ends_with(".lan")
    {
        return Err(ADAError::Bridge(format!(
            "manifest URL host '{}' is forbidden (SSRF protection)",
            host
        )));
    }
    Ok(parsed)
}

async fn read_bounded_http_text(mut response: reqwest::Response, max_bytes: usize) -> Result<String> {
    if let Some(len) = response.content_length() {
        if len as usize > max_bytes {
            return Err(ADAError::Bridge(format!(
                "manifest response too large ({} > {} bytes)",
                len, max_bytes
            )));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| ADAError::Bridge(format!("manifest body read: {}", e)))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ADAError::Bridge(format!(
                "manifest response exceeded {} byte limit",
                max_bytes
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    String::from_utf8(buf).map_err(|e| ADAError::Bridge(format!("manifest UTF-8: {}", e)))
}

fn spawn_background_task<F>(task_name: &'static str, future: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(future);
        return;
    }

    let thread_name = format!("ada-{}", task_name);
    let spawn_result = std::thread::Builder::new()
        .name(thread_name)
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    tracing::warn!("{} runtime init failed: {}", task_name, error);
                    return;
                }
            };
            runtime.block_on(future);
        });

    if let Err(error) = spawn_result {
        tracing::warn!("{} thread spawn failed: {}", task_name, error);
    }
}

/// Events emitted by ADACore to the UI layer
#[derive(Debug, Clone)]
pub enum ADAEvent {
    /// Connected to the P2P network
    NetworkConnected,
    /// Disconnected from P2P network
    NetworkDisconnected,
    /// A peer came online
    PeerOnline(PeerId),
    /// A peer went offline
    PeerOffline(PeerId),
    /// A new message was received
    MessageReceived(Message),
    /// A message delivery status changed
    MessageStatusChanged {
        message_id: [u8; 16],
        status: crate::messaging::types::MessageStatus,
    },
    /// A previously sent text message was edited.
    MessageEdited { target_message_id: [u8; 16] },
    /// The transport route chosen for a message changed or became known.
    MessageRouteChanged {
        message_id: [u8; 16],
        route: String,
        queue_depth: Option<u32>,
        latency_ms: Option<u64>,
    },
    /// Incoming call
    IncomingCall {
        call_id: CallId,
        from: PeerId,
        has_video: bool,
        offer_sdp: String,
        room: Option<GroupCallRoomSnapshot>,
    },
    /// ICE restart offer received for an existing call (offerer sent fresh ICE credentials)
    IceRestartOffer {
        call_id: CallId,
        peer: PeerId,
        offer_sdp: String,
    },
    /// ICE candidate received from remote peer
    IceCandidate {
        call_id: CallId,
        peer: PeerId,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    },
    /// Call state changed
    CallStateChanged {
        call_id: CallId,
        peer: PeerId,
        has_video: bool,
        state: crate::media::call::CallState,
        answer_sdp: Option<String>,
    },
    /// Explicit call failure event (signaling failure, ring/ICE timeout, transport error)
    CallFailed {
        call_id: CallId,
        peer: PeerId,
        has_video: bool,
        reason: String,
    },
    /// Explicit call unavailable event (route cannot carry realtime media, e.g. mailbox-only / relay-only without live bridge)
    CallUnavailable {
        peer: PeerId,
        has_video: bool,
        reason: String,
        detail: String,
    },
    /// File transfer event
    TransferEvent(TransferEvent),
    /// A peer's public bundle was discovered
    PeerDiscovered(PublicBundle),
    /// A group invite was received
    GroupInviteReceived {
        group_id: [u8; 16],
        group_name: String,
        from: PeerId,
    },
    /// We successfully joined a group
    GroupJoined {
        group_id: [u8; 16],
        group_name: String,
    },
    /// A contact's profile was added/updated
    ContactUpdated(PublicBundle),
    /// A contact presented a different X3DH identity key than the one pinned for it.
    ///
    /// The new key is **not** in force: it is held as pending until the user compares
    /// safety numbers out-of-band and calls
    /// [`ADACore::accept_contact_key_change`].  Until then messages keep using the
    /// previously accepted key, so a substituted contact card cannot silently take
    /// over the conversation.
    ContactKeyChanged {
        peer_id: PeerId,
        /// Safety number for comparison, digits only (60 digits).
        safety_number: String,
        /// Whether the **new** key was bound to the peer's Ed25519 identity by a
        /// valid signature.  `false` means the card is unauthenticated and the
        /// warning should be treated as serious.
        ik_authenticated: bool,
    },
    /// A peer offered a large file via Iroh Blobs.
    /// Call `ADACore::fetch_file_blob(from, hash)` to download the bytes.
    BlobAvailable {
        from: PeerId,
        file_id: [u8; 16],
        file_name: String,
        file_size: u64,
        mime_type: String,
        /// Blake3 hash to pass to `fetch_file_blob()`
        hash: [u8; 32],
    },

    // --- Local Mesh Events ---
    /// Sent when Rust needs Android to push bytes over BLE / Wi-Fi Direct to a nearby peer
    SendViaLocalMesh { peer: PeerId, payload: Vec<u8> },

    /// An error occurred
    Error(String),
}

#[derive(Clone, Debug)]
pub struct GroupCallRoomSnapshot {
    pub group_id: [u8; 16],
    pub session_id: [u8; 16],
    pub has_video: bool,
    pub participants: Vec<PeerId>,
}

#[derive(Clone, Debug)]
pub struct ActiveCallSnapshot {
    pub call_id: CallId,
    pub peer: PeerId,
    pub has_video: bool,
    pub is_outgoing: bool,
    pub state: crate::media::call::CallState,
    pub room: Option<GroupCallRoomSnapshot>,
}

#[derive(Clone, Debug)]
struct GroupCallRoomState {
    group_id: [u8; 16],
    session_id: [u8; 16],
    has_video: bool,
    participants: Vec<PeerId>,
    call_ids: std::collections::HashSet<CallId>,
}

// ─── Device snapshot (Wi-Fi desktop link sync) ────────────────────────────────

/// A full device snapshot for syncing from mobile to a secondary desktop device.
///
/// Contains identity secret material, all contact public bundles, per-peer
/// ratchet session states (as plaintext bincode — the snapshot is transmitted
/// over a local, token-authenticated network channel), and recent message
/// history.  Schema version 1.
#[derive(serde::Serialize, serde::Deserialize)]
pub struct DeviceSnapshot {
    /// Schema version — always 1.
    pub version: u8,
    /// Unix timestamp (seconds) when the snapshot was created.
    pub exported_at: u64,
    /// The mobile identity to import on the desktop.
    pub identity: crate::identity::IdentityExport,
    /// All known contact public bundles.
    pub peer_bundles: Vec<crate::identity::PublicBundle>,
    /// Per-peer double-ratchet session state (plaintext serialised bytes).
    pub ratchet_sessions: Vec<RatchetEntry>,
    /// Recent messages across all direct conversations (last 1000 per peer, blobs stripped).
    pub recent_messages: Vec<crate::storage::ChatMessage>,
    /// 32-byte shared symmetric key for the device sync channel.
    /// Generated randomly by the phone at export time and shared to the desktop
    /// inside this snapshot.  Both sides use it for AEAD-authenticated sync pushes.
    /// `None` for old snapshots (backward compat); treated as no-sync-channel.
    #[serde(default)]
    pub link_key: Option<[u8; 32]>,
}

/// One ratchet session entry inside a [`DeviceSnapshot`].
#[derive(serde::Serialize, serde::Deserialize)]
pub struct RatchetEntry {
    /// Remote peer id (base64-encoded).
    pub peer_id_b64: String,
    /// `bincode`-serialised [`crate::crypto::ratchet::RatchetState`] (plaintext).
    pub state_bytes: Vec<u8>,
}

/// Key used to store a linked (snapshot) identity override in the encrypted KV.
///
/// When the desktop is paired from a phone snapshot with
/// [`ADACore::from_snapshot_with_pattern`], the snapshot's `IdentityExport` is
/// stored under this key inside the pattern-encrypted `keys.db`.  Subsequent
/// calls to [`ADACore::from_pattern`] detect this key and use the stored
/// identity instead of re-deriving one from the pattern.
const LINKED_IDENTITY_KV_KEY: &str = "ada/linked_identity.v1";
/// KV key for the 32-byte link key shared between this device and its paired peer.
const DEVICE_LINK_KEY_KV: &str = "ada/device_link_key.v1";
/// KV key for the HTTP sync server URL of the linked device.
const LINKED_DEVICE_SYNC_URL_KV: &str = "ada/linked_device_sync_url.v1";
/// Magic prefix prepended to every sync push payload and bound as AEAD AAD (v2).
const SYNC_MAGIC_V2: &[u8] = b"ADASYN\x02";
/// KV key prefix for idempotency/replay protection markers (8B LE unix-sec timestamp).
const SYNC_SEEN_KV_PREFIX: &str = "ada/sync_seen/";
const SYNC_SEEN_RETENTION_SECS: i64 = 24 * 3600;

fn derive_sync_subkey(master: &[u8; 32], info: &[u8]) -> zeroize::Zeroizing<[u8; 32]> {
    let hk = hkdf::Hkdf::<sha2::Sha256>::new(None, master);
    let mut out = zeroize::Zeroizing::new([0u8; 32]);
    hk.expand(info, &mut *out)
        .expect("HKDF-SHA256 32B expand is infallible");
    out
}

fn ct_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let max_len = ab.len().max(bb.len());
    let mut diff = ab.len() ^ bb.len();
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= (x ^ y) as usize;
    }
    std::hint::black_box(diff) == 0
}

/// The main ADA Core instance
pub struct ADACore {
    /// B-2: `pub(crate)` — external callers must use accessor methods (peer_id(),
    /// display_name(), public_bundle()). Direct access to `signing_key` is
    /// intentionally restricted to crate-internal code.
    pub(crate) identity: Arc<Identity>,
    pub(crate) config: ADAConfig,

    // Subsystems
    sessions: Arc<SessionManager>,
    messages: Arc<MessageStore>,
    groups: Arc<GroupManager>,
    call_mgr: Arc<CallManager>,
    transfer_mgr: Arc<TransferManager>,
    id_store: Arc<IdentityStore>,
    bridges: Arc<RwLock<BridgeManager>>,
    prekeys: Arc<RwLock<PreKeyManager>>,

    /// Offline relay queue: stores sealed wire bytes when the peer is unreachable.
    /// On `PeerDiscovered`, pending messages are retried automatically.
    relay_mgr: Arc<RelayManager>,
    /// Delivery tokens per peer (base64 peer_id → [u8;32] token).
    /// The token is the privacy-preserving key for the relay offline queue.
    delivery_tokens: parking_lot::RwLock<std::collections::HashMap<String, [u8; 32]>>,
    /// Ephemeral per-contact X25519 IK aliases (ephemeral_pub → ConversationId).
    /// Used by incognito chats to prevent cross-contact session correlation.
    ephemeral_aliases: parking_lot::RwLock<std::collections::HashMap<[u8; 32], ConversationId>>,

    /// WebRTC UDP Proxies for routing calls through the ADA core network wrapper
    media_proxies: parking_lot::RwLock<
        std::collections::HashMap<PeerId, Arc<crate::media::webrtc_proxy::WebRtcProxy>>,
    >,
    /// Per-peer SDP ICE credentials cached so `WebRtcProxy` authenticates the local
    /// libwebrtc UDP socket via RFC 5389 STUN `MESSAGE-INTEGRITY`.
    media_ice_creds: parking_lot::RwLock<
        std::collections::HashMap<[u8; 32], crate::media::webrtc_proxy::IceCredentials>,
    >,

    /// Set of actively connected local Mesh peers
    active_mesh_peers: parking_lot::RwLock<std::collections::HashSet<PeerId>>,

    /// Ephemeral Direct P2P (Circuit B) session grants keyed by real peer id bytes.
    /// Never persisted: a restart always returns to relay-only.
    direct_p2p_grants: parking_lot::RwLock<std::collections::HashMap<[u8; 32], DirectP2pSessionGrant>>,

    /// Off-grid multi-radio mesh engine (BLE Coded PHY, Wi-Fi Aware NAN, 5G Sidelink).
    mesh_radio_router: Arc<crate::network::mesh_radio::MeshRadioRouter>,

    /// Group-call room registry keyed by shared room/session id.
    group_call_rooms_by_session:
        parking_lot::RwLock<std::collections::HashMap<[u8; 16], GroupCallRoomState>>,
    /// Reverse lookup from pairwise call-id to group room/session id.
    group_call_session_by_call: parking_lot::RwLock<std::collections::HashMap<CallId, [u8; 16]>>,

    /// iroh QUIC endpoint for all P2P communication — DMs, group fan-out,
    /// blob transfers.  Uses n0's public relay infrastructure on port 443
    /// (stealth HTTPS) with automatic hole-punching for direct P2P.
    iroh: RwLock<Option<Arc<IrohTransport>>>,
    /// Gossip overlay service for group messaging, key rotation, and call signaling.
    pub(crate) gossip: RwLock<Option<Arc<crate::network::gossip::AdaGossipService>>>,

    // Event channel to UI
    event_tx: mpsc::Sender<ADAEvent>,
    /// B-2: `pub(crate)` — external callers use `take_events()` instead of
    /// accessing the receiver directly to avoid breaking the single-consumer MPSC.
    pub(crate) event_rx: RwLock<Option<mpsc::Receiver<ADAEvent>>>,
    /// Internal TransferManager event receiver — consumed once in start() to
    /// bridge TransferEvent → ADAEvent::TransferEvent on the main channel.
    transfer_rx: RwLock<Option<mpsc::Receiver<crate::transfer::TransferEvent>>>,

    // Background tasks
    tasks: RwLock<Vec<JoinHandle<()>>>,

    /// Is the core running?
    running: Arc<std::sync::atomic::AtomicBool>,
    /// Relay-only routing policy.
    ///
    /// Public iroh 0.31 does not expose a stable, production-ready switch that
    /// lets ADA prove a live censorship-safe route on its own. When
    /// `relay_only` is enabled, ADA disables live outgoing iroh for unicast and
    /// allows only bridge, mailbox, or local offline-queue routes.
    ///
    /// Initialised from `config.network.relay_only`; toggled at runtime via
    /// `set_relay_only()`.
    relay_only: std::sync::atomic::AtomicBool,
    /// Runtime transport profile. Initialised from `config.network.connection_profile`
    /// and may be updated by mobile settings without rebuilding the core.
    connection_profile: parking_lot::RwLock<ConnectionProfile>,
    /// Last transport outcome exposed to bridge status / UI.
    last_transport_outcome: parking_lot::RwLock<Option<LastTransportOutcome>>,
    /// Peers currently considered online (have a cached iroh QUIC connection).
    /// Updated every maintenance cycle; changes emit PeerOnline/PeerOffline events.
    online_peers: parking_lot::RwLock<std::collections::HashSet<[u8; 32]>>,
    /// Every verified bridge manifest currently in force, keyed by the hex of the
    /// trusted Ed25519 publisher key that signed it.
    ///
    /// Manifests are *additive*, not winner-take-all: several independent operators
    /// may each publish their own signed manifest, and the runtime bridge set is the
    /// union of all of them. Keying by publisher is what makes that safe — refreshing
    /// (or retiring bridges in) one operator's manifest can only touch that operator's
    /// bridges, never bridges contributed by an independent operator.
    bridge_manifests:
        parking_lot::RwLock<std::collections::BTreeMap<String, AppliedBridgeManifest>>,
    /// Whether the background bridge listener currently has a live session.
    bridge_listener_connected: std::sync::atomic::AtomicBool,
    /// Last active bridge listener route.
    bridge_listener_route: parking_lot::RwLock<Option<String>>,
    /// Approximate queued mailbox depth reported by the bridge backend.
    bridge_mailbox_depth: std::sync::atomic::AtomicU32,
    /// High-water mark for bridge mailbox depth observed during runtime.
    bridge_mailbox_depth_high_watermark: std::sync::atomic::AtomicU32,
    /// Per-route transport outcome counters for operational telemetry.
    transport_route_totals: parking_lot::RwLock<std::collections::BTreeMap<String, u64>>,
    /// Total successful transport outcomes.
    transport_success_total: std::sync::atomic::AtomicU64,
    /// Total failed transport outcomes.
    transport_failure_total: std::sync::atomic::AtomicU64,
    /// Sum of observed transport latencies for average-latency telemetry.
    transport_latency_total_ms: std::sync::atomic::AtomicU64,
    /// Number of transport outcomes that carried a latency sample.
    transport_latency_samples: std::sync::atomic::AtomicU64,
    /// Start timestamp for the active recovery window (0 means healthy).
    connection_recovering_since_ms: std::sync::atomic::AtomicU64,
    /// Total accumulated connection recovery time in milliseconds.
    connection_recovery_total_ms: std::sync::atomic::AtomicU64,
    /// Number of completed recovery windows.
    connection_recovery_events_total: std::sync::atomic::AtomicU64,
    /// Number of detected route transitions between consecutive outcomes.
    connection_route_flaps_total: std::sync::atomic::AtomicU64,
    /// Cases where iroh looked available but bridge fallback was needed immediately.
    connection_false_online_detected_total: std::sync::atomic::AtomicU64,
    /// Last observed backlog size when starting fast-resync after reconnect.
    connection_resync_backlog_count: std::sync::atomic::AtomicU64,
    /// Current connection health state used by the self-healing supervisor.
    connection_health_state: std::sync::atomic::AtomicU8,
    /// Number of transitions in the connection health state machine.
    connection_state_transitions_total: std::sync::atomic::AtomicU64,
    /// Consecutive iroh delivery failures.  When this counter exceeds
    /// [IROH_CONSECUTIVE_FAIL_THRESHOLD] a `NetworkDisconnected` event is
    /// emitted so the UI can downgrade the connection indicator.  Resets on
    /// any successful iroh send.
    iroh_consecutive_failures: std::sync::atomic::AtomicU32,
    /// Atomic flag mirroring whether `self.iroh` contains `Some`.
    /// Used by FFI `get_bridge_status_json` to avoid async RwLock reads
    /// inside `block_on()`, which can return stale `false` when the tokio
    /// write happened on a different worker thread.
    iroh_started: std::sync::atomic::AtomicBool,
    /// Number of background iroh warmup tasks currently running.
    contact_warmup_inflight: Arc<std::sync::atomic::AtomicU32>,
    /// Last sync-request timestamp per peer (ms since epoch).
    sync_last_request_ms: parking_lot::RwLock<std::collections::HashMap<[u8; 32], u64>>,
    /// Optional sync cursor per peer for paginated backlog catch-up.
    sync_peer_cursor_before_ts:
        parking_lot::RwLock<std::collections::HashMap<[u8; 32], Option<u64>>>,
    /// Consecutive `has_more` sync rounds per peer (bounded by `SYNC_MAX_CONSECUTIVE_ROUNDS`).
    sync_peer_rounds: parking_lot::RwLock<std::collections::HashMap<[u8; 32], u32>>,
    /// Number of sync rounds initiated or responded to.
    sync_rounds_total: std::sync::atomic::AtomicU64,
    /// Number of missing messages applied from sync responses.
    sync_messages_applied_total: std::sync::atomic::AtomicU64,
    /// Number of sync messages skipped because they were already present.
    sync_duplicates_skipped_total: std::sync::atomic::AtomicU64,
    /// Timestamp (ms since epoch) of the last time the bridge-listener "connect
    /// skipped" message was logged.  Used to throttle the repeated log line that
    /// otherwise fires every 5 s when no bridge is reachable.
    bridge_skip_last_logged_ms: std::sync::atomic::AtomicU64,
    /// Is the app in the background (battery optimization mode)?
    is_background: std::sync::atomic::AtomicBool,

    // ── Call observability counters ────────────────────────────────────────
    /// Number of outgoing calls initiated (call_audio / call_video).
    calls_initiated_total: std::sync::atomic::AtomicU64,
    /// Number of incoming call invites successfully registered.
    calls_received_total: std::sync::atomic::AtomicU64,
    /// Number of calls that reached the Active (connected) state.
    calls_connected_total: std::sync::atomic::AtomicU64,
    /// Number of calls that ended normally (hangup or remote hangup).
    calls_ended_total: std::sync::atomic::AtomicU64,
    /// Number of calls that ended with an error / timeout.
    calls_failed_total: std::sync::atomic::AtomicU64,
    /// Number of ICE restart offers received.
    ice_restart_total: std::sync::atomic::AtomicU64,
    /// Number of call-signaling messages that exhausted all delivery retries.
    call_signaling_failures_total: std::sync::atomic::AtomicU64,
}

#[derive(Debug, Clone)]
struct LastTransportOutcome {
    message_id: [u8; 16],
    route: String,
    queue_depth: Option<u32>,
    latency_ms: Option<u64>,
    updated_at_ms: u64,
}

/// One verified bridge manifest in force.
#[derive(Clone, Debug)]
struct AppliedBridgeManifest {
    /// The signed document exactly as received. Kept verbatim because only the
    /// operator holds the signing key — the cache cannot be re-signed locally.
    signed: SignedBridgeManifest,
    payload: BridgeManifestPayload,
    /// Where it came from: a URL, `cache`, `fronted:<host>`, an import, …
    source: String,
    /// Unix milliseconds of the most recent successful application.
    applied_at_ms: u64,
}

/// On-disk shape of `bridge_manifest_cache.json`.
///
/// Current builds write an array with one signed document per publisher. Files
/// written by older builds contain a single object and are still accepted.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum CachedBridgeManifests {
    Many(Vec<SignedBridgeManifest>),
    One(SignedBridgeManifest),
}

/// Persisted trust-on-first-use record for one contact's X3DH identity key.
///
/// Stored under `contact.verification.<peer_b64>` in the encrypted KV. The record
/// is what turns "we saw a key once" into "we would notice if it changed".
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct ContactKeyRecord {
    /// The X3DH identity key currently in force, hex-encoded.
    ik_hex: String,
    /// Whether `ik_hex` was bound to the peer's Ed25519 identity by a valid
    /// signature when it was accepted.  `false` = TOFU only.
    ik_authenticated: bool,
    /// Unix milliseconds when this contact's key was first seen.
    first_seen_ms: u64,
    /// Unix milliseconds of the last out-of-band safety-number comparison.
    #[serde(default)]
    verified_at_ms: Option<u64>,
    /// The safety number the user compared at `verified_at_ms` (digits only).
    #[serde(default)]
    verified_safety_number: Option<String>,
    /// Legacy boolean kept ONLY for on-disk JSON compatibility. It is never read as
    /// a permission any more (`Verified` ≠ `Direct IP`); see `direct_p2p_policy`.
    #[serde(default)]
    pub direct_p2p_allowed: bool,
    /// Per-contact Direct P2P policy (Anti-Deanon IP Shield v2).
    /// Default `Never`: the contact never learns our IP.
    #[serde(default)]
    pub direct_p2p_policy: DirectP2pPolicy,
    /// A replacement bundle that arrived but has not been accepted by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<PublicBundle>,
}

impl ContactKeyRecord {
    fn new(bundle: &PublicBundle, ik_authenticated: bool) -> Self {
        Self {
            ik_hex: hex::encode(bundle.dh_public),
            ik_authenticated,
            first_seen_ms: unix_now_ms(),
            verified_at_ms: None,
            verified_safety_number: None,
            direct_p2p_allowed: false,
            direct_p2p_policy: DirectP2pPolicy::Never,
            pending: None,
        }
    }

    /// Policy actually in force: `AlwaysForMediaAndFiles` is only honoured while the
    /// contact is verified and no key change is pending.
    fn effective_direct_policy(&self) -> DirectP2pPolicy {
        match self.direct_p2p_policy {
            DirectP2pPolicy::AlwaysForMediaAndFiles
                if self.verified_at_ms.is_none() || self.pending.is_some() =>
            {
                DirectP2pPolicy::Never
            }
            DirectP2pPolicy::AskPerSession | DirectP2pPolicy::AlwaysForMediaAndFiles
                if self.pending.is_some() =>
            {
                DirectP2pPolicy::Never
            }
            other => other,
        }
    }
}

/// Per-contact Direct P2P (real-IP) policy.
///
/// Text DMs, protocol messages, gossip and background sync NEVER use direct paths
/// regardless of this policy — it only governs interactive calls and large files
/// through the lazily-created Circuit B.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectP2pPolicy {
    /// IP always hidden (default).
    #[default]
    Never,
    /// A temporary grant per call / file session, revoked when the session ends.
    AskPerSession,
    /// Automatic for calls and large files; only allowed for verified contacts.
    AlwaysForMediaAndFiles,
}

impl DirectP2pPolicy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::AskPerSession => "ask_per_session",
            Self::AlwaysForMediaAndFiles => "always_for_media_and_files",
        }
    }

    pub fn from_str_key(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "never" => Some(Self::Never),
            "ask_per_session" | "ask" => Some(Self::AskPerSession),
            "always_for_media_and_files" | "always" => Some(Self::AlwaysForMediaAndFiles),
            _ => None,
        }
    }
}

/// Maximum lifetime of one ephemeral Direct P2P grant.
const DIRECT_P2P_GRANT_TTL: std::time::Duration = std::time::Duration::from_secs(2 * 60 * 60);
/// KV key: JSON array of user/community custom DERP relay URLs.
const CUSTOM_RELAYS_KV: &str = "config/custom_relay_urls_json";
/// KV key: `"0"`/`"1"` — keep default n0 relays alongside the custom ones.
const USE_DEFAULT_RELAYS_KV: &str = "config/use_default_n0_relays";
/// Legacy single-relay key (pre Shield v2); migrated into `CUSTOM_RELAYS_KV`.
const LEGACY_RELAY_NODE_KV: &str = "config/relay_node_url";

/// Ephemeral, in-memory, per-peer Direct P2P session grant (never persisted).
#[derive(Clone, Debug)]
struct DirectP2pSessionGrant {
    session_id: [u8; 16],
    local_consented: bool,
    remote_consented: bool,
    remote_node_id: Option<[u8; 32]>,
    remote_relay_url: Option<String>,
    authorized: bool,
    expires_at: std::time::Instant,
}

impl DirectP2pSessionGrant {
    fn new() -> Self {
        let mut session_id = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut session_id);
        Self {
            session_id,
            local_consented: false,
            remote_consented: false,
            remote_node_id: None,
            remote_relay_url: None,
            authorized: false,
            expires_at: std::time::Instant::now() + DIRECT_P2P_GRANT_TTL,
        }
    }
}

/// Decide whether an ICE candidate line may cross the wire or be handed to WebRTC.
///
/// All media goes through the local authenticated Iroh proxy (`127.0.0.1`), so real
/// `host` / `srflx` / `prflx` / mDNS candidates are never needed — and each one would
/// leak an IP address. Only loopback and `typ relay` candidates are allowed.
fn ice_candidate_is_ip_safe(candidate: &str) -> bool {
    let tokens: Vec<&str> = candidate.split_whitespace().collect();
    // candidate:<foundation> <component> <proto> <priority> <ip> <port> typ <type> ...
    if tokens.len() < 8 || tokens[6] != "typ" {
        return false;
    }
    if tokens[7].eq_ignore_ascii_case("relay") {
        return true;
    }
    match tokens[4].trim_matches(|c| c == '[' || c == ']').parse::<std::net::IpAddr>() {
        Ok(ip) => ip.is_loopback(),
        Err(_) => false,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionHealthState {
    Healthy,
    Degraded,
    Recovering,
}

impl ConnectionHealthState {
    fn to_u8(self) -> u8 {
        match self {
            Self::Healthy => 0,
            Self::Degraded => 1,
            Self::Recovering => 2,
        }
    }

    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Degraded,
            2 => Self::Recovering,
            _ => Self::Healthy,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Recovering => "recovering",
        }
    }
}

#[derive(Debug, Clone)]
struct RuntimeCensorshipEvidence {
    iroh_ready: bool,
    online_iroh_peers: usize,
    relay_only: bool,
    bridge_listener_connected: bool,
    realtime_calls: bool,
    large_attachments: bool,
    last_successful_live_route: Option<String>,
}

fn reconcile_censorship_level(
    probe_level: crate::bridge::bridge::CensorshipLevel,
    evidence: &RuntimeCensorshipEvidence,
) -> crate::bridge::bridge::CensorshipLevel {
    use crate::bridge::bridge::CensorshipLevel;

    let iroh_live_working = evidence.iroh_ready
        && !evidence.relay_only
        && (evidence.online_iroh_peers > 0
            || matches!(
                evidence.last_successful_live_route.as_deref(),
                Some("iroh_live")
            ));

    // If the actual runtime proves that iroh is alive, peers are reachable,
    // and realtime calls + large attachments remain available, treat the
    // network as effectively uncensored for ADA's purposes. This avoids false
    // positives from a single failed CDN/IP probe on otherwise healthy networks.
    if iroh_live_working && evidence.realtime_calls && evidence.large_attachments {
        return CensorshipLevel::None;
    }

    // Partial runtime evidence should soften a raw Moderate/Heavy probe result.
    if iroh_live_working
        && (evidence.realtime_calls || evidence.large_attachments)
        && matches!(
            probe_level,
            CensorshipLevel::Moderate | CensorshipLevel::Heavy
        )
    {
        return CensorshipLevel::Light;
    }

    probe_level
}

/// Return current Unix timestamp in seconds (i64 for SQLite compatibility).
#[inline]
fn unix_now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[inline]
fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn paginate_sync_candidates(
    mut candidates: Vec<Message>,
    limit: usize,
) -> (Vec<Message>, bool, Option<u64>) {
    candidates.sort_by_key(|m| m.timestamp);

    let start = candidates.len().saturating_sub(limit);
    let has_more = start > 0;
    let page = candidates[start..].to_vec();
    let next_cursor_before_ts = if has_more {
        page.first().map(|m| m.timestamp)
    } else {
        None
    };
    (page, has_more, next_cursor_before_ts)
}

fn route_implies_iroh_peer_online(route: &TransportRoute) -> bool {
    matches!(route, TransportRoute::IrohLive)
}

impl ADACore {
    /// Create a new ADACore with a freshly generated identity
    pub async fn new(config: ADAConfig, display_name: &str) -> Result<Arc<Self>> {
        let identity = Arc::new(Identity::generate(display_name));
        Self::with_identity(config, identity).await
    }

    /// Create ADACore with an existing identity loaded from storage
    pub async fn load(config: ADAConfig, passphrase: &[u8]) -> Result<Arc<Self>> {
        let kv = Arc::new(KeyValueStore::open(&format!(
            "{}/keys.db",
            config.storage.data_dir
        ))?);
        let id_store = Arc::new(IdentityStore::new(kv));
        let identity = Arc::new(id_store.load_identity(passphrase)?);
        Self::with_identity(config, identity).await
    }

    /// Public version of `with_identity` used by FFI pattern-auth path.
    pub async fn with_identity_pub(
        config: ADAConfig,
        identity: Arc<Identity>,
    ) -> Result<Arc<Self>> {
        Self::with_identity(config, identity).await
    }

    async fn with_identity(config: ADAConfig, identity: Arc<Identity>) -> Result<Arc<Self>> {
        let kv = Arc::new(KeyValueStore::open(&format!(
            "{}/keys.db",
            config.storage.data_dir
        ))?);
        Self::with_identity_and_kv(config, identity, kv, None).await
    }

    /// Create ADACore from a visual pattern.
    ///
    /// Runs a single Argon2id pass to derive the identity **and** the 32-byte
    /// SQLCipher key, then opens the encrypted database before constructing
    /// the core.  When the `sqlcipher` feature is not enabled the db_key is
    /// derived but ignored and the database is opened unencrypted.
    pub async fn from_pattern(
        config: ADAConfig,
        pattern: &crate::pattern_auth::PatternKey,
        display_name: &str,
    ) -> Result<Arc<Self>> {
        // Stage 2.1: Enforce minimum 3 distinct colours on every new account registration.
        if crate::pattern_auth::is_new_registration_dir(&config.storage.data_dir) {
            pattern.validate_registration()?;
        }
        let keys = crate::pattern_auth::derive_all_from_pattern(
            pattern,
            display_name,
            &config.storage.data_dir,
        )?;
        let kv = Arc::new(KeyValueStore::open_encrypted(
            format!("{}/keys.db", config.storage.data_dir),
            &keys.db_key,
        )?);
        // If this account was created from a phone snapshot (`from_snapshot_with_pattern`),
        // the identity is stored in the encrypted KV rather than derived from the pattern.
        let identity = match kv.get_json::<crate::identity::IdentityExport>(LINKED_IDENTITY_KV_KEY) {
            Ok(Some(linked_export)) => {
                tracing::info!("[startup] from_pattern: using linked (snapshot) identity");
                Arc::new(Identity::import_secret(linked_export)?)
            }
            _ => Arc::new(keys.identity),
        };
        Self::with_identity_and_kv(config, identity, kv, Some(&keys.db_key)).await
    }

    /// Create a new [`ADACore`] from a phone snapshot, encrypted with a user pattern.
    ///
    /// - Derives the database key from `pattern` (same Argon2id as [`from_pattern`]).
    /// - Stores the snapshot identity in the encrypted KV so that subsequent
    ///   [`from_pattern`] logins use the snapshot peer-id, not the pattern-derived one.
    /// - Imports all contacts, ratchet sessions, and recent messages from the snapshot.
    pub async fn from_snapshot_with_pattern(
        config: ADAConfig,
        snapshot_json: &str,
        pattern: &crate::pattern_auth::PatternKey,
    ) -> Result<Arc<Self>> {
        // Stage 2.1: Enforce minimum 3 distinct colours when setting desktop pattern from snapshot.
        pattern.validate_registration()?;
        let snapshot: DeviceSnapshot =
            serde_json::from_str(snapshot_json).map_err(ADAError::Json)?;
        if snapshot.version != 1 {
            return Err(ADAError::Unknown(format!(
                "unsupported snapshot version: {}",
                snapshot.version
            )));
        }

        let display_name = snapshot.identity.display_name.clone();

        // Derive the same database encryption key as from_pattern would.
        let keys = crate::pattern_auth::derive_all_from_pattern(
            pattern,
            &display_name,
            &config.storage.data_dir,
        )?;
        let kv = Arc::new(KeyValueStore::open_encrypted(
            format!("{}/keys.db", config.storage.data_dir),
            &keys.db_key,
        )?);

        // Save the snapshot identity so that from_pattern re-uses it on future logins.
        kv.set_json(LINKED_IDENTITY_KV_KEY, &snapshot.identity)
            .map_err(|e| ADAError::Storage(format!("save linked identity: {e}")))?;

        // Persist the link key from the snapshot so that the desktop sync server
        // can authenticate incoming push messages from the phone.
        if let Some(link_key) = &snapshot.link_key {
            let _ = kv.set(DEVICE_LINK_KEY_KV, link_key.to_vec());
            tracing::info!("[snapshot] link_key stored for sync channel");
        }

        // Pre-populate storage BEFORE constructing the core, so that
        // with_identity_and_kv can reload everything on startup.
        {
            let id_store = crate::storage::IdentityStore::new(kv.clone());
            for bundle in &snapshot.peer_bundles {
                if let Err(e) = id_store.save_peer_bundle(bundle) {
                    tracing::warn!("[snapshot] failed to save bundle for {}: {e}", bundle.peer_id);
                }
            }
            for entry in &snapshot.ratchet_sessions {
                match PeerId::from_base64(&entry.peer_id_b64) {
                    Ok(peer_id) => {
                        match bincode::deserialize::<crate::crypto::ratchet::RatchetState>(
                            &entry.state_bytes,
                        ) {
                            Ok(state) => {
                                if let Err(e) = id_store.save_ratchet_state(&peer_id, &state) {
                                    tracing::warn!(
                                        "[snapshot] failed to save ratchet for {}: {e}",
                                        entry.peer_id_b64
                                    );
                                }
                            }
                            Err(e) => tracing::warn!(
                                "[snapshot] ratchet deserialize failed for {}: {e}",
                                entry.peer_id_b64
                            ),
                        }
                    }
                    Err(e) => tracing::warn!(
                        "[snapshot] invalid peer_id_b64 '{}': {e}",
                        entry.peer_id_b64
                    ),
                }
            }
            for msg in &snapshot.recent_messages {
                if let Err(e) = kv.upsert_chat_message(msg) {
                    tracing::warn!("[snapshot] failed to upsert message {}: {e}", msg.message_id);
                }
            }
        }

        let identity = Arc::new(Identity::import_secret(snapshot.identity)?);
        let peer_id = identity.peer_id.clone();
        let core =
            Self::with_identity_and_kv(config, identity, kv, Some(&keys.db_key)).await?;

        // Stage 2.4: Populate authoritative MessageStore (`messages.db`) from snapshot too.
        let names_by_peer: std::collections::HashMap<String, String> = snapshot
            .peer_bundles
            .iter()
            .map(|b| (b.peer_id.to_base64(), b.display_name.clone()))
            .collect();
        for msg in &snapshot.recent_messages {
            let name = names_by_peer
                .get(&msg.peer_id)
                .map(|s| s.as_str())
                .unwrap_or(&msg.peer_id);
            let _ = core
                .messages
                .upsert_synced_chat_message(msg, &core.identity.peer_id, name);
        }

        tracing::info!(
            "[snapshot] created desktop core from snapshot: peer_id={}",
            crate::logging::redact_id(&peer_id.to_base64())
        );
        Ok(core)
    }

    async fn with_identity_and_kv(
        config: ADAConfig,
        identity: Arc<Identity>,
        kv: Arc<KeyValueStore>,
        // R1: 32-byte key for messages.db SQLCipher encryption.
        // None for code paths without pattern-derived keys (legacy / test paths).
        msg_db_key: Option<&[u8; 32]>,
    ) -> Result<Arc<Self>> {
        let (event_tx, event_rx) = mpsc::channel(4096);
        let id_store = Arc::new(IdentityStore::new(kv.clone()));

        let sessions = Arc::new(SessionManager::new_with_storage(
            identity.clone(),
            id_store.clone(),
        ));
        // R1: Open messages.db with SQLCipher when a key is available.
        let messages = Arc::new(match msg_db_key {
            Some(key) => {
                MessageStore::open_encrypted(format!("{}/messages", config.storage.data_dir), key)?
            }
            None => MessageStore::open(format!("{}/messages", config.storage.data_dir))?,
        });

        // Restore known contacts into the in-memory conversation list and reload
        // persisted ratchet sessions so they survive process restarts.
        for bundle in id_store.list_peer_bundles() {
            let conv_id = crate::messaging::store::ConversationId::Direct(bundle.peer_id.clone());
            messages.upsert_conversation(&conv_id, &bundle.display_name);
            // Reload persisted ratchet state for this peer (if any).
            match id_store.load_ratchet_state(&bundle.peer_id) {
                Ok(Some(state)) => {
                    sessions.load_session(&bundle.peer_id, state);
                    tracing::debug!("[startup] restored ratchet session for {}", bundle.peer_id);
                }
                Ok(None) => {}
                Err(e) => {
                    tracing::warn!(
                        "[startup] could not load ratchet session for {}: {}",
                        bundle.peer_id,
                        e
                    );
                }
            }
        }

        // Also restore ratchet sessions for peers who sent us messages but whose
        // bundle was never saved (user never scanned their QR code). Without this,
        // replies to such peers fail after every restart with
        // "No session and no bundle for X3DH".
        {
            let bundle_peer_ids: std::collections::HashSet<String> = id_store
                .list_peer_bundles()
                .iter()
                .map(|b| b.peer_id.to_base64())
                .collect();
            for peer_b64 in id_store.list_ratchet_peer_ids() {
                if bundle_peer_ids.contains(&peer_b64) {
                    continue; // already loaded above
                }
                let peer = match crate::identity::PeerId::from_base64(&peer_b64) {
                    Ok(p) => p,
                    Err(_) => continue,
                };
                match id_store.load_ratchet_state(&peer) {
                    Ok(Some(state)) => {
                        sessions.load_session(&peer, state);
                        tracing::debug!(
                            "[startup] restored orphan ratchet session for {}",
                            peer_b64
                        );
                    }
                    Ok(None) | Err(_) => {}
                }
            }
        }

        let groups = Arc::new(GroupManager::new_with_storage(
            identity.clone(),
            id_store.clone(),
        ));

        let stun = config.network.stun_servers.clone();
        let turn = config
            .network
            .turn_servers
            .iter()
            .map(|t| crate::media::call::TurnServer {
                url: t.url.clone(),
                username: t.username.clone(),
                credential: t.credential.clone(),
            })
            .collect();
        let (call_mgr, _call_rx) = CallManager::new(stun, turn);

        let (transfer_mgr, transfer_rx) = TransferManager::new();

        let prekeys = Arc::new(RwLock::new(PreKeyManager::load_or_init(
            &identity,
            id_store.clone(),
        )?));

        let bridges = Arc::new(RwLock::new({
            let mut mgr = BridgeManager::new();
            mgr.set_local_peer_id(&identity.peer_id.0);
            for bridge in &config.bridge.bridges {
                let _ = mgr.add_bridge_line(bridge);
            }
            // Load builtin bootstrap bridges as a last-resort fallback.
            // These are compiled into the binary so the app has at least one
            // path to initial connectivity on first install under whitelist censorship,
            // before the signed manifest can be fetched.  Set priority=1 (lowest) so
            // operator-configured and manifest-resolved bridges always take precedence.
            if mgr.bridges().is_empty() {
                for &line in crate::config::BUILTIN_BOOTSTRAP_BRIDGES {
                    match crate::bridge::bridge::BridgeConfig::from_bridge_line(line) {
                        Ok(mut b) => {
                            b.priority = 1; // lowest — always prefer manifest/manual bridges
                            mgr.add_bridge(b);
                        }
                        Err(e) => tracing::debug!("[bootstrap] builtin bridge parse failed: {}", e),
                    }
                }
                if !crate::config::BUILTIN_BOOTSTRAP_BRIDGES.is_empty() {
                    tracing::info!(
                        "[bootstrap] {} builtin bridge(s) loaded as last-resort fallback",
                        crate::config::BUILTIN_BOOTSTRAP_BRIDGES.len()
                    );
                }
            }
            mgr
        }));

        let relay_only_init = config.network.relay_only;
        let connection_profile_init = config.network.connection_profile;
        let data_dir = config.storage.data_dir.clone();
        let local_peer_id = identity.peer_id.0;
        let known_mesh_peers: Vec<[u8; 32]> = id_store
            .list_peer_bundles()
            .into_iter()
            .map(|b| b.peer_id.0)
            .collect();
        let core = Arc::new(ADACore {
            identity,
            config,
            sessions,
            messages,
            groups,
            call_mgr: Arc::new(call_mgr),
            transfer_mgr: Arc::new(transfer_mgr),
            id_store,
            bridges,
            prekeys,
            relay_mgr: Arc::new(RelayManager::with_kv(
                kv.clone(),
                Some(std::path::PathBuf::from(format!(
                    "{}/offline_queue.bin",
                    data_dir
                ))),
            )),
            delivery_tokens: parking_lot::RwLock::new(std::collections::HashMap::new()),
            ephemeral_aliases: parking_lot::RwLock::new(std::collections::HashMap::new()),
            media_proxies: parking_lot::RwLock::new(std::collections::HashMap::new()),
            media_ice_creds: parking_lot::RwLock::new(std::collections::HashMap::new()),
            active_mesh_peers: parking_lot::RwLock::new(std::collections::HashSet::new()),
            direct_p2p_grants: parking_lot::RwLock::new(std::collections::HashMap::new()),
            mesh_radio_router: {
                let r = Arc::new(crate::network::mesh_radio::MeshRadioRouter::new(local_peer_id));
                r.set_persistent_store(kv);
                for peer_bytes in known_mesh_peers {
                    r.register_known_peer(peer_bytes);
                }
                r
            },
            group_call_rooms_by_session: parking_lot::RwLock::new(std::collections::HashMap::new()),
            group_call_session_by_call: parking_lot::RwLock::new(std::collections::HashMap::new()),
            iroh: RwLock::new(None),
            gossip: RwLock::new(None),
            event_tx,
            event_rx: RwLock::new(Some(event_rx)),
            transfer_rx: RwLock::new(Some(transfer_rx)),
            tasks: RwLock::new(Vec::new()),
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            relay_only: std::sync::atomic::AtomicBool::new(relay_only_init),
            connection_profile: parking_lot::RwLock::new(connection_profile_init),
            last_transport_outcome: parking_lot::RwLock::new(None),
            online_peers: parking_lot::RwLock::new(std::collections::HashSet::new()),
            bridge_manifests: parking_lot::RwLock::new(std::collections::BTreeMap::new()),
            bridge_listener_connected: std::sync::atomic::AtomicBool::new(false),
            bridge_listener_route: parking_lot::RwLock::new(None),
            bridge_mailbox_depth: std::sync::atomic::AtomicU32::new(0),
            bridge_mailbox_depth_high_watermark: std::sync::atomic::AtomicU32::new(0),
            transport_route_totals: parking_lot::RwLock::new(std::collections::BTreeMap::new()),
            transport_success_total: std::sync::atomic::AtomicU64::new(0),
            transport_failure_total: std::sync::atomic::AtomicU64::new(0),
            transport_latency_total_ms: std::sync::atomic::AtomicU64::new(0),
            transport_latency_samples: std::sync::atomic::AtomicU64::new(0),
            connection_recovering_since_ms: std::sync::atomic::AtomicU64::new(0),
            connection_recovery_total_ms: std::sync::atomic::AtomicU64::new(0),
            connection_recovery_events_total: std::sync::atomic::AtomicU64::new(0),
            connection_route_flaps_total: std::sync::atomic::AtomicU64::new(0),
            connection_false_online_detected_total: std::sync::atomic::AtomicU64::new(0),
            connection_resync_backlog_count: std::sync::atomic::AtomicU64::new(0),
            connection_health_state: std::sync::atomic::AtomicU8::new(
                ConnectionHealthState::Healthy.to_u8(),
            ),
            connection_state_transitions_total: std::sync::atomic::AtomicU64::new(0),
            iroh_consecutive_failures: std::sync::atomic::AtomicU32::new(0),
            iroh_started: std::sync::atomic::AtomicBool::new(false),
            contact_warmup_inflight: Arc::new(std::sync::atomic::AtomicU32::new(0)),
            sync_last_request_ms: parking_lot::RwLock::new(std::collections::HashMap::new()),
            sync_peer_cursor_before_ts: parking_lot::RwLock::new(std::collections::HashMap::new()),
            sync_peer_rounds: parking_lot::RwLock::new(std::collections::HashMap::new()),
            sync_rounds_total: std::sync::atomic::AtomicU64::new(0),
            sync_messages_applied_total: std::sync::atomic::AtomicU64::new(0),
            sync_duplicates_skipped_total: std::sync::atomic::AtomicU64::new(0),
            bridge_skip_last_logged_ms: std::sync::atomic::AtomicU64::new(0),
            is_background: std::sync::atomic::AtomicBool::new(false),
            calls_initiated_total: std::sync::atomic::AtomicU64::new(0),
            calls_received_total: std::sync::atomic::AtomicU64::new(0),
            calls_connected_total: std::sync::atomic::AtomicU64::new(0),
            calls_ended_total: std::sync::atomic::AtomicU64::new(0),
            calls_failed_total: std::sync::atomic::AtomicU64::new(0),
            ice_restart_total: std::sync::atomic::AtomicU64::new(0),
            call_signaling_failures_total: std::sync::atomic::AtomicU64::new(0),
        });

        // ── Restore incognito ephemeral aliases from KV ─────────────────────
        // On restart the in-memory ephemeral_aliases map is empty.  Without this
        // repopulation, incoming messages targeting an incognito IK fail to
        // decrypt because the override lookup in receive_encrypted_wire() misses.
        {
            let ik_keys = core.id_store.kv().keys_with_prefix("incognito/ik/");
            for kv_key in &ik_keys {
                // kv_key = "incognito/ik/<peer_b64>"
                let peer_b64 = match kv_key.strip_prefix("incognito/ik/") {
                    Some(s) => s,
                    None => continue,
                };
                let peer = match crate::identity::PeerId::from_base64(peer_b64) {
                    Ok(p) => p,
                    Err(_) => continue,
                };
                let bytes = match core.id_store.kv().get(kv_key) {
                    Some(b) => b,
                    None => continue,
                };
                let arr: [u8; 32] = match bytes.try_into() {
                    Ok(a) => a,
                    Err(_) => continue,
                };
                let eph_key = EphemeralContactKey::from_secret_bytes(arr);
                core.ephemeral_aliases
                    .write()
                    .insert(eph_key.public, ConversationId::Direct(peer));
            }
            if !ik_keys.is_empty() {
                tracing::debug!("[startup] restored {} incognito alias(es)", ik_keys.len());
            }
        }

        // ── Restore delivery tokens from KV ───────────────────────────────────
        // On restart, offline queues were loaded from disk, but we need
        // the delivery_tokens map to be memory-ready for the background
        // maintenance tasks to be able to iterate over and retry them.
        {
            let token_keys = core.id_store.kv().keys_with_prefix("relay/token/");
            for kv_key in &token_keys {
                let peer_b64 = match kv_key.strip_prefix("relay/token/") {
                    Some(s) => s,
                    None => continue,
                };
                let bytes = match core.id_store.kv().get(kv_key) {
                    Some(b) => b,
                    None => continue,
                };
                if let Ok(arr) = bytes.try_into() as std::result::Result<[u8; 32], _> {
                    core.delivery_tokens
                        .write()
                        .insert(peer_b64.to_string(), arr);
                }
            }
            if !token_keys.is_empty() {
                tracing::debug!("[startup] restored {} delivery token(s)", token_keys.len());
            }
        }

        let _ = core.restore_cached_bridge_manifest().await;

        // Adopt pins for contacts saved before key pinning existed, and warn about
        // stored bundles that no longer match their pin.
        core.audit_contact_key_pins();

        Ok(core)
    }

    /// Start the ADA Core (begins networking, background tasks)
    async fn start_iroh_endpoint(self: &Arc<Self>, secret_key: &iroh::SecretKey) -> Result<()> {
        if self.iroh.read().await.is_some() {
            tracing::debug!(
                "[startup] start_iroh_endpoint: transport already initialized for peer_id={}",
                self.identity.peer_id
            );
            return Ok(());
        }

        let start_started_at = std::time::Instant::now();
        let known_contacts = self.id_store.list_peer_bundles();
        tracing::info!(
            "[startup] start_iroh_endpoint: begin peer_id={} mdns={} known_contacts={}",
            self.identity.peer_id,
            self.config.network.mdns,
            known_contacts.len()
        );
        // Anti-Deanon IP Shield v2: Circuit A is relay-only (no IP sockets, no mDNS,
        // no direct paths). User/community DERP relays come from config + KV.
        let custom_relays = self.load_custom_relay_urls();
        let use_default_n0 = self.load_use_default_n0_relays();
        let global_relay_only = self.relay_only_enabled();
        let (transport, mut iroh_rx) = IrohTransport::start_with_options(
            secret_key.clone(),
            crate::network::iroh_transport::IrohStartOptions {
                enable_mdns: false,
                custom_relay_urls: custom_relays.clone(),
                use_default_n0_relays: use_default_n0,
                relay_only_circuit_a: true,
                global_relay_only,
            },
        )
        .await?;
        tracing::info!(
            "[startup] start_iroh_endpoint: transport ready for peer_id={} in {:?} custom_relays={} default_n0={}",
            self.identity.peer_id,
            start_started_at.elapsed(),
            custom_relays.len(),
            use_default_n0
        );
        for bundle in known_contacts {
            // Note: no peer is ever pre-authorised for direct IP paths at startup;
            // Direct P2P exists only as an ephemeral, mutually consented session grant.
            if let Some(relay_url) = bundle.relay_url.as_deref() {
                if let Err(error) = transport.add_peer_relay(&bundle.peer_id.0, relay_url) {
                    tracing::debug!(
                        "saved relay hint ignored for {}: {}",
                        bundle.peer_id,
                        error
                    );
                }
            }
        }
        let transport_arc = Arc::new(transport);
        *self.iroh.write().await = Some(transport_arc.clone());
        self.iroh_started
            .store(true, std::sync::atomic::Ordering::Release);

        let (gossip_tx, mut gossip_rx) = mpsc::channel(256);
        let gossip_service = Arc::new(crate::network::gossip::AdaGossipService::new(
            transport_arc.gossip.clone(),
            self.identity.clone(),
            gossip_tx,
        ));
        {
            let groups_for_validator = self.groups.clone();
            gossip_service.set_membership_validator(Arc::new(move |gid, sender| {
                groups_for_validator.is_member(gid, &PeerId(*sender))
            }));
        }
        *self.gossip.write().await = Some(gossip_service.clone());

        let weak_gossip = Arc::downgrade(self);
        let gossip_task = tokio::spawn(async move {
            while let Some(envelope) = gossip_rx.recv().await {
                if let Some(core) = weak_gossip.upgrade() {
                    core.handle_gossip_envelope(envelope).await;
                } else {
                    break;
                }
            }
        });
        self.tasks.write().await.push(gossip_task);

        for group in self.groups.list_groups() {
            let _ = self.ensure_group_gossip_subscribed(group.id).await;
        }

        let weak = Arc::downgrade(self);
        let iroh_task = tokio::spawn(async move {
            while let Some(msg) = iroh_rx.recv().await {
                if let Some(core) = weak.upgrade() {
                    core.handle_iroh_message(msg).await;
                } else {
                    break;
                }
            }
        });
        self.tasks.write().await.push(iroh_task);
        self.iroh_consecutive_failures
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let _ = self.event_tx.send(ADAEvent::NetworkConnected).await;
        Ok(())
    }

    /// Notify the core that the device network has been restored.
    ///
    /// Call this from the Android `onAvailable` network callback (or equivalent
    /// on other platforms) immediately when connectivity is re-established.
    ///
    /// Effect:
    /// - Clears stale QUIC connection cache (all paths are invalid after Doze/airplane-mode).
    /// - Forces iroh to re-probe interfaces and triggers an immediate pkarr republish,
    ///   bypassing the exponential backoff that would otherwise delay peer discovery
    ///   by up to 30+ seconds after each network-restore event.
    /// - Resets the iroh consecutive-failure counter.
    pub async fn notify_network_available(self: &Arc<Self>) {
        if let Some(iroh) = self.iroh.read().await.as_ref() {
            iroh.notify_network_available().await;
        }
        self.iroh_consecutive_failures
            .store(0, std::sync::atomic::Ordering::Relaxed);
        self.bridges.write().await.invalidate_health_cache();
        // Kick the bridge listener retry cycle immediately instead of waiting for its timer.
        self.mark_connection_recovering();
    }

    /// Notify the core that the current network interface has been lost
    /// (e.g. WiFi dropped before LTE takes over).
    ///
    /// Clears stale QUIC connections so the next send attempt doesn't try to
    /// reuse a path that no longer exists.  `notify_network_available` must be
    /// called when the new interface is ready.
    pub async fn notify_network_lost(self: &Arc<Self>) {
        if let Some(iroh) = self.iroh.read().await.as_ref() {
            iroh.notify_network_lost().await;
        }
    }

    pub async fn start(self: &Arc<Self>) -> Result<()> {
        let start_started_at = std::time::Instant::now();
        let manifest_urls = self.manifest_fetch_urls();
        tracing::info!(
            "[startup] ADACore::start begin peer_id={} profile={} relay_only={} manifest_urls={} data_dir={}",
            self.identity.peer_id,
            self.connection_profile().as_str(),
            self.relay_only_enabled(),
            manifest_urls.len(),
            self.config.storage.data_dir
        );
        self.running
            .store(true, std::sync::atomic::Ordering::SeqCst);

        // ── Start iroh QUIC endpoint (best-effort) ─────────────────────────
        // If the live transport cannot bind immediately, keep the core alive so
        // bridge/mailbox delivery and the offline queue still work, then retry
        // iroh startup in the background until it recovers.
        let secret_key = self.identity.iroh_secret_key();
        let iroh_start_started_at = std::time::Instant::now();
        match self.start_iroh_endpoint(&secret_key).await {
            Ok(()) => {
                tracing::info!(
                    "[startup] ADACore::start: start_iroh_endpoint returned in {:?}",
                    iroh_start_started_at.elapsed()
                );
            }
            Err(error) => {
                tracing::warn!(
                    "iroh endpoint startup deferred after {:?}: {} — bridge/mailbox/offline delivery remain active",
                    iroh_start_started_at.elapsed(),
                    error
                );
                let _ = self.event_tx.send(ADAEvent::NetworkDisconnected).await;

                let weak = Arc::downgrade(self);
                let retry_secret_key = secret_key.clone();
                tracing::info!(
                    "[startup] ADACore::start: scheduling iroh retry loop every {}s for peer_id={}",
                    IROH_START_RETRY_SECS,
                    self.identity.peer_id
                );
                let iroh_retry = tokio::spawn(async move {
                    let retry_delay = tokio::time::Duration::from_secs(IROH_START_RETRY_SECS);
                    let mut attempt = 0u32;

                    loop {
                        tokio::time::sleep(retry_delay).await;
                        attempt = attempt.saturating_add(1);

                        let Some(core) = weak.upgrade() else {
                            tracing::debug!("[startup] iroh retry loop exiting: core dropped");
                            break;
                        };
                        if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                            tracing::debug!(
                                "[startup] iroh retry loop exiting for peer_id={}: core stopped",
                                core.identity.peer_id
                            );
                            break;
                        }
                        if core.iroh.read().await.is_some() {
                            tracing::debug!(
                                "[startup] iroh retry loop exiting for peer_id={}: endpoint already available",
                                core.identity.peer_id
                            );
                            break;
                        }

                        tracing::debug!(
                            "[startup] iroh retry attempt {} begin for peer_id={}",
                            attempt,
                            core.identity.peer_id
                        );
                        match core.start_iroh_endpoint(&retry_secret_key).await {
                            Ok(()) => {
                                tracing::info!(
                                    "iroh endpoint recovered after {} retry attempt(s)",
                                    attempt
                                );
                                core.retry_queued_offline_messages().await;
                                core.update_peer_presence().await;
                                break;
                            }
                            Err(error) => {
                                if attempt == 1 || attempt % 6 == 0 {
                                    tracing::warn!("iroh endpoint retry {} failed: {}", attempt, error);
                                } else {
                                    tracing::debug!(
                                        "iroh endpoint retry {} failed: {}",
                                        attempt,
                                        error
                                    );
                                }
                            }
                        }
                    }
                });
                self.tasks.write().await.push(iroh_retry);
            }
        }

        if !manifest_urls.is_empty() {
            tracing::info!(
                "[startup] ADACore::start: scheduling manifest bootstrap for {} URL(s)",
                manifest_urls.len()
            );
            let weak = Arc::downgrade(self);
            let manifest_bootstrap = tokio::spawn(async move {
                // BUG-3 fix: retry manifest fetch with exponential backoff.
                // In whitelist-based censorship the manifest URL may only become
                // reachable once a bridge is up, or after a short network warm-up.
                // Delays: 0 s (immediate), 15 s, 30 s, 60 s, 120 s.
                let delays_secs: &[u64] = &[0, 15, 30, 60, 120];
                for (attempt, &delay) in delays_secs.iter().enumerate() {
                    let Some(core) = weak.upgrade() else {
                        break;
                    };
                    if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    // A verified manifest (normally restored from the cache) already
                    // makes the bridge set usable, so retries beyond the first attempt
                    // are pointless. The first attempt still runs against a warm cache:
                    // `fetch_bridge_manifest()` merges every operator it can reach, and
                    // that is how manifests from *other* operators get discovered.
                    let manifests_in_force = { core.bridge_manifests.read().len() };
                    if attempt > 0 && manifests_in_force > 0 {
                        tracing::debug!(
                            "[manifest] bootstrap: {} manifest(s) already in force, skipping retry",
                            manifests_in_force
                        );
                        break;
                    }

                    if delay > 0 {
                        tokio::time::sleep(tokio::time::Duration::from_secs(delay)).await;
                    }
                    tracing::debug!(
                        "[startup] manifest bootstrap attempt {} begin for peer_id={} after {}s delay",
                        attempt + 1,
                        core.identity.peer_id,
                        delay
                    );
                    match core.fetch_bridge_manifest().await {
                        Ok(()) => {
                            tracing::info!(
                                "[manifest] bootstrap succeeded on attempt {}",
                                attempt + 1
                            );
                            break;
                        }
                        Err(error) => {
                            if attempt + 1 < delays_secs.len() {
                                tracing::warn!(
                                    "[manifest] bootstrap attempt {} failed (retry in {} s): {}",
                                    attempt + 1,
                                    delays_secs[attempt + 1],
                                    error
                                );
                            } else {
                                tracing::warn!(
                                    "[manifest] bootstrap failed after {} attempts: {}",
                                    attempt + 1,
                                    error
                                );
                            }
                        }
                    }
                }
            });
            self.tasks.write().await.push(manifest_bootstrap);
        }

        tracing::info!(
            "[startup] ADACore::start: scheduling bridge listener reconnect_secs={} idle_ping_secs={}",
            self.config.bridge.reconnect_secs.max(1),
            self.config.bridge.idle_ping_secs.max(5)
        );
        let weak = Arc::downgrade(self);
        let bridge_listener = tokio::spawn(async move {
            let mut cycle = 0u64;
            loop {
                cycle = cycle.saturating_add(1);
                let Some(core) = weak.upgrade() else {
                    tracing::debug!("[startup] bridge listener loop exiting: core dropped");
                    break;
                };
                if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                    tracing::debug!(
                        "[startup] bridge listener loop exiting for peer_id={}: core stopped",
                        core.identity.peer_id
                    );
                    break;
                }

                let reconnect_delay =
                    tokio::time::Duration::from_secs(core.config.bridge.reconnect_secs.max(1));
                tracing::debug!(
                    "[startup] bridge listener cycle {}: connect begin for peer_id={} profile={} relay_only={}",
                    cycle,
                    core.identity.peer_id,
                    core.connection_profile().as_str(),
                    core.relay_only_enabled()
                );
                let connect_result = core
                    .bridges
                    .write()
                    .await
                    .connect_via_best_transport()
                    .await;
                let mut connected = match connect_result {
                    Ok(connected) => connected,
                    Err(error) => {
                        core.bridge_listener_connected
                            .store(false, std::sync::atomic::Ordering::Release);
                        core.mark_connection_degraded();
                        // Throttle: log only once per 60 s to avoid flooding logcat
                        // with "bridge listener connect skipped" at 5-second intervals.
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_millis() as u64;
                        let last = core
                            .bridge_skip_last_logged_ms
                            .load(std::sync::atomic::Ordering::Relaxed);
                        if now_ms.saturating_sub(last) >= 60_000 {
                            core.bridge_skip_last_logged_ms
                                .store(now_ms, std::sync::atomic::Ordering::Relaxed);
                            tracing::debug!("bridge listener connect skipped: {}", error);
                        }
                        tokio::time::sleep(reconnect_delay).await;
                        continue;
                    }
                };
                let wire_format = connected.bridge.wire_format;

                let register_auth = fresh_bridge_auth();
                let register_signature =
                    match register_challenge(&core.identity.peer_id.0, &register_auth) {
                        Ok(challenge) => core.identity.sign(&challenge),
                        Err(error) => {
                            core.bridge_listener_connected
                                .store(false, std::sync::atomic::Ordering::Release);
                            core.mark_connection_degraded();
                            tracing::warn!("bridge listener auth build failed: {}", error);
                            tokio::time::sleep(reconnect_delay).await;
                            continue;
                        }
                    };
                if let Err(error) = send_frame(
                    &mut connected.connection,
                    &BridgeFrame::Register {
                        peer_id: core.identity.peer_id.0,
                        signature: register_signature,
                        listen_for_mailbox: true,
                        auth: register_auth,
                    },
                    wire_format,
                )
                .await
                {
                    core.bridge_listener_connected
                        .store(false, std::sync::atomic::Ordering::Release);
                    core.mark_connection_degraded();
                    tracing::warn!("bridge listener register send failed: {}", error);
                    tokio::time::sleep(reconnect_delay).await;
                    continue;
                }

                match recv_frame(&mut connected.connection, wire_format).await {
                    Ok(BridgeFrame::RegisterOk {
                        bridge_fingerprint,
                        queued_count,
                        bridge_signature,
                    }) => {
                        if let Err(error) = verify_bridge_identity(
                            &connected.bridge.fingerprint,
                            &bridge_fingerprint,
                            &register_auth,
                            bridge_signature.as_deref(),
                        ) {
                            core.bridge_listener_connected
                                .store(false, std::sync::atomic::Ordering::Release);
                            core.mark_connection_degraded();
                            tracing::warn!("bridge listener fingerprint mismatch: {}", error);
                            tokio::time::sleep(reconnect_delay).await;
                            continue;
                        }
                        core.bridge_listener_connected
                            .store(true, std::sync::atomic::Ordering::Release);
                        core.mark_connection_recovering();
                        core.set_bridge_mailbox_depth(queued_count);
                        tracing::info!(
                            "[startup] bridge listener cycle {}: register ok for peer_id={} queued_count={}",
                            cycle,
                            core.identity.peer_id,
                            queued_count
                        );
                        *core.bridge_listener_route.write() = Some(
                            route_from_bridge_protocol(&connected.bridge.protocol, true)
                                .as_str()
                                .to_string(),
                        );

                        let resync_backlog = core.estimate_offline_backlog_count();
                        core.connection_resync_backlog_count
                            .store(resync_backlog, std::sync::atomic::Ordering::Release);
                        if resync_backlog == 0 {
                            core.mark_connection_recovered();
                        }
                        let weak_fast_resync = Arc::downgrade(&core);
                        spawn_background_task("bridge-fast-resync", async move {
                            let Some(core) = weak_fast_resync.upgrade() else {
                                return;
                            };
                            if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                                return;
                            }
                            core.retry_queued_offline_messages().await;
                            core.update_peer_presence().await;
                            core.mark_connection_recovered();
                        });
                    }
                    Ok(BridgeFrame::Error { message }) => {
                        core.bridge_listener_connected
                            .store(false, std::sync::atomic::Ordering::Release);
                        core.mark_connection_degraded();
                        tracing::warn!("bridge listener rejected: {}", message);
                        tokio::time::sleep(reconnect_delay).await;
                        continue;
                    }
                    Ok(other) => {
                        core.bridge_listener_connected
                            .store(false, std::sync::atomic::Ordering::Release);
                        core.mark_connection_degraded();
                        tracing::warn!("bridge listener unexpected register frame: {:?}", other);
                        tokio::time::sleep(reconnect_delay).await;
                        continue;
                    }
                    Err(error) => {
                        core.bridge_listener_connected
                            .store(false, std::sync::atomic::Ordering::Release);
                        core.mark_connection_degraded();
                        tracing::warn!("bridge listener register failed: {}", error);
                        tokio::time::sleep(reconnect_delay).await;
                        continue;
                    }
                }

                tracing::debug!(
                    "[startup] bridge listener cycle {}: entering receive loop for peer_id={}",
                    cycle,
                    core.identity.peer_id
                );
                let idle_ping =
                    tokio::time::Duration::from_secs(core.config.bridge.idle_ping_secs.max(5));
                loop {
                    if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }

                    match tokio::time::timeout(
                        idle_ping,
                        recv_frame(&mut connected.connection, wire_format),
                    )
                    .await
                    {
                        Ok(Ok(BridgeFrame::Deliver { envelope })) => {
                            if envelope.recipient != core.identity.peer_id.0 {
                                continue;
                            }
                            match core.handle_bridge_delivery(envelope.clone()).await {
                                Ok(()) => {
                                    let _ = send_frame(
                                        &mut connected.connection,
                                        &BridgeFrame::Ack {
                                            message_ids: vec![envelope.message_id],
                                        },
                                        wire_format,
                                    )
                                    .await;
                                }
                                Err(error) => {
                                    tracing::warn!("bridge delivery handling failed: {}", error);
                                }
                            }
                        }
                        Ok(Ok(BridgeFrame::Ping)) => {
                            let _ = send_frame(
                                &mut connected.connection,
                                &BridgeFrame::Pong,
                                wire_format,
                            )
                            .await;
                        }
                        Ok(Ok(BridgeFrame::Pong)) => {}
                        Ok(Ok(BridgeFrame::Error { message })) => {
                            tracing::warn!("bridge listener server error: {}", message);
                            break;
                        }
                        Ok(Ok(_)) => {}
                        Ok(Err(error)) => {
                            tracing::warn!("bridge listener frame error: {}", error);
                            break;
                        }
                        Err(_) => {
                            if let Err(error) = send_frame(
                                &mut connected.connection,
                                &BridgeFrame::Ping,
                                wire_format,
                            )
                            .await
                            {
                                tracing::warn!("bridge listener keepalive failed: {}", error);
                                break;
                            }
                        }
                    }
                }

                core.bridge_listener_connected
                    .store(false, std::sync::atomic::Ordering::Release);
                core.mark_connection_degraded();
                tracing::debug!(
                    "[startup] bridge listener cycle {}: disconnected for peer_id={}, retry in {:?}",
                    cycle,
                    core.identity.peer_id,
                    reconnect_delay
                );
                tokio::time::sleep(reconnect_delay).await;
            }
        });
        self.tasks.write().await.push(bridge_listener);

        // ── HTTP mailbox pull task ────────────────────────────────────────
        // Only active in relay-only / strict profiles. Normal networks keep
        // relying on iroh or the live bridge listener, avoiding extra battery
        // and bridge load.
        let weak = Arc::downgrade(self);
        let mailbox_pull = tokio::spawn(async move {
            loop {
                let Some(core) = weak.upgrade() else {
                    break;
                };
                if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }

                let sleep_for = core
                    .mailbox_poll_interval()
                    .unwrap_or_else(|| tokio::time::Duration::from_secs(60));
                if core.mailbox_poll_interval().is_some() {
                    match core.poll_http_mailbox_once().await {
                        Ok(handled) if handled > 0 => {
                            tracing::info!("http mailbox pull handled {} envelope(s)", handled);
                        }
                        Ok(_) => {}
                        Err(error) => tracing::debug!("http mailbox pull skipped: {}", error),
                    }
                }
                tokio::time::sleep(sleep_for).await;
            }
        });
        self.tasks.write().await.push(mailbox_pull);

        // ── Maintenance task ───────────────────────────────────────────────
        let weak = Arc::downgrade(self);
        let maintenance = tokio::spawn(async move {
            let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60));
            loop {
                interval.tick().await;
                if let Some(core) = weak.upgrade() {
                    if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    core.run_maintenance().await;
                } else {
                    break;
                }
            }
        });
        self.tasks.write().await.push(maintenance);

        // ── Early-retry task: retry offline queue at 5 s, 10 s, 20 s post-start ─
        // iroh QUIC handshake and relay discovery need a few seconds to settle.
        // Messages queued during the first few seconds are retried here without
        // waiting for the 60 s maintenance cycle.
        let weak = Arc::downgrade(self);
        let early_retry = tokio::spawn(async move {
            for delay_secs in [5u64, 10, 20] {
                tokio::time::sleep(tokio::time::Duration::from_secs(delay_secs)).await;
                if let Some(core) = weak.upgrade() {
                    if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    core.retry_queued_offline_messages().await;
                } else {
                    break;
                }
            }
        });
        self.tasks.write().await.push(early_retry);

        // ── Transfer event bridge (forwards TransferManager events → ADAEvent) ────
        if let Some(mut transfer_rx) = self.transfer_rx.write().await.take() {
            let event_tx = self.event_tx.clone();
            let running = Arc::clone(&self.running);
            let bridge = tokio::spawn(async move {
                while let Some(te) = transfer_rx.recv().await {
                    if !running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    let _ = event_tx.send(ADAEvent::TransferEvent(te)).await;
                }
            });
            self.tasks.write().await.push(bridge);
        }

        // ── File transfer chunk pump (every 5 ms) ─────────────────────────
        let weak = Arc::downgrade(self);
        let chunk_pump = tokio::spawn(async move {
            let mut interval = tokio::time::interval(tokio::time::Duration::from_millis(5));
            // BUG-010 fix: Skip missed ticks (e.g. after Doze) instead of bursting
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Some(core) = weak.upgrade() {
                    if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    core.tick_transfers().await;
                } else {
                    break;
                }
            }
        });
        self.tasks.write().await.push(chunk_pump);

        // ── Call timeout watchdog (every 5 s) ──────────────────────────────
        // Ringing calls are auto-ended after RING_TIMEOUT_SECS (45 s) and
        // connecting calls after RING_TIMEOUT + ICE_TIMEOUT.  The maintenance
        // cycle (60 s) is too coarse for this — a dedicated timer ensures
        // prompt cleanup.
        let weak = Arc::downgrade(self);
        let call_timeout_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(5));
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Some(core) = weak.upgrade() {
                    if !core.running.load(std::sync::atomic::Ordering::SeqCst) {
                        break;
                    }
                    core.process_call_timeouts().await;
                } else {
                    break;
                }
            }
        });
        self.tasks.write().await.push(call_timeout_task);

        let task_count = self.tasks.read().await.len();
        tracing::info!(
            "[startup] ADACore::start returned peer_id={} tasks={} elapsed={:?}",
            self.identity.peer_id,
            task_count,
            start_started_at.elapsed()
        );
        tracing::info!("ADA Core started. Peer ID: {}", self.identity.peer_id);

        Ok(())
    }

    /// Pump outbound chunk queue: for every waiting outbound transfer, send the next
    /// unacknowledged chunk to the peer as a `FileChunk` wire message.
    async fn pump_outbound_chunks(self: &Arc<Self>) {
        let transfer_ids = {
            let outbound = self.transfer_mgr.active_transfers_info().await;
            outbound
                .into_iter()
                .filter(|(_, _, is_out)| *is_out)
                .map(|(meta, _, _)| (meta.id, meta.peer.clone()))
                .collect::<Vec<_>>()
        };

        for (tid, peer) in transfer_ids {
            let Ok(Some(chunk)) = self.transfer_mgr.next_outbound_chunk(&tid).await else {
                continue;
            };
            let Ok(data_bytes) = bincode::serialize(&chunk.data) else {
                continue;
            };

            let kind = MessageKind::FileChunk {
                transfer_id: tid,
                index: chunk.index,
                total: chunk.total,
                data: data_bytes,
                chunk_checksum: chunk.chunk_checksum,
            };
            let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);
            if let Ok((peer_id, wire_bytes, _)) = self.prepare_message(msg).await {
                if let Ok(outcome) = self
                    .route_wire_with_policy(
                        &peer_id,
                        tid,
                        wire_bytes,
                        DeliveryClass::FileChunk,
                        false,
                    )
                    .await
                {
                    if !matches!(outcome.route, TransportRoute::OfflineQueue) {
                        let _ = self.transfer_mgr.ack_chunk(&tid, chunk.index).await;
                        tracing::trace!(
                            "Sent chunk {}/{} of transfer {} via {}",
                            chunk.index + 1,
                            chunk.total,
                            hex::encode(tid),
                            outcome.route.as_str()
                        );
                    }
                }
            }
        }
    }

    /// Ask peer to retransmit any chunks we haven't received yet.
    pub async fn request_missing_chunks(&self, transfer_id: [u8; 16], peer: PeerId) -> Result<()> {
        let missing = self.transfer_mgr.missing_chunks(&transfer_id).await;
        if missing.is_empty() {
            return Ok(());
        }
        let kind = MessageKind::ChunkRequest {
            transfer_id,
            missing,
        };
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer), kind);
        self.send_message(msg).await?;
        Ok(())
    }

    /// Stop the ADA Core gracefully
    pub async fn stop(&self) {
        self.running
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let mut tasks = self.tasks.write().await;
        for task in tasks.drain(..) {
            task.abort();
        }
        // Close iroh endpoint cleanly
        if let Some(iroh) = self.iroh.write().await.take() {
            self.iroh_started
                .store(false, std::sync::atomic::Ordering::Release);
            iroh.close().await;
        }
        tracing::info!("ADA Core stopped.");
    }

    /// Take the event receiver (call once at startup)
    pub async fn take_events(&self) -> Option<mpsc::Receiver<ADAEvent>> {
        self.event_rx.write().await.take()
    }

    // =====================================================================
    // IDENTITY EXPORT / IMPORT
    // =====================================================================

    /// Export the running identity's secret key material as a JSON string.
    /// Used to transfer an account from phone to desktop (Bluetooth sync).
    pub async fn export_identity_json(&self) -> Result<String> {
        let export = self.identity.export_secret();
        serde_json::to_string(&export).map_err(ADAError::Json)
    }

    /// Hot-swap of an identity into a running core is not supported.
    /// Use [`ADACore::new_from_json_export`] to create a fresh core from an
    /// identity received from another device (e.g., Bluetooth phone link).
    pub async fn import_identity_json(&self, _json: &str) -> Result<()> {
        Err(ADAError::Unknown(
            "Hot-swap of identity is not supported. \
             Use the Bluetooth phone-link flow on the login screen."
                .into(),
        ))
    }

    /// Create a new [`ADACore`] from an identity JSON export received from another
    /// device (e.g., the phone app transferring an account via Bluetooth).
    ///
    /// The JSON must be a serialised [`crate::identity::IdentityExport`] produced by
    /// [`ADACore::export_identity_json`] on the sending device.
    pub async fn new_from_json_export(config: ADAConfig, json: &str) -> Result<Arc<Self>> {
        use crate::identity::IdentityExport;
        let export: IdentityExport = serde_json::from_str(json).map_err(ADAError::Json)?;
        let identity = Arc::new(Identity::import_secret(export)?);
        Self::with_identity(config, identity).await
    }

    /// Export a full device snapshot for syncing to a secondary device (desktop).
    ///
    /// The snapshot includes:
    /// - Identity secret key material
    /// - All contact public bundles
    /// - Per-peer double-ratchet session states (plaintext)
    /// - Last 200 messages per direct conversation
    ///
    /// # Security
    /// The returned JSON contains sensitive key material.
    /// Only transmit over authenticated local channels (QR-paired Wi-Fi link).
    pub async fn export_snapshot(&self) -> Result<String> {
        use std::time::{SystemTime, UNIX_EPOCH};

        let identity = self.identity.export_secret();
        let peer_bundles = self.id_store.list_peer_bundles();

        let mut ratchet_sessions: Vec<RatchetEntry> = Vec::new();
        for peer_id_b64 in self.id_store.list_ratchet_peer_ids() {
            match PeerId::from_base64(&peer_id_b64) {
                Ok(peer_id) => {
                    match self.id_store.load_ratchet_state(&peer_id) {
                        Ok(Some(state)) => {
                            match bincode::serialize(&state) {
                                Ok(state_bytes) => {
                                    ratchet_sessions.push(RatchetEntry { peer_id_b64, state_bytes });
                                }
                                Err(e) => tracing::warn!(
                                    "[snapshot] export: ratchet serialize failed for {}: {e}",
                                    peer_id_b64
                                ),
                            }
                        }
                        Ok(None) => {}
                        Err(e) => tracing::warn!(
                            "[snapshot] export: load ratchet failed for {}: {e}",
                            peer_id_b64
                        ),
                    }
                }
                Err(e) => tracing::warn!(
                    "[snapshot] export: invalid peer_id_b64 '{}': {e}",
                    peer_id_b64
                ),
            }
        }

        let mut recent_messages: Vec<crate::storage::ChatMessage> = Vec::new();
        for bundle in &peer_bundles {
            let peer_id_b64 = bundle.peer_id.to_base64();
            // Stage 2.4: Export from authoritative MessageStore (`messages.db`) first,
            // merging any legacy-only `keys.db.chat_messages` entries not yet present.
            let mut seen_ids = std::collections::HashSet::new();
            let store_msgs = self
                .messages
                .export_direct_chat_messages(&bundle.peer_id, &self.identity.peer_id, 1000);
            for m in store_msgs {
                seen_ids.insert(m.message_id.clone());
                recent_messages.push(m);
            }
            if let Ok(legacy_msgs) = self.id_store.kv().load_chat_messages(&peer_id_b64, 1000) {
                for mut m in legacy_msgs {
                    if seen_ids.insert(m.message_id.clone()) {
                        m.media_blob = None;
                        recent_messages.push(m);
                    }
                }
            }
        }

        let snapshot = DeviceSnapshot {
            version: 1,
            exported_at: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            identity,
            peer_bundles,
            ratchet_sessions,
            recent_messages,
            link_key: {
                // Reuse existing link key if already paired, otherwise generate a fresh one.
                let existing = self.id_store.kv().get(DEVICE_LINK_KEY_KV)
                    .and_then(|b| b.try_into().ok());
                let key: [u8; 32] = existing.unwrap_or_else(|| {
                    use rand::RngCore;
                    let mut k = [0u8; 32];
                    rand::rngs::OsRng.fill_bytes(&mut k);
                    k
                });
                // Persist so that subsequent exports reuse the same key.
                let _ = self.id_store.kv().set(DEVICE_LINK_KEY_KV, key.to_vec());
                Some(key)
            },
        };

        tracing::info!(
            "[snapshot] export: {} contacts, {} ratchets, {} messages",
            snapshot.peer_bundles.len(),
            snapshot.ratchet_sessions.len(),
            snapshot.recent_messages.len(),
        );

        serde_json::to_string(&snapshot).map_err(ADAError::Json)
    }

    /// Import snapshot data (contacts, ratchet states, messages) into this running core.
    ///
    /// Called on the desktop after creating a core from a snapshot with
    /// [`from_snapshot_with_pattern`] to populate any data that was not yet
    /// loaded by the startup sequence.
    ///
    /// The identity field of the snapshot is intentionally ignored — this
    /// instance was already created from it.
    pub async fn import_snapshot_data(&self, snapshot_json: &str) -> Result<()> {
        let snapshot: DeviceSnapshot =
            serde_json::from_str(snapshot_json).map_err(ADAError::Json)?;
        if snapshot.version != 1 {
            return Err(ADAError::Unknown(format!(
                "unsupported snapshot version: {}",
                snapshot.version
            )));
        }

        for bundle in &snapshot.peer_bundles {
            if let Err(e) = self.id_store.save_peer_bundle(bundle) {
                tracing::warn!(
                    "[snapshot] import: failed to save bundle for {}: {e}",
                    bundle.peer_id
                );
            } else {
                // Also register the conversation in the in-memory message store and radio mesh.
                let conv = ConversationId::Direct(bundle.peer_id.clone());
                self.messages.upsert_conversation(&conv, &bundle.display_name);
                self.mesh_radio_router.register_known_peer(bundle.peer_id.0);
            }
        }

        for entry in &snapshot.ratchet_sessions {
            match PeerId::from_base64(&entry.peer_id_b64) {
                Ok(peer_id) => {
                    match bincode::deserialize::<crate::crypto::ratchet::RatchetState>(
                        &entry.state_bytes,
                    ) {
                        Ok(state) => {
                            if let Err(e) = self.id_store.save_ratchet_state(&peer_id, &state) {
                                tracing::warn!(
                                    "[snapshot] import: failed to save ratchet for {}: {e}",
                                    entry.peer_id_b64
                                );
                            } else {
                                self.sessions.load_session(&peer_id, state);
                            }
                        }
                        Err(e) => tracing::warn!(
                            "[snapshot] import: ratchet deserialize failed for {}: {e}",
                            entry.peer_id_b64
                        ),
                    }
                }
                Err(e) => tracing::warn!(
                    "[snapshot] import: invalid peer_id_b64 '{}': {e}",
                    entry.peer_id_b64
                ),
            }
        }

        let names_by_peer: std::collections::HashMap<String, String> = snapshot
            .peer_bundles
            .iter()
            .map(|b| (b.peer_id.to_base64(), b.display_name.clone()))
            .collect();
        for msg in &snapshot.recent_messages {
            let name = names_by_peer
                .get(&msg.peer_id)
                .map(|s| s.as_str())
                .unwrap_or(&msg.peer_id);
            let _ = self
                .messages
                .upsert_synced_chat_message(msg, &self.identity.peer_id, name);
            if let Err(e) = self.id_store.kv().upsert_chat_message(msg) {
                tracing::warn!(
                    "[snapshot] import: failed to upsert legacy message {}: {e}",
                    msg.message_id
                );
            }
        }

        tracing::info!(
            "[snapshot] import_snapshot_data: {} contacts, {} ratchets, {} messages",
            snapshot.peer_bundles.len(),
            snapshot.ratchet_sessions.len(),
            snapshot.recent_messages.len(),
        );

        Ok(())
    }

    /// Flush WAL journals into `keys.db` and `messages.db` before Recovery Bundle export.
    pub fn checkpoint_databases(&self) -> Result<()> {
        self.id_store.kv().checkpoint_truncate()?;
        self.messages.checkpoint_truncate()?;
        Ok(())
    }

    // ─── Device Sync Channel (Stage 2.4: HKDF subkeys + CT auth + AAD) ───────

    /// Returns the hex-encoded 32-byte HKDF-derived HTTP Bearer auth subkey
    /// (`ada/sync/auth-v1`) — NEVER exposes the raw AEAD encryption key over HTTP headers.
    pub fn get_link_key_hex(&self) -> Option<String> {
        let master: [u8; 32] = self
            .id_store
            .kv()
            .get(DEVICE_LINK_KEY_KV)
            .and_then(|b| b.as_slice().try_into().ok())?;
        let auth_subkey = derive_sync_subkey(&master, b"ada/sync/auth-v1");
        Some(hex::encode(&*auth_subkey))
    }

    /// Persist the HTTP sync URL of the linked device (e.g. desktop sync server).
    /// Called by the Android side after reading the pairing HTTP response.
    pub fn store_linked_device_sync_url(&self, url: &str) {
        let _ = self
            .id_store
            .kv()
            .set(LINKED_DEVICE_SYNC_URL_KV, url.as_bytes().to_vec());
        tracing::info!("[sync] linked device sync URL stored");
    }

    /// Returns the stored sync URL of the linked device, if any.
    pub fn get_linked_device_sync_url(&self) -> Option<String> {
        self.id_store
            .kv()
            .get(LINKED_DEVICE_SYNC_URL_KV)
            .and_then(|b| String::from_utf8(b).ok())
    }

    /// Decrypt and apply an incoming sync push payload.
    ///
    /// Wire format (v2): `SYNC_MAGIC_V2 (7 B) | nonce (24 B) | XChaCha20-Poly1305(msg, AAD=SYNC_MAGIC_V2)`.
    /// Auth Bearer token is verified against `HKDF(master, "ada/sync/auth-v1")` in constant time;
    /// AEAD decryption uses the distinct `HKDF(master, "ada/sync/aead-v1")` key.
    pub async fn handle_sync_push(&self, link_key_hex: &str, encrypted_payload: &[u8]) -> Result<()> {
        use chacha20poly1305::{
            aead::{Aead, Payload},
            KeyInit, XChaCha20Poly1305, XNonce,
        };

        let stored_key_bytes = self
            .id_store
            .kv()
            .get(DEVICE_LINK_KEY_KV)
            .ok_or_else(|| ADAError::Crypto("sync: no link key configured on this device".into()))?;
        let master_key: zeroize::Zeroizing<[u8; 32]> = zeroize::Zeroizing::new(
            stored_key_bytes
                .as_slice()
                .try_into()
                .map_err(|_| ADAError::Crypto("sync: stored link key has wrong length".into()))?,
        );

        let expected_auth_key = derive_sync_subkey(&master_key, b"ada/sync/auth-v1");
        let expected_auth_hex = zeroize::Zeroizing::new(hex::encode(&*expected_auth_key));
        if !ct_eq_str(expected_auth_hex.as_str(), link_key_hex.trim()) {
            return Err(ADAError::Crypto("sync: auth token mismatch".into()));
        }

        if !encrypted_payload.starts_with(SYNC_MAGIC_V2) {
            return Err(ADAError::Crypto("sync: missing v2 magic prefix".into()));
        }
        let rest = &encrypted_payload[SYNC_MAGIC_V2.len()..];
        if rest.len() < 24 + 16 {
            return Err(ADAError::Crypto("sync: payload too short".into()));
        }
        let (nonce_bytes, ciphertext) = rest.split_at(24);
        let nonce = XNonce::from_slice(nonce_bytes);

        let aead_key = derive_sync_subkey(&master_key, b"ada/sync/aead-v1");
        let cipher = XChaCha20Poly1305::new((&*aead_key).into());
        let plaintext = cipher
            .decrypt(
                nonce,
                Payload {
                    msg: ciphertext,
                    aad: SYNC_MAGIC_V2,
                },
            )
            .map_err(|_| {
                ADAError::Crypto("sync: AEAD decrypt failed (tampered or replayed?)".into())
            })?;

        let msg: crate::storage::ChatMessage =
            serde_json::from_slice(&plaintext).map_err(ADAError::Json)?;

        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let age_secs = now_secs - msg.created_at;
        if age_secs > 300 || age_secs < -60 {
            return Err(ADAError::Crypto(format!(
                "sync: message timestamp out of allowed window (age={}s)",
                age_secs
            )));
        }

        let seen_key = format!("{}{}", SYNC_SEEN_KV_PREFIX, msg.message_id);
        if self.id_store.kv().get(&seen_key).is_some() {
            tracing::debug!("[sync] duplicate message skipped");
            return Ok(());
        }

        let peer_id = crate::identity::PeerId::from_base64(&msg.peer_id)
            .map_err(|e| ADAError::Unknown(format!("sync: bad peer_id: {e}")))?;
        let display_name = self
            .id_store
            .load_peer_bundle(&peer_id)?
            .map(|b| b.display_name.clone())
            .unwrap_or_else(|| msg.peer_id.clone());

        // Stage 2.4: Authoritative MessageStore LWW merge (plus legacy KV upsert)
        let _ = self
            .messages
            .upsert_synced_chat_message(&msg, &self.identity.peer_id, &display_name);
        if let Err(e) = self.id_store.kv().upsert_chat_message(&msg) {
            tracing::warn!("[sync] handle_sync_push: legacy kv upsert failed: {e}");
        }

        use crate::messaging::types::{Message, MessageKind, MessageStatus};
        let id_bytes = hex::decode(&msg.message_id)
            .ok()
            .and_then(|b| b.try_into().ok())
            .unwrap_or([0u8; 16]);
        let kind = if let Some(text) = &msg.body_text {
            MessageKind::Text(text.clone())
        } else {
            MessageKind::Text(String::new())
        };
        let emitted = Message {
            id: id_bytes,
            sender: if msg.is_outgoing {
                self.identity.peer_id.clone()
            } else {
                peer_id.clone()
            },
            recipient: Some(if msg.is_outgoing {
                peer_id.clone()
            } else {
                self.identity.peer_id.clone()
            }),
            group_id: None,
            kind,
            timestamp: msg.created_at as u64,
            signature: vec![],
            status: if msg.is_outgoing {
                MessageStatus::Sent
            } else {
                MessageStatus::Delivered
            },
            reply_to: None,
            expires_in: None,
            expires_at: None,
        };

        let _ = self
            .event_tx
            .send(ADAEvent::MessageReceived(emitted))
            .await;

        // Store 8-byte LE Unix timestamp so run_maintenance can prune stale markers after 24h.
        let _ = self
            .id_store
            .kv()
            .set(&seen_key, now_secs.to_le_bytes().to_vec());

        tracing::debug!(
            "[sync] handle_sync_push: applied msg for peer={}",
            crate::logging::redact_id(&msg.peer_id)
        );
        Ok(())
    }

    /// Encrypt a [`crate::storage::ChatMessage`] with the HKDF-derived AEAD subkey
    /// (`ada/sync/aead-v1`) and `SYNC_MAGIC_V2` as AAD.
    pub fn seal_sync_push(&self, msg: &crate::storage::ChatMessage) -> Option<Vec<u8>> {
        use chacha20poly1305::{
            aead::{Aead, Payload},
            KeyInit, XChaCha20Poly1305, XNonce,
        };
        use rand::Rng;

        let key_bytes = self.id_store.kv().get(DEVICE_LINK_KEY_KV)?;
        let master: zeroize::Zeroizing<[u8; 32]> =
            zeroize::Zeroizing::new(key_bytes.as_slice().try_into().ok()?);
        let aead_key = derive_sync_subkey(&master, b"ada/sync/aead-v1");

        let plaintext = serde_json::to_vec(msg).ok()?;
        let nonce_bytes: [u8; 24] = rand::rngs::OsRng.gen();
        let nonce = XNonce::from_slice(&nonce_bytes);

        let cipher = XChaCha20Poly1305::new((&*aead_key).into());
        let ciphertext = cipher
            .encrypt(
                nonce,
                Payload {
                    msg: plaintext.as_slice(),
                    aad: SYNC_MAGIC_V2,
                },
            )
            .ok()?;

        let mut out = Vec::with_capacity(SYNC_MAGIC_V2.len() + 24 + ciphertext.len());
        out.extend_from_slice(SYNC_MAGIC_V2);
        out.extend_from_slice(&nonce_bytes);
        out.extend_from_slice(&ciphertext);
        Some(out)
    }

    // =====================================================================
    // MESSAGING
    // =====================================================================

    /// Send a text message to a peer
    pub async fn send_text(&self, peer: &PeerId, text: String) -> Result<[u8; 16]> {
        let msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Text(text),
        );
        self.send_message(msg).await
    }

    pub async fn prepare_edit_message(
        &self,
        peer: &PeerId,
        target_msg_id: [u8; 16],
        new_text: String,
    ) -> Result<([u8; 16], Vec<u8>)> {
        let target = self
            .messages
            .get_message_by_id(&target_msg_id)
            .ok_or_else(|| ADAError::Message("Target message not found".into()))?;

        if target.sender != self.identity.peer_id {
            return Err(ADAError::Message(
                "Only the original sender may edit a message".into(),
            ));
        }
        if target.group_id.is_some() || target.recipient.as_ref() != Some(peer) {
            return Err(ADAError::Message(
                "Target message does not belong to this direct conversation".into(),
            ));
        }
        if !matches!(target.kind, MessageKind::Text(_)) {
            return Err(ADAError::Message("Only text messages can be edited".into()));
        }

        let mut msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Edit {
                target_msg_id,
                new_text,
            },
        );
        msg.signature = self.identity.sign(&msg.bytes_to_sign());
        let id = msg.id;

        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;
        let wire = self.encrypt_dm_wire(peer, &plaintext)?;
        let conv = ConversationId::Direct(peer.clone());
        self.messages.save_hidden_message(&conv, msg)?;

        let wire_bytes =
            bincode::serialize(&WireEnvelope::Dm(wire)).map_err(ADAError::Serialization)?;
        Ok((id, wire_bytes))
    }

    /// Send an emoji reaction to a specific direct message.
    pub async fn send_reaction(
        &self,
        peer: &PeerId,
        target_msg_id: [u8; 16],
        emoji: String,
    ) -> Result<[u8; 16]> {
        let msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Reaction {
                target_msg_id,
                emoji,
            },
        );
        self.send_message(msg).await
    }

    /// Fast path: build, sign, encrypt, store — returns (id, wire_bytes).
    /// Does NOT do any network I/O.  Call `deliver_wire` from a background task.
    ///
    /// Separating storage from delivery lets the FFI layer return instantly while
    /// iroh's 15-second QUIC handshake runs off the JNI thread.
    pub async fn prepare_text_message(
        &self,
        peer: &PeerId,
        text: String,
        expires_in: Option<u32>,
    ) -> Result<([u8; 16], Vec<u8>)> {
        let mut msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Text(text),
        );
        msg.expires_in = expires_in;
        msg.signature = self.identity.sign(&msg.bytes_to_sign());
        let id = msg.id;

        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;

        let wire = self.encrypt_dm_wire(peer, &plaintext)?;

        let conv = ConversationId::Direct(peer.clone());
        self.messages.save_message_with_unread(&conv, msg, false)?;

        let wire_bytes =
            bincode::serialize(&WireEnvelope::Dm(wire)).map_err(ADAError::Serialization)?;
        Ok((id, wire_bytes))
    }

    pub async fn prepare_ephemeral_text_message(
        &self,
        peer: &PeerId,
        text: String,
        expires_in_secs: u32,
    ) -> Result<([u8; 16], Vec<u8>)> {
        let mut msg = Message::new_ephemeral(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Text(text),
            expires_in_secs,
        );
        msg.signature = self.identity.sign(&msg.bytes_to_sign());
        let id = msg.id;

        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;

        let wire = self.encrypt_dm_wire(peer, &plaintext)?;

        let conv = ConversationId::Direct(peer.clone());
        self.messages.save_message_with_unread(&conv, msg, false)?;

        let wire_bytes =
            bincode::serialize(&WireEnvelope::Dm(wire)).map_err(ADAError::Serialization)?;
        Ok((id, wire_bytes))
    }

    /// Same as `prepare_text_message` but sets `reply_to` on the message.
    pub async fn prepare_reply_message(
        &self,
        peer: &PeerId,
        text: String,
        reply_to_id: [u8; 16],
    ) -> Result<([u8; 16], Vec<u8>)> {
        let mut msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Text(text),
        );
        msg.reply_to = Some(reply_to_id);
        msg.signature = self.identity.sign(&msg.bytes_to_sign());
        let id = msg.id;

        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;
        let wire = self.encrypt_dm_wire(peer, &plaintext)?;
        let conv = ConversationId::Direct(peer.clone());
        self.messages.save_message_with_unread(&conv, msg, false)?;
        let wire_bytes =
            bincode::serialize(&WireEnvelope::Dm(wire)).map_err(ADAError::Serialization)?;
        Ok((id, wire_bytes))
    }

    /// Build, sign, encrypt, store a reaction message — returns (id, wire_bytes).
    pub async fn prepare_reaction_message(
        &self,
        peer: &PeerId,
        target_msg_id: [u8; 16],
        emoji: String,
    ) -> Result<([u8; 16], Vec<u8>)> {
        let mut msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::Reaction {
                target_msg_id,
                emoji,
            },
        );
        msg.signature = self.identity.sign(&msg.bytes_to_sign());
        let id = msg.id;

        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;
        let wire = self.encrypt_dm_wire(peer, &plaintext)?;
        let conv = ConversationId::Direct(peer.clone());
        self.messages.save_message_with_unread(&conv, msg, false)?;
        let wire_bytes =
            bincode::serialize(&WireEnvelope::Dm(wire)).map_err(ADAError::Serialization)?;
        Ok((id, wire_bytes))
    }

    /// Network delivery leg for the current iroh-only runtime.
    /// Safe to call from a spawned background task — does not block the JNI thread.
    /// On success updates message status to Sent and emits a MessageStatusChanged event.
    pub async fn deliver_wire(&self, peer: &PeerId, id: [u8; 16], wire_bytes: Vec<u8>) {
        match self
            .route_wire_with_policy(peer, id, wire_bytes, DeliveryClass::DirectMessage, true)
            .await
        {
            Ok(outcome) => {
                tracing::info!(
                    target: "ada.network",
                    peer = %peer,
                    route = outcome.route.as_str(),
                    queue_depth = outcome.queue_depth,
                    latency_ms = outcome.latency_ms,
                    live_delivery = outcome.live_delivery,
                    "message delivery outcome"
                );
                if !matches!(outcome.route, TransportRoute::OfflineQueue) {
                    if route_implies_iroh_peer_online(&outcome.route)
                        && self.online_peers.write().insert(peer.0)
                    {
                        let _ = self.event_tx.send(ADAEvent::PeerOnline(peer.clone())).await;
                    }
                    let _ = self.messages.update_status(&id, MessageStatus::Sent);
                    let _ = self
                        .event_tx
                        .send(ADAEvent::MessageStatusChanged {
                            message_id: id,
                            status: MessageStatus::Sent,
                        })
                        .await;
                    self.flush_offline_queue_for(peer).await;
                }
                self.publish_transport_outcome(
                    id,
                    outcome.route.as_str(),
                    outcome.queue_depth,
                    outcome.latency_ms,
                )
                .await;
            }
            Err(e) => {
                let reason = format!("transport delivery failed: {}", e);
                tracing::error!(
                    target: "ada.network",
                    peer = %peer,
                    error = %reason,
                    "message delivery failed"
                );
                let _ = self
                    .messages
                    .update_status(&id, MessageStatus::Failed(reason.clone()));
                let _ = self
                    .event_tx
                    .send(ADAEvent::MessageStatusChanged {
                        message_id: id,
                        status: MessageStatus::Failed(reason),
                    })
                    .await;
                self.publish_transport_outcome(id, TransportRoute::Failed.as_str(), None, None)
                    .await;
            }
        }
    }

    /// Send a text message to a group
    pub async fn send_group_text(&self, group_id: [u8; 16], text: String) -> Result<[u8; 16]> {
        let msg = Message::for_group(
            self.identity.peer_id.clone(),
            group_id,
            MessageKind::Text(text),
        );
        self.send_group_message(msg).await
    }

    pub async fn send_group_reply(
        &self,
        group_id: [u8; 16],
        text: String,
        reply_to_id: [u8; 16],
    ) -> Result<[u8; 16]> {
        let mut msg = Message::for_group(
            self.identity.peer_id.clone(),
            group_id,
            MessageKind::Text(text),
        );
        msg.reply_to = Some(reply_to_id);
        self.send_group_message(msg).await
    }

    pub async fn send_group_edit(
        &self,
        group_id: [u8; 16],
        target_msg_id: [u8; 16],
        new_text: String,
    ) -> Result<[u8; 16]> {
        let target = self
            .messages
            .get_message_by_id(&target_msg_id)
            .ok_or_else(|| ADAError::Message("Target message not found".into()))?;

        if target.sender != self.identity.peer_id {
            return Err(ADAError::Message(
                "Only the original sender may edit a message".into(),
            ));
        }
        if target.group_id != Some(group_id) {
            return Err(ADAError::Message(
                "Target message does not belong to this group".into(),
            ));
        }
        if !matches!(target.kind, MessageKind::Text(_)) {
            return Err(ADAError::Message("Only text messages can be edited".into()));
        }

        let msg = Message::for_group(
            self.identity.peer_id.clone(),
            group_id,
            MessageKind::Edit {
                target_msg_id,
                new_text,
            },
        );
        self.send_group_hidden_message(msg).await
    }

    pub async fn send_group_reaction(
        &self,
        group_id: [u8; 16],
        target_msg_id: [u8; 16],
        emoji: String,
    ) -> Result<[u8; 16]> {
        let msg = Message::for_group(
            self.identity.peer_id.clone(),
            group_id,
            MessageKind::Reaction {
                target_msg_id,
                emoji,
            },
        );
        self.send_group_message(msg).await
    }

    pub async fn announce_group_call(
        &self,
        group_id: [u8; 16],
        session_id: [u8; 16],
        has_video: bool,
    ) -> Result<[u8; 16]> {
        let msg = Message::for_group(
            self.identity.peer_id.clone(),
            group_id,
            MessageKind::GroupCallStart {
                session_id,
                has_video,
            },
        );
        self.send_group_message(msg).await
    }

    /// Encrypt a serialized DM `Message` for `peer`, automatically using the
    /// per-contact incognito X25519 IK if an incognito chat was created for `peer`.
    fn encrypt_dm_wire(&self, peer: &PeerId, plaintext: &[u8]) -> Result<EncryptedWire> {
        let bundle = self.id_store.load_peer_bundle(peer)?;
        let bundle_ref = bundle.as_ref().map(|b| b.to_prekey_bundle());
        let kv_key = format!("incognito/ik/{}", peer.to_base64());
        let sender_ik_override = self.id_store.kv().get(&kv_key).and_then(|mut bytes| {
            let arr: std::result::Result<[u8; 32], _> = bytes.as_slice().try_into();
            use zeroize::Zeroize;
            bytes.zeroize();
            arr.ok().map(x25519_dalek::StaticSecret::from)
        });
        self.sessions.encrypt_to_with_ik(
            peer,
            plaintext,
            bundle_ref.as_ref(),
            &peer.0,
            sender_ik_override.as_ref(),
        )
    }

    /// Send a message to a specific peer
    /// Sign, encrypt, and store `msg` locally, returning the peer and
    /// the serialised wire bytes ready for transport.  Does NOT transmit —
    /// call `try_deliver_wire` (once or in a retry loop) to actually send.
    async fn prepare_message(&self, mut msg: Message) -> Result<(PeerId, Vec<u8>, [u8; 16])> {
        let peer = msg
            .recipient
            .clone()
            .ok_or(ADAError::Message("No recipient".into()))?;
        let id = msg.id;

        let to_sign = msg.bytes_to_sign();
        msg.signature = self.identity.sign(&to_sign);

        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;

        let wire = self.encrypt_dm_wire(&peer, &plaintext)?;

        let conv = ConversationId::Direct(peer.clone());
        // Only persist user-visible message kinds. Call signalling (Answer, Candidate,
        // IceRestartOffer, Hangup) must NOT be saved — each call generates 5-15 such
        // messages which appear as phantom "📞 call" entries in the chat. Only Invite saved.
        let should_save = match &msg.kind {
            MessageKind::Text(_)
            | MessageKind::File { .. }
            | MessageKind::BlobRef { .. }
            | MessageKind::GroupInvite { .. }
            | MessageKind::Reaction { .. } => true,
            MessageKind::Call(e) => matches!(e, crate::messaging::types::CallEvent::Invite { .. }),
            _ => false,
        };
        if should_save {
            self.messages.save_message_with_unread(&conv, msg, false)?;
        }

        let wire_bytes =
            bincode::serialize(&WireEnvelope::Dm(wire)).map_err(ADAError::Serialization)?;
        Ok((peer, wire_bytes, id))
    }

    #[inline]
    fn relay_only_enabled(&self) -> bool {
        self.relay_only.load(std::sync::atomic::Ordering::Acquire)
            || self.connection_profile().implies_relay_only()
    }

    fn connection_profile(&self) -> ConnectionProfile {
        *self.connection_profile.read()
    }

    fn mailbox_poll_interval(&self) -> Option<std::time::Duration> {
        self.connection_profile()
            .mailbox_poll_interval_secs(self.relay_only_enabled())
            .map(std::time::Duration::from_secs)
    }

    fn queue_offline_message(
        &self,
        peer: &PeerId,
        id: [u8; 16],
        wire_bytes: Vec<u8>,
    ) -> Result<u32> {
        let token = self.get_or_create_delivery_token(peer);
        let sealed = crate::network::relay::SealedMessage {
            message_id: id,
            recipient_id: peer.0,
            payload: wire_bytes,
            expires_at: crate::network::relay::next_offline_expiry_ts(),
            hops: 0,
        };
        self.relay_mgr.enqueue_offline(token, sealed)?;
        Ok(self.relay_mgr.offline_count(&token) as u32)
    }

    fn update_mailbox_depth_high_watermark(&self, queue_depth: u32) {
        let mut current = self
            .bridge_mailbox_depth_high_watermark
            .load(std::sync::atomic::Ordering::Acquire);
        while queue_depth > current {
            match self.bridge_mailbox_depth_high_watermark.compare_exchange(
                current,
                queue_depth,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(next) => current = next,
            }
        }
    }

    fn set_bridge_mailbox_depth(&self, queue_depth: u32) {
        self.bridge_mailbox_depth
            .store(queue_depth, std::sync::atomic::Ordering::Release);
        self.update_mailbox_depth_high_watermark(queue_depth);
    }

    fn decrement_bridge_mailbox_depth(&self) {
        let mut current = self
            .bridge_mailbox_depth
            .load(std::sync::atomic::Ordering::Acquire);
        loop {
            if current == 0 {
                return;
            }
            match self.bridge_mailbox_depth.compare_exchange(
                current,
                current - 1,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            ) {
                Ok(_) => return,
                Err(next) => current = next,
            }
        }
    }

    fn record_transport_outcome_metrics(&self, route: &str, latency_ms: Option<u64>) {
        let mut route_totals = self.transport_route_totals.write();
        *route_totals.entry(route.to_string()).or_insert(0) += 1;
        drop(route_totals);

        if route == TransportRoute::Failed.as_str() {
            self.transport_failure_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        } else {
            self.transport_success_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }

        if let Some(latency_ms) = latency_ms {
            self.transport_latency_total_ms
                .fetch_add(latency_ms, std::sync::atomic::Ordering::Relaxed);
            self.transport_latency_samples
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn connection_health_state(&self) -> ConnectionHealthState {
        ConnectionHealthState::from_u8(
            self.connection_health_state
                .load(std::sync::atomic::Ordering::Acquire),
        )
    }

    fn set_connection_health_state(&self, next: ConnectionHealthState) {
        let prev_raw = self
            .connection_health_state
            .swap(next.to_u8(), std::sync::atomic::Ordering::AcqRel);
        let prev = ConnectionHealthState::from_u8(prev_raw);
        if prev != next {
            self.connection_state_transitions_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    fn mark_connection_degraded(&self) {
        let now_ms = unix_now_ms();
        let _ = self.connection_recovering_since_ms.compare_exchange(
            0,
            now_ms,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        );
        self.set_connection_health_state(ConnectionHealthState::Degraded);
    }

    fn mark_connection_recovering(&self) {
        self.mark_connection_degraded();
        self.set_connection_health_state(ConnectionHealthState::Recovering);
    }

    fn mark_connection_recovered(&self) {
        let started_at = self
            .connection_recovering_since_ms
            .swap(0, std::sync::atomic::Ordering::AcqRel);
        if started_at == 0 {
            self.set_connection_health_state(ConnectionHealthState::Healthy);
            return;
        }

        let now_ms = unix_now_ms();
        let elapsed = now_ms.saturating_sub(started_at);
        self.connection_recovery_total_ms
            .fetch_add(elapsed, std::sync::atomic::Ordering::Relaxed);
        self.connection_recovery_events_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.set_connection_health_state(ConnectionHealthState::Healthy);
    }

    fn record_false_online_detected(&self) {
        self.connection_false_online_detected_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn estimate_offline_backlog_count(&self) -> u64 {
        let tokens = self.delivery_tokens.read();
        tokens
            .values()
            .map(|token| self.relay_mgr.offline_count(token) as u64)
            .sum()
    }

    async fn publish_transport_outcome(
        &self,
        message_id: [u8; 16],
        route: &str,
        queue_depth: Option<u32>,
        latency_ms: Option<u64>,
    ) {
        let route_string = route.to_string();
        let previous_route = self
            .last_transport_outcome
            .read()
            .as_ref()
            .map(|o| o.route.clone());
        *self.last_transport_outcome.write() = Some(LastTransportOutcome {
            message_id,
            route: route_string.clone(),
            queue_depth,
            latency_ms,
            updated_at_ms: unix_now_secs() as u64 * 1000,
        });

        if let Some(prev_route) = previous_route {
            if prev_route != route_string {
                self.connection_route_flaps_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }

        match route_string.as_str() {
            "failed" | "offline_queue" => self.mark_connection_degraded(),
            "mailbox_bridge" => self.mark_connection_recovering(),
            _ => self.mark_connection_recovered(),
        }

        self.record_transport_outcome_metrics(route, latency_ms);
        let _ = self
            .event_tx
            .send(ADAEvent::MessageRouteChanged {
                message_id,
                route: route_string,
                queue_depth,
                latency_ms,
            })
            .await;
    }

    fn bridge_manifest_cache_path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(&self.config.storage.data_dir).join("bridge_manifest_cache.json")
    }

    fn bridge_manifest_trusted_keys_path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(&self.config.storage.data_dir)
            .join("bridge_manifest_trusted_keys.json")
    }

    fn bridge_manifest_bootstrap_urls_path(&self) -> std::path::PathBuf {
        std::path::PathBuf::from(&self.config.storage.data_dir).join("bridge_manifest_urls.json")
    }

    fn parse_manifest_public_key_hex(hex_key: &str) -> Option<[u8; 32]> {
        let normalized = hex_key.trim().replace(':', "");
        let bytes = hex::decode(normalized).ok()?;
        bytes.try_into().ok()
    }

    fn persisted_manifest_public_keys(&self) -> Vec<[u8; 32]> {
        let path = self.bridge_manifest_trusted_keys_path();
        if !path.exists() {
            return Vec::new();
        }

        std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|hex_key| Self::parse_manifest_public_key_hex(&hex_key))
            .collect()
    }

    fn persisted_manifest_urls(&self) -> Vec<String> {
        let path = self.bridge_manifest_bootstrap_urls_path();
        if !path.exists() {
            return Vec::new();
        }

        std::fs::read_to_string(path)
            .ok()
            .and_then(|json| serde_json::from_str::<Vec<String>>(&json).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty())
            .collect()
    }

    fn persist_manifest_public_key(&self, key: [u8; 32]) -> Result<()> {
        let path = self.bridge_manifest_trusted_keys_path();
        let mut keys = self
            .persisted_manifest_public_keys()
            .into_iter()
            .map(hex::encode)
            .collect::<Vec<_>>();
        let key_hex = hex::encode(key);
        if !keys
            .iter()
            .any(|entry| entry.eq_ignore_ascii_case(&key_hex))
        {
            keys.push(key_hex);
        }

        std::fs::create_dir_all(&self.config.storage.data_dir)?;
        std::fs::write(
            path,
            serde_json::to_string_pretty(&keys).map_err(ADAError::Json)?,
        )?;
        Ok(())
    }

    fn persist_manifest_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return Ok(());
        }

        let path = self.bridge_manifest_bootstrap_urls_path();
        let mut urls = self.persisted_manifest_urls();
        if !urls.iter().any(|entry| entry == trimmed) {
            urls.push(trimmed.to_string());
        }

        std::fs::create_dir_all(&self.config.storage.data_dir)?;
        std::fs::write(
            path,
            serde_json::to_string_pretty(&urls).map_err(ADAError::Json)?,
        )?;
        Ok(())
    }

    fn manifest_fetch_urls(&self) -> Vec<String> {
        let mut urls = Vec::new();
        for url in &self.config.bridge.manifest_urls {
            let trimmed = url.trim();
            if !trimmed.is_empty() && !urls.iter().any(|entry| entry == trimmed) {
                urls.push(trimmed.to_string());
            }
        }
        for url in self.persisted_manifest_urls() {
            if !urls.iter().any(|entry| entry == &url) {
                urls.push(url);
            }
        }
        urls
    }

    fn revoked_manifest_public_keys(&self) -> Vec<[u8; 32]> {
        self.id_store
            .kv()
            .get(REVOKED_MANIFEST_KEYS_KV)
            .and_then(|bytes| serde_json::from_slice::<Vec<String>>(&bytes).ok())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|hex_key| Self::parse_manifest_public_key_hex(&hex_key))
            .collect()
    }

    fn save_revoked_manifest_public_keys(&self, keys: &[[u8; 32]]) -> Result<()> {
        let encoded: Vec<String> = keys.iter().map(hex::encode).collect();
        let bytes = serde_json::to_vec(&encoded).map_err(ADAError::Json)?;
        self.id_store.kv().set(REVOKED_MANIFEST_KEYS_KV, bytes)?;
        Ok(())
    }

    fn trusted_manifest_public_keys(&self) -> Vec<[u8; 32]> {
        let revoked = self.revoked_manifest_public_keys();
        let mut keys = Vec::new();
        for key in self
            .config
            .bridge
            .manifest_public_keys
            .iter()
            .filter_map(|hex_key| Self::parse_manifest_public_key_hex(hex_key))
        {
            if !revoked.contains(&key) && !keys.contains(&key) {
                keys.push(key);
            }
        }
        for key in self.persisted_manifest_public_keys() {
            if !revoked.contains(&key) && !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    /// Author-Independence: list every active trusted manifest publisher key (builtin + user-added),
    /// with active bridge count and revocability — zero un-revocable author keys.
    pub fn list_trusted_manifest_publishers_json(&self) -> String {
        let revoked = self.revoked_manifest_public_keys();
        let builtin_keys: Vec<[u8; 32]> = self
            .config
            .bridge
            .manifest_public_keys
            .iter()
            .filter_map(|h| Self::parse_manifest_public_key_hex(h))
            .collect();
        let manifests = self.bridge_manifests.read();
        let entries: Vec<serde_json::Value> = self
            .trusted_manifest_public_keys()
            .into_iter()
            .map(|key| {
                let key_hex = hex::encode(key);
                let bridge_count = manifests
                    .get(&key_hex)
                    .map(|m| m.payload.bridges.len())
                    .unwrap_or(0);
                let fingerprint = format!(
                    "{}:{}",
                    &key_hex[..8.min(key_hex.len())],
                    &key_hex[key_hex.len().saturating_sub(8)..]
                );
                serde_json::json!({
                    "public_key_hex": key_hex,
                    "fingerprint": fingerprint,
                    "builtin": builtin_keys.contains(&key),
                    "bridge_count": bridge_count,
                    "revocable": true,
                })
            })
            .collect();
        serde_json::json!({
            "publishers": entries,
            "revoked_count": revoked.len(),
        })
        .to_string()
    }

    /// Explicitly add (or re-trust) a manifest publisher public key (32-byte hex).
    pub fn add_trusted_manifest_publisher(&self, key_hex: &str) -> Result<()> {
        let key = Self::parse_manifest_public_key_hex(key_hex)
            .ok_or_else(|| ADAError::Bridge("manifest public key must be 32-byte hex".into()))?;
        let mut revoked = self.revoked_manifest_public_keys();
        if revoked.contains(&key) {
            revoked.retain(|k| k != &key);
            self.save_revoked_manifest_public_keys(&revoked)?;
        }
        self.persist_manifest_public_key(key)?;
        tracing::info!("[manifest] trusted publisher added: {}", hex::encode(key));
        Ok(())
    }

    /// Revoke/remove ANY manifest publisher key (including compiled-in defaults) and
    /// immediately drop its bridges from the active bridge pool and disk cache.
    pub async fn remove_trusted_manifest_publisher(&self, key_hex: &str) -> Result<()> {
        let key = Self::parse_manifest_public_key_hex(key_hex)
            .ok_or_else(|| ADAError::Bridge("manifest public key must be 32-byte hex".into()))?;
        let canonical_hex = hex::encode(key);

        // 1. Remove from persisted user keys file.
        let remaining_persisted: Vec<String> = self
            .persisted_manifest_public_keys()
            .into_iter()
            .filter(|k| k != &key)
            .map(hex::encode)
            .collect();
        let path = self.bridge_manifest_trusted_keys_path();
        if path.exists() || !remaining_persisted.is_empty() {
            std::fs::create_dir_all(&self.config.storage.data_dir)?;
            std::fs::write(
                path,
                serde_json::to_string_pretty(&remaining_persisted).map_err(ADAError::Json)?,
            )?;
        }

        // 2. If present in compiled/config builtin keys, add to revoked list so it stays revoked.
        let is_builtin = self
            .config
            .bridge
            .manifest_public_keys
            .iter()
            .filter_map(|h| Self::parse_manifest_public_key_hex(h))
            .any(|k| k == key);
        if is_builtin {
            let mut revoked = self.revoked_manifest_public_keys();
            if !revoked.contains(&key) {
                revoked.push(key);
                self.save_revoked_manifest_public_keys(&revoked)?;
            }
        }

        // 3. Drop any applied manifest keyed by this publisher (or whose quorum no longer holds).
        let remaining_trusted = self.trusted_manifest_public_keys();
        {
            let mut manifests = self.bridge_manifests.write();
            manifests.remove(&canonical_hex);
            manifests.retain(|_, applied| {
                applied
                    .signed
                    .verify_with_publisher(&remaining_trusted)
                    .is_ok()
            });
        }
        self.rebuild_manifest_bridges().await?;
        self.persist_bridge_manifest_cache();
        tracing::info!("[manifest] revoked publisher key {}", canonical_hex);
        Ok(())
    }

    /// Parse a candidate signed manifest JSON for an explicit user confirmation screen
    /// WITHOUT importing it or trusting any new key.
    pub fn preview_bridge_manifest_json(&self, manifest_json: &str) -> Result<String> {
        let signed: SignedBridgeManifest = serde_json::from_str(manifest_json)?;
        let payload = signed.parse_payload()?;
        let now_ms = unix_now_ms();
        let expired = payload.check_ttl(now_ms).is_err();
        let trusted_keys = self.trusted_manifest_public_keys();
        let verified_opt = signed.verify_with_publisher(&trusted_keys).ok();
        let signer_keys: Vec<String> = if !signed.signatures.is_empty() {
            signed
                .signatures
                .iter()
                .map(|s| s.public_key_hex.to_ascii_lowercase())
                .collect()
        } else if let Some(ref v) = verified_opt {
            v.signers.iter().map(hex::encode).collect()
        } else {
            Vec::new()
        };
        let bridges: Vec<serde_json::Value> = payload
            .bridges
            .iter()
            .map(|b| {
                serde_json::json!({
                    "id": b.id,
                    "address": b.address,
                    "port": b.port,
                    "protocol": b.protocol,
                    "insecure": b.insecure,
                })
            })
            .collect();
        Ok(serde_json::json!({
            "version": payload.version,
            "issued_at_ms": payload.issued_at_ms,
            "ttl_secs": payload.ttl_secs,
            "expired": expired,
            "threshold": signed.threshold.unwrap_or(1),
            "already_trusted": verified_opt.is_some(),
            "signer_keys": signer_keys,
            "bridges": bridges,
        })
        .to_string())
    }

    fn combined_trusted_manifest_public_keys(&self, extra_key: Option<[u8; 32]>) -> Vec<[u8; 32]> {
        let mut keys = self.trusted_manifest_public_keys();
        if let Some(key) = extra_key {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys
    }

    async fn apply_verified_bridge_manifest(
        &self,
        signed_manifest: SignedBridgeManifest,
        payload: BridgeManifestPayload,
        publisher_key: [u8; 32],
        source: &str,
        persist_cache: bool,
    ) -> Result<()> {
        // Step 1.2: Always enforce TTL freshness before applying any manifest (import or fetch).
        payload.check_ttl(unix_now_ms())?;
        // In release builds, strictly forbid insecure=true / cleartext bridge declarations.
        #[cfg(not(debug_assertions))]
        payload.validate_strict_production()?;

        let publisher_hex = hex::encode(publisher_key);
        {
            let mut manifests = self.bridge_manifests.write();
            if let Some(existing) = manifests.get(&publisher_hex) {
                // Rollback guard: a replayed *older* manifest from a legitimate
                // publisher must not retire bridges a newer one introduced.
                if payload.version < existing.payload.version {
                    tracing::warn!(
                        "[manifest] ignoring stale manifest from publisher {}: version {} < {}",
                        publisher_hex,
                        payload.version,
                        existing.payload.version
                    );
                    return Ok(());
                }
            }
            manifests.insert(
                publisher_hex.clone(),
                AppliedBridgeManifest {
                    signed: signed_manifest,
                    payload,
                    source: source.to_string(),
                    applied_at_ms: unix_now_ms(),
                },
            );
        }

        self.rebuild_manifest_bridges().await?;

        if persist_cache {
            self.persist_bridge_manifest_cache();
        }

        let manifests_in_force = { self.bridge_manifests.read().len() };
        tracing::info!(
            "[manifest] publisher {} applied from {} ({} manifest(s) in force)",
            publisher_hex,
            source,
            manifests_in_force
        );
        Ok(())
    }

    /// Rebuild the runtime manifest bridges as the union of every manifest in force.
    ///
    /// A bridge disappears only when no manifest advertises it any more. Manual and
    /// builtin bridges are never touched: `replace_manifest_bridges` retires only
    /// entries whose source is `BridgeSource::Manifest`.
    async fn rebuild_manifest_bridges(&self) -> Result<()> {
        let mut union: Vec<BridgeConfig> = {
            let manifests = self.bridge_manifests.read();
            let mut collected = Vec::new();
            for applied in manifests.values() {
                for entry in &applied.payload.bridges {
                    collected.push(entry.to_runtime_bridge()?);
                }
            }
            collected
        };
        // Ascending priority, so that when two manifests describe the same bridge the
        // higher-priority declaration is the one that survives the upsert.
        union.sort_by(|a, b| a.priority.cmp(&b.priority).then_with(|| a.id.cmp(&b.id)));

        self.bridges.write().await.replace_manifest_bridges(union);
        Ok(())
    }

    /// Persist every manifest in force to the on-disk bootstrap cache.
    fn persist_bridge_manifest_cache(&self) {
        let signed_documents: Vec<SignedBridgeManifest> = {
            let manifests = self.bridge_manifests.read();
            manifests
                .values()
                .map(|applied| applied.signed.clone())
                .collect()
        };
        if signed_documents.is_empty() {
            let _ = std::fs::remove_file(self.bridge_manifest_cache_path());
            return;
        }

        match serde_json::to_string_pretty(&signed_documents) {
            Ok(json) => {
                let _ = std::fs::create_dir_all(&self.config.storage.data_dir);
                let _ = std::fs::write(self.bridge_manifest_cache_path(), json);
            }
            Err(error) => tracing::warn!("[manifest] cache serialisation failed: {}", error),
        }
    }

    async fn install_verified_bridge_manifest(
        &self,
        signed_manifest: SignedBridgeManifest,
        source: &str,
        persist_cache: bool,
    ) -> Result<()> {
        let trusted_keys = self.trusted_manifest_public_keys();
        let verified = signed_manifest.verify_with_publisher(&trusted_keys)?;
        self.apply_verified_bridge_manifest(
            signed_manifest,
            verified.payload,
            verified.publisher_key,
            source,
            persist_cache,
        )
        .await
    }

    async fn restore_cached_bridge_manifest(&self) -> Result<()> {
        let cache_path = self.bridge_manifest_cache_path();
        if !cache_path.exists() {
            return Ok(());
        }
        let json = std::fs::read_to_string(cache_path)?;
        // One entry per publisher; a single object means the file predates
        // multi-operator manifests.
        let cached = match serde_json::from_str::<CachedBridgeManifests>(&json) {
            Ok(CachedBridgeManifests::Many(documents)) => documents,
            Ok(CachedBridgeManifests::One(document)) => vec![document],
            Err(error) => return Err(ADAError::Json(error)),
        };

        let trusted_keys = self.trusted_manifest_public_keys();
        let mut dropped = 0usize;

        for signed_manifest in cached {
            let verified = match signed_manifest.verify_with_publisher(&trusted_keys) {
                Ok(verified) => verified,
                Err(error) => {
                    // Untrusted or tampered entry: drop it but keep the rest, so one
                    // bad manifest cannot take the whole bridge set down.
                    tracing::warn!("[manifest] cached manifest rejected: {}", error);
                    dropped += 1;
                    continue;
                }
            };

            // GAP-6: verify and check TTL before applying — stale manifests must not
            // remain active indefinitely after the operator rotates bridge configs.
            let payload = verified.payload;
            if payload.ttl_secs > 0 {
                let now_ms = unix_now_ms();
                if now_ms > payload.issued_at_ms.saturating_add(payload.ttl_secs * 1000) {
                    tracing::warn!(
                        "[manifest] cached manifest expired (issued_at_ms={}, ttl_secs={}) — skipping cache, fresh fetch required",
                        payload.issued_at_ms,
                        payload.ttl_secs
                    );
                    dropped += 1;
                    continue;
                }
            }

            self.apply_verified_bridge_manifest(
                signed_manifest,
                payload,
                verified.publisher_key,
                "cache",
                false,
            )
            .await?;
        }

        // Rewrite the cache when entries were dropped, so a rejected or expired
        // manifest is not re-evaluated on every launch.
        if dropped > 0 {
            self.persist_bridge_manifest_cache();
        }

        Ok(())
    }

    /// Fetch and install **every** configured manifest source.
    ///
    /// Manifests are additive: each reachable operator contributes its own bridges
    /// and a failure of one URL (censored, black-holed, misconfigured, or simply
    /// offline) must not prevent the others from being applied. The call fails only
    /// when no source could be installed at all.
    pub async fn fetch_bridge_manifest(&self) -> Result<()> {
        let urls = self.manifest_fetch_urls();
        if urls.is_empty() {
            return Err(ADAError::Bridge(
                "no bridge manifest URLs configured".into(),
            ));
        }

        // Bounded per-request budget: with several operators fetched in one pass, an
        // unreachable operator must not stall every manifest behind it.
        let client = reqwest::Client::builder()
            .use_rustls_tls()
            .timeout(std::time::Duration::from_secs(
                MANIFEST_IMPORT_TIMEOUT_SECS,
            ))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| ADAError::Bridge(format!("manifest client: {}", e)))?;

        let mut installed = 0usize;
        let mut last_error = None;

        for url in &urls {
            match self.fetch_manifest_from_source(&client, url).await {
                Ok(()) => installed += 1,
                Err(error) => {
                    tracing::debug!("[manifest] {} failed: {}", url, error);
                    last_error = Some(error);
                }
            }
        }

        if installed == 0 {
            return Err(
                last_error.unwrap_or_else(|| ADAError::Bridge("no manifest URL succeeded".into()))
            );
        }

        if urls.len() > 1 {
            let manifests_in_force = { self.bridge_manifests.read().len() };
            tracing::info!(
                "[manifest] bootstrap applied {} of {} source(s); {} manifest(s) in force",
                installed,
                urls.len(),
                manifests_in_force
            );
        }
        Ok(())
    }

    /// Install the manifest served by one URL, falling back to domain fronting when
    /// plain HTTPS is filtered.
    async fn fetch_manifest_from_source(&self, client: &reqwest::Client, url: &str) -> Result<()> {
        match Self::get_signed_manifest(client, url).await {
            Ok(signed_manifest) => {
                self.install_verified_bridge_manifest(signed_manifest, url, true)
                    .await
            }
            Err(plain_error) => {
                tracing::debug!("[manifest] plain HTTPS failed for {}: {}", url, plain_error);
                let mut last_error = plain_error;

                // Domain fronting: works when the manifest is hosted on a CDN whose
                // edge domains are in the whitelist (e.g. Cloudflare, Google).
                for &front_host in crate::bridge::domain_front::CDN_FRONT_HOSTS {
                    let text = match crate::bridge::domain_front::fetch_url_via_domain_front(
                        url, front_host,
                    )
                    .await
                    {
                        Ok(text) => text,
                        Err(error) => {
                            tracing::debug!(
                                "[manifest] domain-front failed (front={}): {}",
                                front_host,
                                error
                            );
                            continue;
                        }
                    };

                    let signed_manifest = match serde_json::from_str::<SignedBridgeManifest>(&text)
                        .map_err(ADAError::Json)
                    {
                        Ok(signed_manifest) => signed_manifest,
                        Err(error) => {
                            tracing::debug!(
                                "[manifest] fronted parse error (front={}): {}",
                                front_host,
                                error
                            );
                            last_error = error;
                            continue;
                        }
                    };

                    match self
                        .install_verified_bridge_manifest(
                            signed_manifest,
                            &format!("fronted:{}", front_host),
                            true,
                        )
                        .await
                    {
                        Ok(()) => {
                            tracing::info!(
                                "[manifest] bootstrap via domain-front ({}) succeeded for {}",
                                front_host,
                                url
                            );
                            return Ok(());
                        }
                        Err(error) => last_error = error,
                    }
                }

                Err(last_error)
            }
        }
    }

    /// GET one manifest URL and parse it as a signed manifest document (bounded to 512 KiB).
    async fn get_signed_manifest(
        client: &reqwest::Client,
        url: &str,
    ) -> Result<SignedBridgeManifest> {
        let parsed = validate_manifest_fetch_url(url)?;
        let response = client
            .get(parsed)
            .send()
            .await
            .map_err(|e| ADAError::Bridge(format!("manifest fetch {}: {}", url, e)))?
            .error_for_status()
            .map_err(|e| ADAError::Bridge(format!("manifest status: {}", e)))?;
        let text = read_bounded_http_text(response, MAX_MANIFEST_RESPONSE_BYTES).await?;
        serde_json::from_str::<SignedBridgeManifest>(&text).map_err(ADAError::Json)
    }

    pub async fn import_bridge_manifest_json(
        &self,
        manifest_json: &str,
        source: &str,
        trusted_public_key_hex: Option<&str>,
    ) -> Result<()> {
        let signed_manifest: SignedBridgeManifest = serde_json::from_str(manifest_json)?;
        let extra_key = trusted_public_key_hex
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .and_then(Self::parse_manifest_public_key_hex);

        if trusted_public_key_hex
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .is_some()
            && extra_key.is_none()
        {
            return Err(ADAError::Bridge(
                "manifest public key must be 32-byte hex".into(),
            ));
        }

        let trusted_keys = self.combined_trusted_manifest_public_keys(extra_key);
        let verified = signed_manifest.verify_with_publisher(&trusted_keys)?;
        self.apply_verified_bridge_manifest(
            signed_manifest,
            verified.payload,
            verified.publisher_key,
            source,
            true,
        )
        .await?;

        if let Some(key) = extra_key {
            if let Err(error) = self.persist_manifest_public_key(key) {
                tracing::warn!("persist manifest public key failed: {}", error);
            }
        }

        Ok(())
    }

    pub async fn import_bridge_manifest_url(
        &self,
        url: &str,
        trusted_public_key_hex: Option<&str>,
    ) -> Result<()> {
        let parsed_url = validate_manifest_fetch_url(url)?;
        let client = reqwest::Client::builder()
            .use_rustls_tls()
            .timeout(std::time::Duration::from_secs(MANIFEST_IMPORT_TIMEOUT_SECS))
            .connect_timeout(std::time::Duration::from_secs(10))
            .build()
            .map_err(|e| ADAError::Bridge(format!("manifest client: {}", e)))?;

        let response = client
            .get(parsed_url)
            .send()
            .await
            .map_err(|e| ADAError::Bridge(format!("manifest fetch {}: {}", url, e)))?
            .error_for_status()
            .map_err(|e| ADAError::Bridge(format!("manifest status: {}", e)))?;
        let body = read_bounded_http_text(response, MAX_MANIFEST_RESPONSE_BYTES).await?;

        self.import_bridge_manifest_json(&body, url, trusted_public_key_hex)
            .await?;

        if let Err(error) = self.persist_manifest_url(url) {
            tracing::warn!("persist manifest url failed: {}", error);
        }

        Ok(())
    }

    async fn current_transport_policy(
        &self,
        class: DeliveryClass,
        allow_local_offline_queue: bool,
    ) -> TransportPolicy {
        let has_bridges = !self.bridges.read().await.bridges().is_empty();
        let relay_only = self.relay_only_enabled();
        let profile = self.connection_profile();
        let require_live_delivery = matches!(class, DeliveryClass::CallSignaling);
        let allow_mailbox = has_bridges && !require_live_delivery;

        TransportPolicy {
            relay_only,
            allow_iroh: !relay_only,
            allow_bridge: has_bridges,
            allow_mailbox,
            allow_mailbox_pull: allow_mailbox && (relay_only || profile.enables_mailbox_pull()),
            allow_local_offline_queue: allow_local_offline_queue && !require_live_delivery,
            require_live_delivery,
        }
    }

    async fn current_route_capabilities(&self) -> RouteCapabilities {
        let bridge_ready = !self.bridges.read().await.bridges().is_empty();
        let router = TransportRouter::new(
            self.current_transport_policy(DeliveryClass::DirectMessage, true)
                .await,
        );
        router.capabilities(
            bridge_ready,
            self.bridge_listener_connected
                .load(std::sync::atomic::Ordering::Acquire),
            self.config.bridge.max_censored_attachment_bytes,
        )
    }

    async fn try_deliver_via_iroh(&self, peer: &PeerId, wire_bytes: Vec<u8>) -> bool {
        for _retry_attempt in 0..3 {
            let sent = {
                let guard = self.iroh.read().await;
                if let Some(iroh) = guard.as_ref() {
                    if iroh.is_connected(&peer.0).await {
                        if iroh.send(&peer.0, wire_bytes.clone()).await.is_ok() {
                            self.iroh_consecutive_failures.store(0, std::sync::atomic::Ordering::Relaxed);
                            return true;
                        }
                    }
                    if iroh.send(&peer.0, wire_bytes.clone()).await.is_ok() {
                        self.iroh_consecutive_failures.store(0, std::sync::atomic::Ordering::Relaxed);
                        return true;
                    }
                }
                false
            };
            if sent {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        }

        // iroh delivery failed — track consecutive failures.
        if self.online_peers.write().remove(&peer.0) {
            let peer_id = peer.clone();
            let tx = self.event_tx.clone();
            tokio::spawn(async move {
                let _ = tx.send(ADAEvent::PeerOffline(peer_id)).await;
            });
        }
        let prev = self.iroh_consecutive_failures.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if prev + 1 >= IROH_CONSECUTIVE_FAIL_THRESHOLD {
            tracing::warn!("iroh: {} consecutive send failures — emitting NetworkDisconnected", prev + 1);
            self.mark_connection_degraded();
            let _ = self.event_tx.send(ADAEvent::NetworkDisconnected).await;
        }
        false
    }
    async fn try_deliver_via_bridge(
        &self,
        peer: &PeerId,
        message_id: [u8; 16],
        wire_bytes: Vec<u8>,
        class: DeliveryClass,
        require_live_delivery: bool,
    ) -> Result<RoutedTransportOutcome> {
        let envelope = BridgeEnvelope {
            message_id,
            sender: self.identity.peer_id.0,
            recipient: peer.0,
            lane: BridgeDeliveryLane::from(class),
            wire_bytes,
            created_at_ms: unix_now_secs() as u64 * 1000,
            expires_at: crate::network::relay::next_offline_expiry_ts(),
        };
        let started_at = std::time::Instant::now();

        match self
            .try_deliver_via_framed_bridge(envelope.clone(), require_live_delivery, started_at)
            .await
        {
            Ok(outcome) => Ok(outcome),
            Err(framed_error) => match self
                .try_deliver_via_http_mailbox(envelope, require_live_delivery, started_at)
                .await
            {
                Ok(outcome) => Ok(outcome),
                Err(http_error) => Err(ADAError::Bridge(format!(
                    "bridge delivery failed; framed route: {}; http mailbox: {}",
                    framed_error, http_error
                ))),
            },
        }
    }

    async fn try_deliver_via_framed_bridge(
        &self,
        envelope: BridgeEnvelope,
        require_live_delivery: bool,
        started_at: std::time::Instant,
    ) -> Result<RoutedTransportOutcome> {
        let mut connected = self
            .bridges
            .write()
            .await
            .connect_via_best_transport()
            .await?;
        let wire_format = connected.bridge.wire_format;
        let register_auth = fresh_bridge_auth();
        let register_signature = self.identity.sign(&register_challenge(
            &self.identity.peer_id.0,
            &register_auth,
        )?);

        send_frame(
            &mut connected.connection,
            &BridgeFrame::Register {
                peer_id: self.identity.peer_id.0,
                signature: register_signature,
                listen_for_mailbox: false,
                auth: register_auth,
            },
            wire_format,
        )
        .await?;

        match recv_frame(&mut connected.connection, wire_format).await? {
            BridgeFrame::RegisterOk {
                bridge_fingerprint,
                bridge_signature,
                ..
            } => {
                verify_bridge_identity(
                    &connected.bridge.fingerprint,
                    &bridge_fingerprint,
                    &register_auth,
                    bridge_signature.as_deref(),
                )?;
            }
            BridgeFrame::Error { message } => {
                return Err(ADAError::Bridge(message));
            }
            other => {
                return Err(ADAError::Bridge(format!(
                    "unexpected bridge register response: {:?}",
                    other
                )));
            }
        }

        let message_id = envelope.message_id;
        send_frame(
            &mut connected.connection,
            &BridgeFrame::Push { envelope },
            wire_format,
        )
        .await?;

        match recv_frame(&mut connected.connection, wire_format).await? {
            BridgeFrame::PushAck {
                disposition,
                queue_depth,
            } => {
                let live_delivery = matches!(disposition, BridgePushDisposition::LiveBridge);
                if require_live_delivery && !live_delivery {
                    return Err(ADAError::Bridge(
                        "bridge route downgraded to mailbox while live delivery is required".into(),
                    ));
                }

                self.set_bridge_mailbox_depth(queue_depth);

                Ok(RoutedTransportOutcome::new(
                    message_id,
                    route_from_bridge_protocol(&connected.bridge.protocol, live_delivery),
                )
                .with_live_delivery(live_delivery)
                .with_queue_depth(queue_depth)
                .with_latency(started_at.elapsed().as_millis() as u64))
            }
            BridgeFrame::Error { message } => Err(ADAError::Bridge(message)),
            other => Err(ADAError::Bridge(format!(
                "unexpected bridge push response: {:?}",
                other
            ))),
        }
    }

    fn http_mailbox_url_for_bridge_path(bridge: &BridgeConfig, path: &str) -> Result<String> {
        let scheme = if bridge.insecure { "http" } else { "https" };
        let host = bridge.hostname.as_deref().unwrap_or(&bridge.address);
        let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
            format!("[{}]", host)
        } else {
            host.to_string()
        };
        let mut url = reqwest::Url::parse(&format!("{}://{}", scheme, host))
            .map_err(|e| ADAError::Bridge(format!("http mailbox URL: {}", e)))?;
        url.set_port(Some(bridge.port))
            .map_err(|_| ADAError::Bridge("http mailbox URL: invalid port".into()))?;
        url.set_path(path);
        Ok(url.to_string())
    }

    fn http_mailbox_url_for_bridge(bridge: &BridgeConfig) -> Result<String> {
        Self::http_mailbox_url_for_bridge_path(bridge, "/mailbox/push")
    }

    async fn http_mailbox_candidates(&self) -> Vec<BridgeConfig> {
        let mut candidates = self
            .bridges
            .read()
            .await
            .bridges()
            .iter()
            .filter(|bridge| bridge.is_active)
            .filter(|bridge| matches!(bridge.protocol, BridgeProtocol::WebSocketTLS))
            .cloned()
            .collect::<Vec<_>>();
        candidates.sort_by(|a, b| b.priority.cmp(&a.priority));
        candidates
    }

    fn http_mailbox_client() -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .use_rustls_tls()
            .timeout(std::time::Duration::from_secs(
                BRIDGE_HTTP_MAILBOX_TIMEOUT_SECS,
            ))
            .connect_timeout(std::time::Duration::from_secs(
                BRIDGE_HTTP_MAILBOX_TIMEOUT_SECS,
            ))
            .build()
            .map_err(|e| ADAError::Bridge(format!("http mailbox client: {}", e)))
    }

    async fn try_deliver_via_http_mailbox(
        &self,
        envelope: BridgeEnvelope,
        require_live_delivery: bool,
        started_at: std::time::Instant,
    ) -> Result<RoutedTransportOutcome> {
        let candidates = self.http_mailbox_candidates().await;
        let client = Self::http_mailbox_client()?;

        let mut last_error = None;
        for bridge in candidates {
            let url = Self::http_mailbox_url_for_bridge(&bridge)?;
            let auth = fresh_bridge_auth();
            let signature = self.identity.sign(&http_push_challenge(&envelope, &auth)?);
            let request = HttpPushRequest {
                sender: self.identity.peer_id.0,
                signature,
                auth,
                envelope: envelope.clone(),
            };

            let result = async {
                let response = client
                    .post(&url)
                    .json(&request)
                    .send()
                    .await
                    .map_err(|e| ADAError::Bridge(format!("http mailbox push {}: {}", url, e)))?
                    .error_for_status()
                    .map_err(|e| ADAError::Bridge(format!("http mailbox status {}: {}", url, e)))?;
                let response = response.json::<HttpPushResponse>().await.map_err(|e| {
                    ADAError::Bridge(format!("http mailbox response {}: {}", url, e))
                })?;
                let bridge_fingerprint = response.bridge_fingerprint.ok_or_else(|| {
                    ADAError::Bridge("http mailbox response missing bridge fingerprint".into())
                })?;
                verify_bridge_identity(
                    &bridge.fingerprint,
                    &bridge_fingerprint,
                    &auth,
                    response.bridge_signature.as_deref(),
                )?;
                let live_delivery =
                    matches!(response.disposition, BridgePushDisposition::LiveBridge);
                if require_live_delivery && !live_delivery {
                    return Err(ADAError::Bridge(
                        "http mailbox route downgraded to mailbox while live delivery is required"
                            .into(),
                    ));
                }
                self.set_bridge_mailbox_depth(response.queue_depth);
                Ok(
                    RoutedTransportOutcome::new(envelope.message_id, TransportRoute::MailboxBridge)
                        .with_live_delivery(live_delivery)
                        .with_queue_depth(response.queue_depth)
                        .with_latency(started_at.elapsed().as_millis() as u64),
                )
            }
            .await;

            match result {
                Ok(outcome) => {
                    self.bridges.write().await.mark_reachable(&bridge.id);
                    return Ok(outcome);
                }
                Err(error) => {
                    self.bridges.write().await.mark_failed(&bridge.id);
                    last_error = Some(error);
                }
            }
        }

        Err(last_error
            .unwrap_or_else(|| ADAError::Bridge("no HTTP mailbox bridge available".into())))
    }

    pub async fn poll_http_mailbox_once(&self) -> Result<u32> {
        let policy = self
            .current_transport_policy(DeliveryClass::MaintenanceRetry, false)
            .await;
        if !policy.allow_mailbox_pull {
            return Ok(0);
        }

        let candidates = self.http_mailbox_candidates().await;
        let client = Self::http_mailbox_client()?;
        let mut last_error = None;

        for bridge in candidates {
            let result = self.poll_http_mailbox_from_bridge(&client, &bridge).await;
            match result {
                Ok(handled) => {
                    self.bridges.write().await.mark_reachable(&bridge.id);
                    return Ok(handled);
                }
                Err(error) => {
                    self.bridges.write().await.mark_failed(&bridge.id);
                    last_error = Some(error);
                }
            }
        }

        Err(last_error
            .unwrap_or_else(|| ADAError::Bridge("no HTTP mailbox bridge available".into())))
    }

    async fn poll_http_mailbox_from_bridge(
        &self,
        client: &reqwest::Client,
        bridge: &BridgeConfig,
    ) -> Result<u32> {
        let peer_id = self.identity.peer_id.0;
        let auth = fresh_bridge_auth();
        let signature = self.identity.sign(&http_pull_challenge(&peer_id, &auth)?);
        let request = HttpPullRequest {
            peer_id,
            signature,
            auth,
        };
        let url = Self::http_mailbox_url_for_bridge_path(bridge, "/mailbox/pull")?;
        let response = client
            .post(&url)
            .json(&request)
            .send()
            .await
            .map_err(|e| ADAError::Bridge(format!("http mailbox pull {}: {}", url, e)))?
            .error_for_status()
            .map_err(|e| ADAError::Bridge(format!("http mailbox pull status {}: {}", url, e)))?;
        let response = response
            .json::<HttpPullResponse>()
            .await
            .map_err(|e| ADAError::Bridge(format!("http mailbox pull response {}: {}", url, e)))?;
        let bridge_fingerprint = response.bridge_fingerprint.ok_or_else(|| {
            ADAError::Bridge("http mailbox pull response missing bridge fingerprint".into())
        })?;
        verify_bridge_identity(
            &bridge.fingerprint,
            &bridge_fingerprint,
            &auth,
            response.bridge_signature.as_deref(),
        )?;

        let pulled_count = response.envelopes.len() as u32;
        self.set_bridge_mailbox_depth(pulled_count);

        let mut ack_ids = Vec::new();
        for envelope in response.envelopes {
            if envelope.recipient != peer_id {
                tracing::warn!(
                    "http mailbox delivered envelope for unexpected recipient: {}",
                    hex::encode(envelope.recipient)
                );
                continue;
            }
            match self.handle_bridge_delivery(envelope.clone()).await {
                Ok(()) => ack_ids.push(envelope.message_id),
                Err(error) => tracing::warn!("http mailbox delivery handling failed: {}", error),
            }
        }

        if ack_ids.is_empty() {
            return Ok(0);
        }

        let remaining = self
            .ack_http_mailbox(client, bridge, peer_id, ack_ids)
            .await?;
        self.set_bridge_mailbox_depth(remaining);
        Ok(pulled_count.saturating_sub(remaining))
    }

    async fn ack_http_mailbox(
        &self,
        client: &reqwest::Client,
        bridge: &BridgeConfig,
        peer_id: [u8; 32],
        message_ids: Vec<[u8; 16]>,
    ) -> Result<u32> {
        let auth = fresh_bridge_auth();
        let signature = self
            .identity
            .sign(&http_ack_challenge(&peer_id, &message_ids, &auth)?);
        let request = HttpAckRequest {
            peer_id,
            signature,
            auth,
            message_ids,
        };
        let url = Self::http_mailbox_url_for_bridge_path(bridge, "/mailbox/ack")?;
        let response = client
            .post(&url)
            .json(&request)
            .send()
            .await
            .map_err(|e| ADAError::Bridge(format!("http mailbox ack {}: {}", url, e)))?
            .error_for_status()
            .map_err(|e| ADAError::Bridge(format!("http mailbox ack status {}: {}", url, e)))?;
        let response = response
            .json::<HttpAckResponse>()
            .await
            .map_err(|e| ADAError::Bridge(format!("http mailbox ack response {}: {}", url, e)))?;
        let bridge_fingerprint = response.bridge_fingerprint.ok_or_else(|| {
            ADAError::Bridge("http mailbox ack response missing bridge fingerprint".into())
        })?;
        verify_bridge_identity(
            &bridge.fingerprint,
            &bridge_fingerprint,
            &auth,
            response.bridge_signature.as_deref(),
        )?;
        Ok(response.remaining)
    }

    async fn route_wire_with_policy(
        &self,
        peer: &PeerId,
        message_id: [u8; 16],
        wire_bytes: Vec<u8>,
        class: DeliveryClass,
        allow_local_offline_queue: bool,
    ) -> Result<RoutedTransportOutcome> {
        let policy = self
            .current_transport_policy(class, allow_local_offline_queue)
            .await;
        let bridge_ready = !self.bridges.read().await.bridges().is_empty();
        let router = TransportRouter::new(policy.clone());
        let mut last_error = None;
        let mut iroh_failed_before_bridge_success = false;

        for attempt in router.attempts(bridge_ready) {
            match attempt {
                RouteAttempt::LocalMesh => {
                    // We check if we have a BLE or Wifi Direct link established for this peer.
                    // If so, we emit `ADAEvent::SendViaLocalMesh` requesting Android
                    // to pump exactly `wire_bytes` over an open BLE socket, and return successfully.
                    if self.active_mesh_peers.read().contains(peer) {
                        let _ = self
                            .event_tx
                            .send(ADAEvent::SendViaLocalMesh {
                                peer: peer.clone(),
                                payload: wire_bytes.clone(),
                            })
                            .await;
                        return Ok(RoutedTransportOutcome::new(
                            message_id,
                            TransportRoute::LocalMesh,
                        ));
                    }
                }
                RouteAttempt::IrohLive => {
                    let started_at = std::time::Instant::now();
                    let quick_failover_enabled = bridge_ready && policy.allow_bridge;
                    if quick_failover_enabled {
                        match tokio::time::timeout(
                            tokio::time::Duration::from_millis(IROH_FAST_FAILOVER_TIMEOUT_MS),
                            self.try_deliver_via_iroh(peer, wire_bytes.clone()),
                        )
                        .await
                        {
                            Ok(true) => {
                                return Ok(RoutedTransportOutcome::new(
                                    message_id,
                                    TransportRoute::IrohLive,
                                )
                                .with_live_delivery(true)
                                .with_latency(started_at.elapsed().as_millis() as u64));
                            }
                            Ok(false) => {
                                iroh_failed_before_bridge_success = true;
                            }
                            Err(_) => {
                                self.mark_connection_degraded();
                                iroh_failed_before_bridge_success = true;
                                last_error = Some(ADAError::Network(
                                    "iroh quick attempt timed out; switching to bridge".into(),
                                ));
                            }
                        }
                    } else if self.try_deliver_via_iroh(peer, wire_bytes.clone()).await {
                        return Ok(RoutedTransportOutcome::new(
                            message_id,
                            TransportRoute::IrohLive,
                        )
                        .with_live_delivery(true)
                        .with_latency(started_at.elapsed().as_millis() as u64));
                    } else {
                        iroh_failed_before_bridge_success = true;
                    }
                }
                RouteAttempt::Bridge => {
                    match self
                        .try_deliver_via_bridge(
                            peer,
                            message_id,
                            wire_bytes.clone(),
                            class,
                            policy.require_live_delivery,
                        )
                        .await
                    {
                        Ok(outcome) => {
                            if iroh_failed_before_bridge_success {
                                self.mark_connection_recovering();
                                self.record_false_online_detected();
                            }
                            return Ok(outcome);
                        }
                        Err(error) => last_error = Some(error),
                    }
                }
                RouteAttempt::LocalOfflineQueue => {
                    let queue_depth =
                        self.queue_offline_message(peer, message_id, wire_bytes.clone())?;
                    // Stage 4: Also persist into off-grid DTN Store-and-Forward queue (24h TTL)
                    // so when the contact comes into local radio range (BeaconV2), the bundle
                    // is delivered over BLE/Wi-Fi Aware/LAN Mesh and purged upon link-layer ACK.
                    let dtn_msg_id = u16::from_be_bytes([message_id[0], message_id[1]]);
                    self.mesh_radio_router.enqueue_dtn(
                        peer.0,
                        dtn_msg_id,
                        bytes::Bytes::from(wire_bytes.clone()),
                        std::time::Duration::from_secs(24 * 3600),
                    );
                    return Ok(RoutedTransportOutcome::new(
                        message_id,
                        TransportRoute::OfflineQueue,
                    )
                    .with_queue_depth(queue_depth));
                }
            }
        }

        Err(last_error.unwrap_or_else(|| ADAError::Network("no transport route available".into())))
    }

    /// Attempt to deliver pre-serialised wire bytes via iroh QUIC.
    /// Returns `true` if the transport succeeded.
    async fn try_deliver_wire(&self, peer: &PeerId, wire_bytes: Vec<u8>) -> bool {
        if self.relay_only_enabled() {
            tracing::info!(
                target: "ada.network",
                peer = %peer,
                bytes = wire_bytes.len(),
                "relay_only active: skipping live iroh delivery"
            );
            return false;
        }

        self.try_deliver_via_iroh(peer, wire_bytes).await
    }

    pub async fn send_message(&self, msg: Message) -> Result<[u8; 16]> {
        let (peer, wire_bytes, id) = self.prepare_message(msg).await?;
        match self
            .route_wire_with_policy(&peer, id, wire_bytes, DeliveryClass::DirectMessage, true)
            .await
        {
            Ok(outcome) => {
                tracing::info!(
                    target: "ada.network",
                    peer = %peer,
                    route = outcome.route.as_str(),
                    queue_depth = outcome.queue_depth,
                    latency_ms = outcome.latency_ms,
                    live_delivery = outcome.live_delivery,
                    "message delivery outcome"
                );
                if !matches!(outcome.route, TransportRoute::OfflineQueue) {
                    let _ = self.messages.update_status(&id, MessageStatus::Sent);
                    let _ = self
                        .event_tx
                        .send(ADAEvent::MessageStatusChanged {
                            message_id: id,
                            status: MessageStatus::Sent,
                        })
                        .await;
                }
                self.publish_transport_outcome(
                    id,
                    outcome.route.as_str(),
                    outcome.queue_depth,
                    outcome.latency_ms,
                )
                .await;
            }
            Err(e) => {
                let reason = format!("transport delivery failed: {}", e);
                tracing::error!(
                    target: "ada.network",
                    peer = %peer,
                    error = %reason,
                    "message delivery failed"
                );
                let _ = self
                    .messages
                    .update_status(&id, MessageStatus::Failed(reason.clone()));
                let _ = self
                    .event_tx
                    .send(ADAEvent::MessageStatusChanged {
                        message_id: id,
                        status: MessageStatus::Failed(reason.clone()),
                    })
                    .await;
                self.publish_transport_outcome(id, TransportRoute::Failed.as_str(), None, None)
                    .await;
                return Err(ADAError::Network(reason));
            }
        }
        Ok(id)
    }

    fn build_sync_request_payload(
        &self,
        peer: &PeerId,
    ) -> (Option<u64>, Vec<[u8; 16]>, Option<u64>, Option<u32>) {
        let conv = ConversationId::Direct(peer.clone());
        let cursor_before_ts = self
            .sync_peer_cursor_before_ts
            .read()
            .get(&peer.0)
            .copied()
            .flatten();
        let recent = self
            .messages
            .get_messages(&conv, cursor_before_ts, SYNC_KNOWN_IDS_MAX);
        let latest_message_ts = recent.iter().map(|m| m.timestamp).max();
        let known_message_ids = if cursor_before_ts.is_some() {
            // Cursor mode should stay lightweight for very large dialogs.
            Vec::new()
        } else {
            recent.iter().map(|m| m.id).collect::<Vec<_>>()
        };
        (
            latest_message_ts,
            known_message_ids,
            cursor_before_ts,
            Some(SYNC_MESSAGES_PER_RESPONSE_MAX as u32),
        )
    }

    fn build_sync_response_payload(
        &self,
        peer: &PeerId,
        latest_message_ts: Option<u64>,
        known_message_ids: &[[u8; 16]],
        cursor_before_ts: Option<u64>,
        max_messages: Option<u32>,
    ) -> (Vec<Message>, bool, Option<u64>) {
        let conv = ConversationId::Direct(peer.clone());
        let known = known_message_ids
            .iter()
            .copied()
            .collect::<std::collections::HashSet<[u8; 16]>>();

        let limit = max_messages
            .unwrap_or(SYNC_MESSAGES_PER_RESPONSE_MAX as u32)
            .clamp(1, SYNC_MESSAGES_PER_RESPONSE_MAX as u32) as usize;

        let mut candidates =
            self.messages
                .get_messages(&conv, cursor_before_ts, SYNC_MESSAGES_SCAN_WINDOW);
        candidates.retain(|m| {
            let is_unknown_id = !known.contains(&m.id);
            let is_newer_than_peer = latest_message_ts
                .map(|latest| m.timestamp > latest)
                .unwrap_or(true);
            is_unknown_id || is_newer_than_peer
        });
        paginate_sync_candidates(candidates, limit)
    }

    async fn send_sync_response_to_peer(
        &self,
        peer: &PeerId,
        messages: Vec<Message>,
        has_more: bool,
        next_cursor_before_ts: Option<u64>,
    ) {
        let msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::SyncResponse {
                messages,
                has_more,
                next_cursor_before_ts,
            },
        );
        let (peer_id, wire_bytes, msg_id) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("sync response prepare failed for {}: {}", peer, e);
                return;
            }
        };

        if let Err(e) = self
            .route_wire_with_policy(
                &peer_id,
                msg_id,
                wire_bytes,
                DeliveryClass::MaintenanceRetry,
                false,
            )
            .await
        {
            tracing::debug!("sync response delivery failed for {}: {}", peer, e);
        } else {
            self.sync_rounds_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    async fn request_peer_sync(&self, peer: &PeerId, force: bool) {
        let now_ms = unix_now_ms();
        if !force {
            let last = self
                .sync_last_request_ms
                .read()
                .get(&peer.0)
                .copied()
                .unwrap_or(0);
            if now_ms.saturating_sub(last) < SYNC_REQUEST_COOLDOWN_MS {
                return;
            }
        }

        {
            let mut map = self.sync_last_request_ms.write();
            map.insert(peer.0, now_ms);
        }

        let (latest_message_ts, known_message_ids, cursor_before_ts, max_messages) =
            self.build_sync_request_payload(peer);
        let msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::SyncRequest {
                latest_message_ts,
                known_message_ids,
                cursor_before_ts,
                max_messages,
            },
        );
        let (peer_id, wire_bytes, msg_id) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("sync request prepare failed for {}: {}", peer, e);
                return;
            }
        };

        if let Err(e) = self
            .route_wire_with_policy(
                &peer_id,
                msg_id,
                wire_bytes,
                DeliveryClass::MaintenanceRetry,
                false,
            )
            .await
        {
            tracing::debug!("sync request delivery failed for {}: {}", peer, e);
        } else {
            self.sync_rounds_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    async fn apply_sync_response_from_peer(&self, peer: &PeerId, messages: Vec<Message>) -> usize {
        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
        const MAX_TEXT_BYTES: usize = 64 * 1024;

        let mut inserted = 0usize;
        let mut duplicates = 0usize;
        let conv = ConversationId::Direct(peer.clone());

        if messages.len() > SYNC_MESSAGES_PER_RESPONSE_MAX {
            tracing::warn!(
                "sync response from {} exceeds max batch size ({} > {}) — truncating",
                peer,
                messages.len(),
                SYNC_MESSAGES_PER_RESPONSE_MAX
            );
        }

        for mut synced in messages.into_iter().take(SYNC_MESSAGES_PER_RESPONSE_MAX) {
            if self.messages.get_message_by_id(&synced.id).is_some() {
                duplicates = duplicates.saturating_add(1);
                continue;
            }

            // 1. Direct conversation only — reject group messages smuggled via DM SyncResponse.
            if synced.group_id.is_some() {
                tracing::warn!("sync: rejecting group message smuggled in DM SyncResponse from {}", peer);
                continue;
            }

            // 2. Ownership binding: message must belong strictly to (self <-> peer).
            let from_peer_to_me =
                synced.sender == *peer && synced.recipient.as_ref() == Some(&self.identity.peer_id);
            let from_me_to_peer =
                synced.sender == self.identity.peer_id && synced.recipient.as_ref() == Some(peer);
            if !from_peer_to_me && !from_me_to_peer {
                tracing::warn!(
                    "sync: rejecting message with unauthorized sender/recipient from {}",
                    peer
                );
                continue;
            }

            // 3. Restrict to safe syncable message kinds + enforce text payload size limits.
            let kind_allowed = match &synced.kind {
                MessageKind::Text(s) => s.len() <= MAX_TEXT_BYTES,
                MessageKind::Edit { new_text, .. } => new_text.len() <= MAX_TEXT_BYTES,
                MessageKind::Reaction { emoji, .. } => emoji.len() <= 64,
                MessageKind::File { .. } | MessageKind::BlobRef { .. } => true,
                MessageKind::Call(crate::messaging::types::CallEvent::Invite { .. }) => true,
                _ => false,
            };
            if !kind_allowed {
                tracing::warn!("sync: rejecting disallowed or oversized message kind from {}", peer);
                continue;
            }

            // 4. Unconditional Ed25519 signature verification against `synced.sender`.
            let sig_ok = (|| -> bool {
                let Ok(vk) = VerifyingKey::from_bytes(&synced.sender.0) else {
                    return false;
                };
                let Ok(sig_bytes): std::result::Result<[u8; 64], _> =
                    synced.signature.as_slice().try_into()
                else {
                    return false;
                };
                let sig = Signature::from_bytes(&sig_bytes);
                vk.verify(&synced.bytes_to_sign(), &sig).is_ok()
            })();
            if !sig_ok {
                tracing::warn!(
                    "sync: rejecting forged/unsigned message {} claimed from {} in SyncResponse from {}",
                    hex::encode(synced.id),
                    synced.sender,
                    peer
                );
                continue;
            }

            // 5. For Edit messages, verify that `synced.sender` is the original author of `target_msg_id`.
            if let MessageKind::Edit { target_msg_id, .. } = &synced.kind {
                let author_matches = self
                    .messages
                    .get_message_by_id(target_msg_id)
                    .map(|target| target.sender == synced.sender)
                    .unwrap_or(false);
                if !author_matches {
                    tracing::warn!(
                        "sync: rejecting unauthorized Edit for target {} from {} in SyncResponse",
                        hex::encode(target_msg_id),
                        synced.sender
                    );
                    continue;
                }
                if self
                    .messages
                    .save_hidden_message(&conv, synced.clone())
                    .is_ok()
                {
                    inserted = inserted.saturating_add(1);
                    let _ = self
                        .event_tx
                        .send(ADAEvent::MessageEdited {
                            target_message_id: *target_msg_id,
                        })
                        .await;
                }
                continue;
            }

            if synced.sender == *peer {
                synced.status = MessageStatus::Delivered;
            }

            if self
                .messages
                .save_message_with_unread(&conv, synced.clone(), synced.sender == *peer)
                .is_ok()
            {
                inserted = inserted.saturating_add(1);
                if synced.sender == *peer {
                    let _ = self.event_tx.send(ADAEvent::MessageReceived(synced)).await;
                }
            }
        }

        self.sync_messages_applied_total
            .fetch_add(inserted as u64, std::sync::atomic::Ordering::Relaxed);
        self.sync_duplicates_skipped_total
            .fetch_add(duplicates as u64, std::sync::atomic::Ordering::Relaxed);
        self.connection_resync_backlog_count
            .store(inserted as u64, std::sync::atomic::Ordering::Release);

        inserted
    }

    /// Send an encrypted message to a group (unicast fan-out via iroh)
    pub async fn send_group_message(&self, msg: Message) -> Result<[u8; 16]> {
        self.send_group_message_internal(msg, true).await
    }

    async fn send_group_hidden_message(&self, msg: Message) -> Result<[u8; 16]> {
        self.send_group_message_internal(msg, false).await
    }

    async fn send_group_message_internal(
        &self,
        mut msg: Message,
        visible: bool,
    ) -> Result<[u8; 16]> {
        let group_id = msg.group_id.ok_or(ADAError::Group("No group ID".into()))?;
        let id = msg.id;

        msg.signature = self.identity.sign(&msg.bytes_to_sign());
        let plaintext = bincode::serialize(&msg).map_err(ADAError::Serialization)?;

        // Encrypt with Sender Key
        let encrypted = self.groups.encrypt_group_message(group_id, &plaintext)?;

        // Store — always store before attempting delivery so the message is
        // visible in the UI regardless of network state.
        let conv = ConversationId::Group(group_id);
        if visible {
            self.messages.save_message_with_unread(&conv, msg, false)?;
        } else {
            self.messages.save_hidden_message(&conv, msg)?;
        }

        // Fan-out via iroh unicast to each group member (excluding ourselves).
        // Each member gets an independent delivery attempt; unreachable members
        // are queued in the offline relay for automatic retry (same as DMs).
        let envelope = WireEnvelope::Group(encrypted);
        let wire_bytes = bincode::serialize(&envelope).map_err(ADAError::Serialization)?;
        let members = self
            .groups
            .get_group(&group_id)
            .map(|g| {
                g.members
                    .iter()
                    .map(|m| m.peer_id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let mut broadcasted_via_gossip = false;
        if let Some(gossip) = self.gossip.read().await.as_ref() {
            let seq = gossip.next_sequence(&group_id);
            gossip.record_sent_chat(&group_id, seq, wire_bytes.clone());
            if gossip.is_subscribed(&group_id).await && gossip.neighbor_count(&group_id).await > 0 {
                let payload = crate::network::gossip::GossipPayload::ChatMessage {
                    ciphertext: wire_bytes.clone(),
                    sequence_number: seq,
                };
                match gossip.broadcast(&group_id, payload).await {
                    Ok(()) => {
                        broadcasted_via_gossip = true;
                        tracing::debug!(
                            "Group message {} (seq={}) broadcasted via iroh-gossip for group {}",
                            hex::encode(id),
                            seq,
                            hex::encode(group_id)
                        );
                    }
                    Err(e) => {
                        tracing::warn!(
                            "iroh-gossip broadcast failed for group {}: {}, falling back to unicast fan-out",
                            hex::encode(group_id),
                            e
                        );
                    }
                }
            }
        }

        // Always fan out via unicast/offline queue to members who are not confirmed online
        // (or to all members if gossip had 0 connected neighbors / failed).
        let online_snapshot = self.online_peers.read().clone();
        for member_peer in &members {
            if member_peer == &self.identity.peer_id {
                continue;
            }
            if broadcasted_via_gossip && online_snapshot.contains(&member_peer.0) {
                continue;
            }
            self.deliver_wire(member_peer, id, wire_bytes.clone()).await;
        }

        Ok(id)
    }

    /// Subscribes to the gossip overlay topic for the specified group if not already subscribed.
    pub async fn ensure_group_gossip_subscribed(&self, group_id: [u8; 16]) -> Result<()> {
        let gossip = self.gossip.read().await.clone();
        let Some(gossip) = gossip else {
            return Ok(());
        };
        if gossip.is_subscribed(&group_id).await {
            return Ok(());
        }
        let bootstrap_peers: Vec<[u8; 32]> = self
            .groups
            .get_group(&group_id)
            .map(|g| g.members.iter().map(|m| m.peer_id.0).collect())
            .unwrap_or_default();
        gossip
            .subscribe_group(group_id, bootstrap_peers)
            .await
            .map_err(|e| ADAError::Network(e.to_string()))
    }

    /// Dispatches verified gossip envelopes received from the overlay.
    async fn handle_gossip_envelope(&self, envelope: crate::network::gossip::GossipEnvelope) {
        let sender_peer = PeerId(envelope.sender_peer_id);
        if !self.groups.is_member(&envelope.group_id, &sender_peer) {
            tracing::warn!(
                "gossip: dropping envelope for group {} from non-member {}",
                hex::encode(envelope.group_id),
                sender_peer
            );
            return;
        }

        match envelope.payload {
            crate::network::gossip::GossipPayload::ChatMessage {
                ciphertext,
                sequence_number,
            } => {
                if let Some(gossip) = self.gossip.read().await.as_ref() {
                    if let Some((from_seq, to_seq)) = gossip.observe_incoming_seq(
                        &envelope.group_id,
                        &envelope.sender_peer_id,
                        sequence_number,
                    ) {
                        tracing::debug!(
                            "gossip gap detected for group {} sender {} missing [{}..={}]",
                            hex::encode(envelope.group_id),
                            sender_peer,
                            from_seq,
                            to_seq
                        );
                        let _ = gossip
                            .broadcast(
                                &envelope.group_id,
                                crate::network::gossip::GossipPayload::GapRepairRequest {
                                    target_sender: envelope.sender_peer_id,
                                    from_seq,
                                    to_seq,
                                },
                            )
                            .await;
                    }
                }
                if let Ok(wire_env) = bincode::deserialize::<WireEnvelope>(&ciphertext) {
                    if let WireEnvelope::Group(skm) = wire_env {
                        self.receive_group_wire(envelope.sender_peer_id, skm).await;
                    }
                }
            }
            crate::network::gossip::GossipPayload::GapRepairRequest {
                target_sender,
                from_seq,
                to_seq,
            } => {
                if target_sender == self.identity.peer_id.0 {
                    if let Some(gossip) = self.gossip.read().await.as_ref() {
                        let messages = gossip.collect_gap_repair(&envelope.group_id, from_seq, to_seq);
                        if !messages.is_empty() {
                            let _ = gossip
                                .broadcast(
                                    &envelope.group_id,
                                    crate::network::gossip::GossipPayload::GapRepairResponse {
                                        origin_sender: self.identity.peer_id.0,
                                        messages,
                                    },
                                )
                                .await;
                        }
                    }
                }
            }
            crate::network::gossip::GossipPayload::GapRepairResponse {
                origin_sender,
                messages,
            } => {
                let origin_peer = PeerId(origin_sender);
                if !self.groups.is_member(&envelope.group_id, &origin_peer) {
                    return;
                }
                for (_seq, ciphertext) in messages
                    .into_iter()
                    .take(crate::network::gossip::GOSSIP_GAP_REPAIR_MAX_BATCH)
                {
                    if let Ok(WireEnvelope::Group(skm)) =
                        bincode::deserialize::<WireEnvelope>(&ciphertext)
                    {
                        self.receive_group_wire(origin_sender, skm).await;
                    }
                }
            }
            crate::network::gossip::GossipPayload::SenderKeyDistribution { .. } => {
                tracing::warn!(
                    "gossip: rejecting forbidden cleartext SenderKeyDistribution in group {} from {}",
                    hex::encode(envelope.group_id),
                    sender_peer
                );
            }
            crate::network::gossip::GossipPayload::CallSignal(signal) => {
                self.handle_group_call_signal(envelope.group_id, envelope.sender_peer_id, signal)
                    .await;
            }
            crate::network::gossip::GossipPayload::Presence { status } => {
                tracing::debug!(
                    "Gossip presence for peer {} in group {}: status {}",
                    hex::encode(envelope.sender_peer_id),
                    hex::encode(envelope.group_id),
                    status
                );
                if status == 1 {
                    let changed = self.online_peers.write().insert(envelope.sender_peer_id);
                    if changed {
                        let _ = self.event_tx.send(ADAEvent::PeerOnline(sender_peer)).await;
                    }
                } else if status == 0 {
                    let changed = self.online_peers.write().remove(&envelope.sender_peer_id);
                    if changed {
                        let _ = self.event_tx.send(ADAEvent::PeerOffline(sender_peer)).await;
                    }
                }
            }
        }
    }

    /// Handles call signaling messages disseminated via gossip.
    ///
    /// Security: SDP Offers, Answers, and ICE candidates contain IP/port/DTLS
    /// metadata and MUST travel strictly over pairwise E2EE DMs (`CallEvent`),
    /// never over cleartext gossip broadcast.
    async fn handle_group_call_signal(
        &self,
        group_id: [u8; 16],
        sender: [u8; 32],
        signal: crate::network::gossip::GroupCallSignal,
    ) {
        use crate::network::gossip::GroupCallSignal;
        let sender_peer = PeerId(sender);
        if !self.groups.is_member(&group_id, &sender_peer) {
            return;
        }
        match signal {
            GroupCallSignal::JoinRequest { call_id } => {
                if let Some(room) = self.get_group_call_room_for_call(call_id) {
                    if room.participants.len() >= crate::network::gossip::MAX_GROUP_CALL_PARTICIPANTS
                    {
                        tracing::warn!(
                            "Group call {} reached maximum participants limit (6). Rejecting join from {}",
                            hex::encode(call_id),
                            hex::encode(sender)
                        );
                        return;
                    }
                }
                tracing::info!(
                    "Group call join request received from {} for call {}",
                    hex::encode(sender),
                    hex::encode(call_id)
                );
            }
            GroupCallSignal::Offer { .. }
            | GroupCallSignal::Answer { .. }
            | GroupCallSignal::IceCandidate { .. } => {
                tracing::warn!(
                    "gossip: rejecting cleartext SDP/ICE group call signal from {} — use pairwise E2EE DM CallEvent",
                    hex::encode(sender)
                );
            }
            GroupCallSignal::MediaState {
                call_id,
                audio_muted,
                video_muted,
                screenshare,
            } => {
                tracing::debug!(
                    "Group call media state update for peer {} in call {}: audio_muted={}, video_muted={}, screenshare={}",
                    hex::encode(sender),
                    hex::encode(call_id),
                    audio_muted,
                    video_muted,
                    screenshare
                );
            }
            GroupCallSignal::Leave { call_id } => {
                // Only emit CallStateChanged if the sender belongs to this group call room or peer call.
                let is_room_participant = self
                    .get_group_call_room_for_call(call_id)
                    .map(|r| r.group_id == group_id && r.participants.contains(&sender_peer))
                    .unwrap_or(false);
                let is_direct_call_peer = self.call_mgr.verify_call_peer(call_id, &sender_peer).await;
                if !is_room_participant && !is_direct_call_peer {
                    tracing::warn!(
                        "gossip: dropping unauthorized GroupCallSignal::Leave for call {} from {}",
                        hex::encode(call_id),
                        sender_peer
                    );
                    return;
                }
                tracing::info!(
                    "Peer {} left group call {}",
                    hex::encode(sender),
                    hex::encode(call_id)
                );
                let ended_state = crate::media::call::CallState::Ended {
                    duration_secs: 0,
                    reason: crate::media::call::EndReason::HungUp,
                };
                let _ = self
                    .event_tx
                    .send(ADAEvent::CallStateChanged {
                        call_id,
                        peer: sender_peer,
                        has_video: false,
                        state: ended_state,
                        answer_sdp: None,
                    })
                    .await;
            }
            GroupCallSignal::ParticipantList { .. } => {}
        }
    }

    /// Process an incoming encrypted wire message (called by network layer)
    pub async fn receive_encrypted_wire(&self, wire: EncryptedWire) -> Result<()> {
        if wire.recipient != self.identity.peer_id {
            return Err(ADAError::Message(
                "EncryptedWire recipient does not match local identity".into(),
            ));
        }

        // C-2 fix: if the sender targeted one of our incognito ephemeral IKs
        // (wire.target_ik_public is set and matches an entry in ephemeral_aliases),
        // look up the corresponding ephemeral secret and pass it to decrypt_from_validated
        // so the X3DH shared secret matches what the sender computed.
        let ik_override: Option<x25519_dalek::StaticSecret> =
            wire.target_ik_public.and_then(|target| {
                let aliases = self.ephemeral_aliases.read();
                let conv = aliases.get(&target)?;
                let peer_b64 = match conv {
                    crate::messaging::store::ConversationId::Direct(p) => p.to_base64(),
                    _ => return None,
                };
                let kv_key = format!("incognito/ik/{}", peer_b64);
                let mut bytes = self.id_store.kv().get(&kv_key)?;
                let arr: std::result::Result<[u8; 32], _> = bytes.as_slice().try_into();
                use zeroize::Zeroize;
                bytes.zeroize();
                arr.ok().map(x25519_dalek::StaticSecret::from)
            });

        // Look up sender bundle & pinned IK record before transactional decrypt.
        let sender_bundle = self.id_store.load_peer_bundle(&wire.sender)?;
        let expected_sender_ik: Option<[u8; 32]> = self
            .contact_key_record(&wire.sender)
            .and_then(|rec| hex::decode(&rec.ik_hex).ok())
            .and_then(|bytes| bytes.try_into().ok());
        let require_pq = self.sessions.is_session_pq(&wire.sender)
            || sender_bundle
                .as_ref()
                .map(|b| b.pq_spk_public.is_some())
                .unwrap_or(false);

        let local_peer_id = self.identity.peer_id.clone();
        let expected_wire_sender = wire.sender.clone();
        let msg: Message = {
            let mut prekeys = self.prekeys.write().await;
            let policy = crate::messaging::session::DecryptPolicy {
                ik_override: ik_override.as_ref(),
                expected_sender_ik,
                require_pq,
            };
            self.sessions
                .decrypt_from_validated(&wire, &mut prekeys, policy, |plaintext| {
                    let msg: Message = bincode::deserialize(plaintext)
                        .map_err(|e| ADAError::Message(format!("Deserialize: {}", e)))?;

                    // ── Strict wire/inner sender & recipient binding ──
                    // Prevents a malicious peer from signing a valid Message with
                    // their own key and smuggling it inside another peer's DM lane
                    // (or spoofing a different recipient/group_id).
                    if msg.sender != expected_wire_sender {
                        return Err(ADAError::InvalidSignature);
                    }
                    if msg.recipient.as_ref() != Some(&local_peer_id) {
                        return Err(ADAError::Message(
                            "DM message recipient does not match local identity".into(),
                        ));
                    }
                    if msg.group_id.is_some() {
                        return Err(ADAError::Message(
                            "Group message rejected on DM wire lane".into(),
                        ));
                    }

                    // ── Validate timestamp window ──
                    let now = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    let min_ts = now.saturating_sub(
                        crate::network::relay::OFFLINE_MESSAGE_TTL_SECS
                            + MESSAGE_TIMESTAMP_PAST_GRACE_SECS,
                    );
                    let max_ts = now.saturating_add(MESSAGE_TIMESTAMP_FUTURE_SKEW_SECS);
                    if msg.timestamp < min_ts || msg.timestamp > max_ts {
                        return Err(ADAError::Message(format!(
                            "Message timestamp out of acceptable range: {}",
                            msg.timestamp
                        )));
                    }

                    // ── Validate payload sizes to prevent OOM ──
                    const MAX_TEXT_BYTES: usize = 64 * 1024; // 64 KiB
                    if let MessageKind::Text(ref s) = msg.kind {
                        if s.len() > MAX_TEXT_BYTES {
                            return Err(ADAError::Message(
                                "Text message exceeds maximum allowed size".into(),
                            ));
                        }
                    }

                    // ── Unconditional Ed25519 signature verification BEFORE session commit ──
                    {
                        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
                        let vk = VerifyingKey::from_bytes(&msg.sender.0)
                            .map_err(|_| ADAError::InvalidSignature)?;
                        let sig_bytes: [u8; 64] = msg
                            .signature
                            .as_slice()
                            .try_into()
                            .map_err(|_| ADAError::InvalidSignature)?;
                        let sig = Signature::from_bytes(&sig_bytes);
                        vk.verify(&msg.bytes_to_sign(), &sig)
                            .map_err(|_| ADAError::InvalidSignature)?;
                    }

                    Ok(msg)
                })?
        };

        // ── 9.15 Replay protection: reject messages whose ID we have already stored.
        if self.messages.get_message_by_id(&msg.id).is_some() {
            tracing::debug!(
                "replay: dropping duplicate message id={}",
                hex::encode(msg.id)
            );
            return Ok(());
        }

        // Store the message strictly under the authenticated Direct conversation.
        let conv = ConversationId::Direct(msg.sender.clone());

        // Ensure conversation has a display_name. If we haven't scanned the sender's
        // QR yet, fall back to a truncated peer_id so the conversation list isn't blank.
        let display_name = sender_bundle
            .as_ref()
            .map(|b| b.display_name.as_str())
            .filter(|n| !n.is_empty())
            .map(|n| n.to_string())
            .unwrap_or_else(|| {
                let b64 = wire.sender.to_base64();
                format!("{}…", &b64[..8.min(b64.len())])
            });
        // Only persist and notify for user-visible messages.
        // Call signalling (Answer, Candidate, IceRestartOffer, Hangup) are NOT saved
        // — they produce 5-15 phantom "📞 call" entries per call. Only Invite saved.
        // IrohHint is internal-only and must NOT create a conversation entry (would
        // appear as a phantom empty conversation in the list).
        let should_save = match &msg.kind {
            MessageKind::Text(_)
            | MessageKind::File { .. }
            | MessageKind::BlobRef { .. }
            | MessageKind::GroupInvite { .. }
            | MessageKind::Reaction { .. } => true,
            MessageKind::Call(e) => matches!(e, crate::messaging::types::CallEvent::Invite { .. }),
            _ => false,
        };
        if should_save {
            // Update conversation metadata only for user-visible messages so that
            // internal protocol messages (IrohHint, ICE candidates, etc.) don't
            // create phantom empty conversations in the UI.
            self.messages.upsert_conversation(&conv, &display_name);
            // Fix: received messages must be stored with Delivered status, not the
            // sender's initial Sending status.  Without this every received message
            // shows a "sending" spinner on the recipient's screen.
            let mut msg_to_save = msg.clone();
            msg_to_save.status = MessageStatus::Delivered;
            self.messages
                .save_message_with_unread(&conv, msg_to_save, true)?;
            let _ = self
                .event_tx
                .send(ADAEvent::MessageReceived(msg.clone()))
                .await;
        }

        // Sender is reachable (they just sent us something) — drain any queued
        // outbound messages for them without waiting for the 60 s maintenance cycle.
        self.flush_offline_queue_for(&wire.sender).await;

        // Handle protocol messages
        match &msg.kind {
            MessageKind::Call(call_event) => {
                let ev_name = match call_event {
                    crate::messaging::types::CallEvent::Invite { .. } => "Invite",
                    crate::messaging::types::CallEvent::Answer { .. } => "Answer",
                    crate::messaging::types::CallEvent::Candidate { .. } => "Candidate",
                    crate::messaging::types::CallEvent::Hangup { .. } => "Hangup",
                    crate::messaging::types::CallEvent::IceRestartOffer { .. } => "IceRestartOffer",
                };
                tracing::info!(
                    "call message received: {} from {}",
                    ev_name,
                    hex::encode(wire.sender.0)
                );
                self.handle_incoming_call_event(wire.sender.clone(), call_event.clone())
                    .await;
            }
            MessageKind::File {
                file_id,
                name,
                size,
                mime_type,
                checksum,
                encryption_key,
                chunk_count,
            } => {
                // Peer is announcing an incoming file transfer — validate & accept it.
                let meta = crate::transfer::TransferMeta {
                    id: *file_id,
                    peer: msg.sender.clone(),
                    file_name: name.clone(),
                    file_size: *size,
                    mime_type: mime_type.clone(),
                    checksum: *checksum,
                    encryption_key: *encryption_key,
                    chunk_count: *chunk_count,
                    chunk_size: crate::CHUNK_SIZE as u32,
                    is_outbound: false,
                };
                if let Err(e) = self.transfer_mgr.accept_transfer(meta).await {
                    tracing::warn!(
                        "file: rejecting invalid incoming transfer {} from {}: {}",
                        hex::encode(file_id),
                        msg.sender,
                        e
                    );
                }
            }
            MessageKind::FileChunk {
                transfer_id,
                index,
                total,
                data,
                chunk_checksum,
            } => {
                use crate::crypto::symmetric::EncryptedData;
                use crate::transfer::FileChunk;
                // Validate chunk indices to prevent OOM or panics from malicious input.
                if *total == 0
                    || *index >= *total
                    || *total > crate::transfer::MAX_CHUNK_COUNT
                {
                    tracing::warn!("Invalid chunk index={}/total={}, dropping", index, total);
                } else if let Ok(encrypted_data) = bincode::deserialize::<EncryptedData>(data) {
                    let chunk = FileChunk {
                        transfer_id: *transfer_id,
                        index: *index,
                        total: *total,
                        data: encrypted_data,
                        chunk_checksum: *chunk_checksum,
                    };
                    if let Err(e) = self
                        .transfer_mgr
                        .receive_chunk_from_peer(&msg.sender, chunk)
                        .await
                    {
                        tracing::warn!("Chunk receive error: {}", e);
                    }
                }
            }
            MessageKind::ChunkRequest {
                transfer_id,
                missing,
            } => {
                // Peer is asking us to retransmit missing chunks — deduplicate, cap,
                // and strictly authorize requester == transfer.meta.peer.
                let tid = *transfer_id;
                let mut seen_indices = std::collections::HashSet::new();
                for idx in missing.iter().copied() {
                    if !seen_indices.insert(idx) {
                        continue;
                    }
                    if seen_indices.len() > CHUNK_REQUEST_MAX_INDICES {
                        tracing::warn!(
                            "ChunkRequest from {} exceeded cap ({}) — truncating",
                            msg.sender,
                            CHUNK_REQUEST_MAX_INDICES
                        );
                        break;
                    }
                    let chunk = match self
                        .transfer_mgr
                        .outbound_chunk_for_peer(&tid, &msg.sender, idx)
                        .await
                    {
                        Ok(Some(c)) => c,
                        Ok(None) => continue,
                        Err(e) => {
                            tracing::warn!(
                                "ChunkRequest for {} from {} rejected: {}",
                                hex::encode(tid),
                                msg.sender,
                                e
                            );
                            break;
                        }
                    };
                    let Ok(data_bytes) = bincode::serialize(&chunk.data) else {
                        continue;
                    };
                    let kind = MessageKind::FileChunk {
                        transfer_id: tid,
                        index: chunk.index,
                        total: chunk.total,
                        data: data_bytes,
                        chunk_checksum: chunk.chunk_checksum,
                    };
                    let chunk_msg = Message::new(
                        self.identity.peer_id.clone(),
                        Some(msg.sender.clone()),
                        kind,
                    );
                    let _ = self.send_message(chunk_msg).await;
                }
            }
            MessageKind::GroupInvite {
                group_id,
                group_name,
                group_topic,
                sender_dist_bytes,
            } => {
                // Deserialize and strictly authenticate the inviter's SenderKeyDistribution.
                if let Ok(inviter_dist) = bincode::deserialize::<
                    crate::group::sender_keys::SenderKeyDistribution,
                >(sender_dist_bytes)
                {
                    if inviter_dist.group_id != *group_id || inviter_dist.sender != msg.sender {
                        tracing::warn!(
                            "group_invite: spoofed distribution from {} for group {} (dist.sender={}, dist.group_id={}) — dropping",
                            msg.sender,
                            hex::encode(group_id),
                            inviter_dist.sender,
                            hex::encode(inviter_dist.group_id)
                        );
                    } else {
                        // Build a minimal Group struct to join (never overwriting an existing group).
                        let mut group =
                            crate::group::types::Group::new(group_name.clone(), msg.sender.clone());
                        group.id = *group_id;
                        group.topic = group_topic.clone();

                        match self.groups.join_group_and_init(group, inviter_dist) {
                            Ok(our_dist) => {
                                let _ = self.ensure_group_gossip_subscribed(*group_id).await;

                                // Send our distribution back to the inviter via E2EE DM
                                if let Ok(accept_bytes) = bincode::serialize(&our_dist) {
                                    let accept_kind = MessageKind::GroupJoinAccept {
                                        group_id: *group_id,
                                        member_dist_bytes: accept_bytes,
                                    };
                                    let accept_msg = Message::new(
                                        self.identity.peer_id.clone(),
                                        Some(msg.sender.clone()),
                                        accept_kind,
                                    );
                                    let _ = self.send_message(accept_msg).await;
                                }

                                let _ = self
                                    .event_tx
                                    .send(ADAEvent::GroupJoined {
                                        group_id: *group_id,
                                        group_name: group_name.clone(),
                                    })
                                    .await;
                            }
                            Err(e) => {
                                tracing::warn!(
                                    "group_invite: rejected invite for group {} from {}: {}",
                                    hex::encode(group_id),
                                    msg.sender,
                                    e
                                );
                            }
                        }
                    }
                }
            }
            MessageKind::GroupJoinAccept {
                group_id,
                member_dist_bytes,
            } => {
                if let Ok(dist) = bincode::deserialize::<
                    crate::group::sender_keys::SenderKeyDistribution,
                >(member_dist_bytes)
                {
                    if let Err(e) = self.groups.install_peer_key_authenticated(
                        *group_id,
                        &msg.sender,
                        dist,
                        true,
                    ) {
                        tracing::warn!(
                            "group_join_accept: rejected SenderKeyDistribution from {} for group {}: {}",
                            msg.sender,
                            hex::encode(group_id),
                            e
                        );
                    }
                }
            }
            MessageKind::Edit { target_msg_id, .. } => {
                let sender_owns_msg = self
                    .messages
                    .get_message_by_id(target_msg_id)
                    .map(|m| m.sender == msg.sender)
                    .unwrap_or(false);
                if sender_owns_msg {
                    self.messages.save_hidden_message(&conv, msg.clone())?;
                    let _ = self
                        .event_tx
                        .send(ADAEvent::MessageEdited {
                            target_message_id: *target_msg_id,
                        })
                        .await;
                } else {
                    tracing::warn!(
                        "edit: dropping unauthorized Edit for msg {} from {}",
                        hex::encode(target_msg_id),
                        msg.sender
                    );
                }
            }
            MessageKind::DeleteRequest { target_msg_id } => {
                // Only delete if the requester is the original author of that message.
                // This prevents a peer from remotely deleting someone else's messages.
                let sender_owns_msg = self
                    .messages
                    .get_message_by_id(target_msg_id)
                    .map(|m| m.sender == msg.sender)
                    .unwrap_or(false);
                if sender_owns_msg {
                    let _ = self.messages.delete_message(target_msg_id);
                }
            }
            MessageKind::BlobRef {
                file_id,
                name,
                size,
                mime_type,
                hash,
            } => {
                // Notify UI that a blob is available for download.
                let _ = self
                    .event_tx
                    .send(ADAEvent::BlobAvailable {
                        from: wire.sender.clone(),
                        file_id: *file_id,
                        file_name: name.clone(),
                        file_size: *size,
                        mime_type: mime_type.clone(),
                        hash: *hash,
                    })
                    .await;
            }
            MessageKind::IrohHint { relay_url } => {
                // Sent by the sender right after BlobRef to pre-register their relay URL.
                // Anti-Deanon IP Shield v2: the URL is attacker-controlled input. The
                // transport only accepts https:// hosts that are trusted n0 relays or
                // relays the USER configured (no IP literals / loopback / RFC1918 / arbitrary
                // domains → no SSRF, no IP probing). We never dial on behalf of unknown
                // senders or while relay-only is active.
                let sender_known = self
                    .id_store
                    .load_peer_bundle(&wire.sender)
                    .ok()
                    .flatten()
                    .is_some();
                let iroh_guard = self.iroh.read().await;
                if let Some(iroh) = iroh_guard.as_ref() {
                    if let Err(e) = iroh.add_peer_relay(&wire.sender.0, relay_url) {
                        tracing::debug!("IrohHint rejected: {}", e);
                    } else if sender_known && !self.relay_only_enabled() {
                        tracing::debug!(
                            "IrohHint: pre-registered relay '{}' for {}",
                            relay_url,
                            hex::encode(wire.sender.0)
                        );
                        let iroh_clone = Arc::clone(iroh);
                        let sender_bytes = wire.sender.0;
                        tokio::spawn(async move {
                            iroh_clone.warmup_connection(&sender_bytes).await;
                        });
                    }
                }
            }
            MessageKind::DirectP2pSignal {
                session_id,
                ready,
                direct_node_id,
                relay_url,
            } => {
                self.handle_direct_p2p_signal(
                    &wire.sender,
                    *session_id,
                    *ready,
                    *direct_node_id,
                    relay_url.clone(),
                )
                .await;
            }
            MessageKind::SyncRequest {
                latest_message_ts,
                known_message_ids,
                cursor_before_ts,
                max_messages,
            } => {
                if known_message_ids.len() > SYNC_KNOWN_IDS_MAX {
                    tracing::warn!(
                        "sync request from {} too large: {} > {}",
                        wire.sender,
                        known_message_ids.len(),
                        SYNC_KNOWN_IDS_MAX
                    );
                } else {
                    let (missing, has_more, next_cursor_before_ts) = self
                        .build_sync_response_payload(
                            &wire.sender,
                            *latest_message_ts,
                            known_message_ids.as_slice(),
                            *cursor_before_ts,
                            *max_messages,
                        );
                    self.send_sync_response_to_peer(
                        &wire.sender,
                        missing,
                        has_more,
                        next_cursor_before_ts,
                    )
                    .await;
                }
            }
            MessageKind::BlobKey {
                hash,
                key,
                plaintext_hash,
            } => {
                self.save_blob_key(hash, key, plaintext_hash);
            }
            MessageKind::SyncResponse {
                messages,
                has_more,
                next_cursor_before_ts,
            } => {
                let inserted = self
                    .apply_sync_response_from_peer(&msg.sender, messages.clone())
                    .await;
                tracing::debug!(
                    "sync response from {} applied={} has_more={} next_cursor_before_ts={:?}",
                    msg.sender,
                    inserted,
                    has_more,
                    next_cursor_before_ts,
                );

                if *has_more {
                    let prev_cursor = self
                        .sync_peer_cursor_before_ts
                        .read()
                        .get(&msg.sender.0)
                        .copied()
                        .flatten();
                    let cursor_advanced = match (prev_cursor, *next_cursor_before_ts) {
                        (_, None) => false,
                        (None, Some(_)) => true,
                        (Some(prev), Some(next)) => next < prev,
                    };
                    let round = {
                        let mut rounds = self.sync_peer_rounds.write();
                        let entry = rounds.entry(msg.sender.0).or_insert(0);
                        *entry = entry.saturating_add(1);
                        *entry
                    };
                    if cursor_advanced && round < SYNC_MAX_CONSECUTIVE_ROUNDS {
                        self.sync_peer_cursor_before_ts
                            .write()
                            .insert(msg.sender.0, *next_cursor_before_ts);
                        self.request_peer_sync(&msg.sender, true).await;
                    } else {
                        tracing::warn!(
                            "sync: stopping pagination for {} (round={}, cursor_advanced={})",
                            msg.sender,
                            round,
                            cursor_advanced
                        );
                        self.sync_peer_cursor_before_ts.write().remove(&msg.sender.0);
                        self.sync_peer_rounds.write().remove(&msg.sender.0);
                    }
                } else {
                    self.sync_peer_cursor_before_ts.write().remove(&msg.sender.0);
                    self.sync_peer_rounds.write().remove(&msg.sender.0);
                }
            }
            _ => {}
        }

        // Proactive iroh connection warmup: after receiving ANY DM from a peer we haven't
        // connected to via iroh yet, spawn a background task to establish the connection.
        // By the time a BlobAvailable event fires (often immediately after this), the
        // connection will be cached and fetch_blob can skip the pkarr DNS lookup entirely.
        {
            let iroh_guard = self.iroh.read().await;
            if let Some(iroh) = iroh_guard.as_ref() {
                if !self.relay_only_enabled() && !iroh.is_connected(&wire.sender.0).await {
                    let iroh_clone = Arc::clone(iroh);
                    let sender_bytes = wire.sender.0;
                    tokio::spawn(async move {
                        iroh_clone.warmup_connection(&sender_bytes).await;
                    });
                }
            }
        }

        Ok(())
    }

    // =====================================================================
    // GROUPS
    // =====================================================================

    /// Create a new group
    pub async fn create_group(&self, name: &str) -> ([u8; 16], String) {
        let (id, _dist) = self.groups.create_group(name);
        let topic = self.groups.group_topic(&id).unwrap_or_default();
        let _ = self.ensure_group_gossip_subscribed(id).await;
        tracing::info!("Created group '{}' with ID {}", name, hex::encode(id));
        (id, topic)
    }

    /// List groups the user is part of
    pub fn list_groups(&self) -> Vec<crate::group::Group> {
        self.groups.list_groups()
    }

    /// Invite a peer to a group (sends an encrypted DM with the group info)
    pub async fn invite_to_group(&self, group_id: [u8; 16], peer: &PeerId) -> Result<()> {
        let group = self
            .groups
            .get_group(&group_id)
            .ok_or(ADAError::Group("Group not found".into()))?;

        // Get our current sender key distribution to share
        let dist = self
            .groups
            .our_distribution(group_id)
            .ok_or(ADAError::Group("No sender key for group".into()))?;
        let sender_dist_bytes = bincode::serialize(&dist).map_err(ADAError::Serialization)?;

        let kind = MessageKind::GroupInvite {
            group_id,
            group_name: group.name.clone(),
            group_topic: group.topic.clone(),
            sender_dist_bytes,
        };
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);
        self.send_message(msg).await?;

        // Add member to the group (admin is inviting)
        self.groups.add_member(
            group_id,
            peer.clone(),
            String::new(),
            &self.identity.peer_id,
        )?;
        Ok(())
    }

    /// Remove a member from a group (admin only), purge their SenderKey, rotate
    /// our own SenderKey to a new epoch, and redistribute our rotated SenderKey to
    /// all remaining members via pairwise E2EE DMs.
    pub async fn remove_group_member(&self, group_id: [u8; 16], peer: &PeerId) -> Result<()> {
        let rotated_dist =
            self.groups
                .remove_member(group_id, peer, &self.identity.peer_id)?;
        let dist_bytes = bincode::serialize(&rotated_dist).map_err(ADAError::Serialization)?;
        let remaining_members: Vec<PeerId> = self
            .groups
            .get_group(&group_id)
            .map(|g| {
                g.members
                    .into_iter()
                    .map(|m| m.peer_id)
                    .filter(|p| p != &self.identity.peer_id && p != peer)
                    .collect()
            })
            .unwrap_or_default();

        for member in remaining_members {
            let rekey_msg = Message::new(
                self.identity.peer_id.clone(),
                Some(member),
                MessageKind::GroupJoinAccept {
                    group_id,
                    member_dist_bytes: dist_bytes.clone(),
                },
            );
            let _ = self.send_message(rekey_msg).await;
        }
        tracing::info!(
            "Removed member {} from group {} and redistributed rotated SenderKey",
            peer,
            hex::encode(group_id)
        );
        Ok(())
    }

    /// Leave a group: unsubscribe from gossip, rotate/purge local group and SenderKey state.
    pub async fn leave_group(&self, group_id: [u8; 16]) -> Result<()> {
        self.groups
            .remove_member(group_id, &self.identity.peer_id, &self.identity.peer_id)?;
        if let Some(gossip) = self.gossip.read().await.as_ref() {
            let _ = gossip.unsubscribe_group(&group_id).await;
        }
        self.groups.purge_group(group_id);
        tracing::info!("Left group {} and purged local SenderKey state", hex::encode(group_id));
        Ok(())
    }

    // =====================================================================
    // CALLS
    // =====================================================================

    /// Single-pass call timeout sweeper (fixes duplicate `check_timeouts()` bug).
    /// Records `"missed"` / `"timeout"` in `call_log` and emits both `CallStateChanged` and `CallFailed`.
    pub async fn process_call_timeouts(&self) -> usize {
        let timed_out = self.call_mgr.check_timeouts_detailed().await;
        let count = timed_out.len();
        if count > 0 {
            self.calls_failed_total
                .fetch_add(count as u64, std::sync::atomic::Ordering::Relaxed);
        }
        let ended_at = unix_now_secs();
        for entry in timed_out {
            self.remove_group_call_mapping(entry.call_id);
            self.revoke_direct_p2p_for_peer(&entry.peer);
            let log_reason = if entry.is_outgoing {
                "timeout"
            } else {
                "missed"
            };
            self.id_store.kv().save_call_log_entry(
                &hex::encode(entry.call_id),
                &entry.peer.to_base64(),
                if entry.is_outgoing {
                    "outgoing"
                } else {
                    "incoming"
                },
                entry.has_video,
                0,
                ended_at,
                ended_at,
                log_reason,
            );
            let _ = self
                .event_tx
                .send(ADAEvent::CallStateChanged {
                    call_id: entry.call_id,
                    peer: entry.peer.clone(),
                    has_video: entry.has_video,
                    state: crate::media::call::CallState::Ended {
                        duration_secs: 0,
                        reason: entry.reason,
                    },
                    answer_sdp: None,
                })
                .await;
            let _ = self
                .event_tx
                .send(ADAEvent::CallFailed {
                    call_id: entry.call_id,
                    peer: entry.peer,
                    has_video: entry.has_video,
                    reason: entry.reason_detail,
                })
                .await;
        }
        count
    }

    async fn ensure_realtime_capable(&self) -> Result<()> {
        let capabilities = self.current_route_capabilities().await;
        if !capabilities.realtime_calls {
            let (_, detail) = Self::call_unavailable_detail(
                &capabilities,
                self.relay_only_enabled(),
                self.bridge_listener_connected
                    .load(std::sync::atomic::Ordering::Acquire),
            );
            return Err(ADAError::Call(detail.into()));
        }
        Ok(())
    }

    async fn ensure_realtime_capable_for_call(&self, peer: &PeerId, has_video: bool) -> Result<()> {
        let capabilities = self.current_route_capabilities().await;
        if !capabilities.realtime_calls {
            let (reason_code, detail) = Self::call_unavailable_detail(
                &capabilities,
                self.relay_only_enabled(),
                self.bridge_listener_connected
                    .load(std::sync::atomic::Ordering::Acquire),
            );
            let now = unix_now_secs();
            let mut synthetic_id = [0u8; 16];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut synthetic_id);
            self.id_store.kv().save_call_log_entry(
                &hex::encode(synthetic_id),
                &peer.to_base64(),
                "outgoing",
                has_video,
                0,
                now,
                now,
                "unavailable",
            );
            self.calls_failed_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let _ = self
                .event_tx
                .send(ADAEvent::CallUnavailable {
                    peer: peer.clone(),
                    has_video,
                    reason: reason_code.to_string(),
                    detail: detail.to_string(),
                })
                .await;
            return Err(ADAError::Call(detail.into()));
        }
        Ok(())
    }

    fn call_unavailable_detail(
        capabilities: &RouteCapabilities,
        relay_only: bool,
        bridge_listener_connected: bool,
    ) -> (&'static str, &'static str) {
        if capabilities.realtime_calls {
            return ("available", "voice/video calls are available");
        }
        if relay_only && !bridge_listener_connected {
            return (
                "live_bridge_required",
                "voice/video unavailable: relay-only route has no live bridge listener",
            );
        }
        if capabilities.mailbox_delivery && !capabilities.bridge_live_delivery {
            return (
                "mailbox_only",
                "voice/video unavailable: current route is store-and-forward only",
            );
        }
        (
            "no_live_route",
            "voice/video unavailable in the current network route",
        )
    }

    async fn warmup_peer_for_live_call(&self, peer: &PeerId) {
        if self.relay_only_enabled() {
            return;
        }
        if self.online_peers.read().contains(&peer.0) {
            return;
        }

        let Some(iroh) = ({ self.iroh.read().await.clone() }) else {
            return;
        };

        match self.id_store.load_peer_bundle(peer) {
            Ok(Some(bundle)) => {
                if let Some(relay_url) = bundle.relay_url.as_deref() {
                    if let Err(error) = iroh.add_peer_relay(&peer.0, relay_url) {
                        tracing::debug!(
                            "call warmup relay hint preload failed for {}: {}",
                            peer,
                            error
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::debug!("call warmup peer bundle lookup failed for {}: {}", peer, error);
            }
        }

        tracing::debug!("call warmup: attempting live connection to {}", peer);
        iroh.warmup_connection(&peer.0).await;
        self.update_peer_presence().await;
    }

    /// Return whether realtime voice/video can be started on the current route.
    ///
    /// This is intentionally narrower than `get_bridge_status_json()`: clients can
    /// preflight call buttons with one stable contract and avoid creating WebRTC
    /// peer connections when core would reject the call anyway.
    pub async fn get_call_availability_json(&self) -> String {
        let capabilities = self.current_route_capabilities().await;
        let relay_only = self.relay_only_enabled();
        let bridge_listener_connected = self
            .bridge_listener_connected
            .load(std::sync::atomic::Ordering::Acquire);
        let (reason, detail) =
            Self::call_unavailable_detail(&capabilities, relay_only, bridge_listener_connected);
        let available = capabilities.realtime_calls;

        serde_json::json!({
            "available": available,
            "reason": if available { serde_json::Value::Null } else { serde_json::Value::String(reason.to_string()) },
            "detail": detail,
            "relay_only": relay_only,
            "bridge_listener_connected": bridge_listener_connected,
            "capabilities": {
                "bridge_live_delivery": capabilities.bridge_live_delivery,
                "mailbox_delivery": capabilities.mailbox_delivery,
                "realtime_calls": capabilities.realtime_calls,
                "large_attachments": capabilities.large_attachments,
                "max_attachment_bytes": capabilities.max_attachment_bytes,
            }
        }).to_string()
    }

    /// Tailored retry backoff schedule (ms) per signaling message class (Stage 5 SLA).
    fn call_signal_retry_delays_ms(label: &str, attempts: u8) -> Vec<u64> {
        let pattern: &[u64] = match label {
            "call invite" => &[300, 500, 1000, 1500, 2000, 2000, 2000],
            "call answer" => &[250, 400, 700, 1000, 1500, 2000, 2000, 2000],
            "ice candidate" => &[400],
            "ice restart offer" => &[400, 800, 1500],
            "call hangup" => &[250, 500],
            _ => &[500, 1000, 2000],
        };
        let sleep_count = attempts.saturating_sub(1) as usize;
        (0..sleep_count)
            .map(|i| pattern.get(i).copied().unwrap_or(*pattern.last().unwrap_or(&1500)))
            .collect()
    }

    async fn send_live_call_signal(
        &self,
        peer: &PeerId,
        message_id: [u8; 16],
        wire_bytes: Vec<u8>,
        label: &str,
        attempts: u8,
        persist_status: bool,
    ) -> Result<()> {
        let delays_ms = Self::call_signal_retry_delays_ms(label, attempts);
        tracing::info!(
            "[call] {} begin peer={} message_id={} attempts={} profile={} relay_only={} online_iroh_peers={}",
            label,
            peer,
            hex::encode(message_id),
            attempts,
            self.connection_profile().as_str(),
            self.relay_only_enabled(),
            self.online_peers.read().len(),
        );
        for attempt in 0..attempts {
            tracing::info!("{} delivery attempt {}/{}", label, attempt + 1, attempts);
            match self
                .route_wire_with_policy(
                    peer,
                    message_id,
                    wire_bytes.clone(),
                    DeliveryClass::CallSignaling,
                    false,
                )
                .await
            {
                Ok(outcome) => {
                    tracing::info!(
                        "{} delivered via {} (attempt {})",
                        label,
                        outcome.route.as_str(),
                        attempt + 1
                    );
                    if persist_status {
                        let _ = self
                            .messages
                            .update_status(&message_id, MessageStatus::Sent);
                        let _ = self
                            .event_tx
                            .send(ADAEvent::MessageStatusChanged {
                                message_id,
                                status: MessageStatus::Sent,
                            })
                            .await;
                    }
                    self.publish_transport_outcome(
                        message_id,
                        outcome.route.as_str(),
                        outcome.queue_depth,
                        outcome.latency_ms,
                    )
                    .await;
                    return Ok(());
                }
                Err(error) => {
                    tracing::warn!(
                        "[call] {} route attempt failed peer={} attempt={}/{} error={}",
                        label,
                        peer,
                        attempt + 1,
                        attempts,
                        error
                    );
                }
            }
            if let Some(&delay_ms) = delays_ms.get(attempt as usize) {
                tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            }
        }

        if persist_status {
            let _ = self.messages.update_status(
                &message_id,
                MessageStatus::Failed(format!("{} delivery failed", label)),
            );
        }
        self.call_signaling_failures_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.publish_transport_outcome(message_id, TransportRoute::Failed.as_str(), None, None)
            .await;
        tracing::warn!(
            "[call] {} failed peer={} message_id={} profile={} relay_only={}",
            label,
            peer,
            hex::encode(message_id),
            self.connection_profile().as_str(),
            self.relay_only_enabled(),
        );
        Err(ADAError::Network(format!("{} delivery failed", label)))
    }

    /// Send a call Invite and retry delivery up to `max_attempts` times.
    /// iroh QUIC is tried on each attempt with exponential backoff.
    /// The message is signed, encrypted and stored **once** — no duplicates.
    async fn send_call_invite(
        &self,
        peer: PeerId,
        call_id: CallId,
        offer_sdp: String,
        has_video: bool,
    ) -> Result<CallId> {
        self.ensure_realtime_capable().await?;
        self.record_local_sdp_ice_creds(&peer, &offer_sdp);
        let room = self.get_group_call_room_for_call(call_id);
        let kind = MessageKind::Call(crate::messaging::types::CallEvent::Invite {
            call_id,
            offer_sdp: offer_sdp.clone(),
            has_video,
            group_id: room.as_ref().map(|snapshot| snapshot.group_id),
            session_id: room.as_ref().map(|snapshot| snapshot.session_id),
            participants: room
                .map(|snapshot| snapshot.participants)
                .unwrap_or_default(),
        });
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);

        // Prepare once (sign + encrypt + store).
        let (peer_id, wire_bytes, msg_id) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("call invite prepare failed: {}", e);
                return Err(e);
            }
        };

        self.send_live_call_signal(&peer_id, msg_id, wire_bytes, "call invite", 8, true)
            .await?;
        Ok(call_id)
    }

    /// Initiate an audio call; `offer_sdp` is the WebRTC offer generated by the Android layer.
    pub async fn call_audio(&self, peer: PeerId, offer_sdp: String) -> Result<CallId> {
        self.ensure_realtime_capable_for_call(&peer, false).await?;
        self.record_local_sdp_ice_creds(&peer, &offer_sdp);
        tracing::info!(
            "[call] audio start peer={} offer_sdp_len={} profile={} relay_only={} online_iroh_peers={}",
            peer,
            offer_sdp.len(),
            self.connection_profile().as_str(),
            self.relay_only_enabled(),
            self.online_peers.read().len(),
        );
        self.warmup_peer_for_live_call(&peer).await;
        let (call_id, offer) = self
            .call_mgr
            .initiate_call(peer.clone(), offer_sdp, false)
            .await?;
        let result = self.send_call_invite(peer.clone(), call_id, offer, false).await;
        if result.is_ok() {
            self.calls_initiated_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::info!("[call] audio invite accepted peer={} call_id={}", peer, hex::encode(call_id));
        } else {
            self.call_mgr.abort_call_setup(call_id).await;
            self.calls_failed_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.call_signaling_failures_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let now = unix_now_secs();
            self.id_store.kv().save_call_log_entry(
                &hex::encode(call_id),
                &peer.to_base64(),
                "outgoing",
                false,
                0,
                now,
                now,
                "failed",
            );
            let err_msg = result
                .as_ref()
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "call invite delivery failed".into());
            let _ = self
                .event_tx
                .send(ADAEvent::CallFailed {
                    call_id,
                    peer: peer.clone(),
                    has_video: false,
                    reason: err_msg,
                })
                .await;
            tracing::warn!("[call] audio invite failed peer={} call_id={}", peer, hex::encode(call_id));
        }
        result
    }

    /// Initiate a video call; `offer_sdp` is the WebRTC offer generated by the Android layer.
    pub async fn call_video(&self, peer: PeerId, offer_sdp: String) -> Result<CallId> {
        self.ensure_realtime_capable_for_call(&peer, true).await?;
        self.record_local_sdp_ice_creds(&peer, &offer_sdp);
        tracing::info!(
            "[call] video start peer={} offer_sdp_len={} profile={} relay_only={} online_iroh_peers={}",
            peer,
            offer_sdp.len(),
            self.connection_profile().as_str(),
            self.relay_only_enabled(),
            self.online_peers.read().len(),
        );
        self.warmup_peer_for_live_call(&peer).await;
        let (call_id, offer) = self
            .call_mgr
            .initiate_call(peer.clone(), offer_sdp, true)
            .await?;
        let result = self.send_call_invite(peer.clone(), call_id, offer, true).await;
        if result.is_ok() {
            self.calls_initiated_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            tracing::info!("[call] video invite accepted peer={} call_id={}", peer, hex::encode(call_id));
        } else {
            self.call_mgr.abort_call_setup(call_id).await;
            self.calls_failed_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            self.call_signaling_failures_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let now = unix_now_secs();
            self.id_store.kv().save_call_log_entry(
                &hex::encode(call_id),
                &peer.to_base64(),
                "outgoing",
                true,
                0,
                now,
                now,
                "failed",
            );
            let err_msg = result
                .as_ref()
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| "call invite delivery failed".into());
            let _ = self
                .event_tx
                .send(ADAEvent::CallFailed {
                    call_id,
                    peer: peer.clone(),
                    has_video: true,
                    reason: err_msg,
                })
                .await;
            tracing::warn!("[call] video invite failed peer={} call_id={}", peer, hex::encode(call_id));
        }
        result
    }

    fn group_room_snapshot_from_state(room: &GroupCallRoomState) -> GroupCallRoomSnapshot {
        GroupCallRoomSnapshot {
            group_id: room.group_id,
            session_id: room.session_id,
            has_video: room.has_video,
            participants: room.participants.clone(),
        }
    }

    pub fn get_group_call_room_for_call(&self, call_id: CallId) -> Option<GroupCallRoomSnapshot> {
        let session_id = self
            .group_call_session_by_call
            .read()
            .get(&call_id)
            .copied()?;
        self.group_call_rooms_by_session
            .read()
            .get(&session_id)
            .map(Self::group_room_snapshot_from_state)
    }

    pub fn get_group_call_room(&self, session_id: [u8; 16]) -> Option<GroupCallRoomSnapshot> {
        self.group_call_rooms_by_session
            .read()
            .get(&session_id)
            .map(Self::group_room_snapshot_from_state)
    }

    fn register_group_call_room(
        &self,
        group_id: [u8; 16],
        session_id: [u8; 16],
        has_video: bool,
        participants: Vec<PeerId>,
        call_ids: &[CallId],
    ) {
        let unique_call_ids: std::collections::HashSet<CallId> = call_ids.iter().copied().collect();
        {
            let mut rooms = self.group_call_rooms_by_session.write();
            rooms
                .entry(session_id)
                .and_modify(|room| {
                    room.group_id = group_id;
                    room.has_video = has_video;
                    room.participants = participants.clone();
                    room.call_ids.extend(unique_call_ids.iter().copied());
                })
                .or_insert_with(|| GroupCallRoomState {
                    group_id,
                    session_id,
                    has_video,
                    participants: participants.clone(),
                    call_ids: unique_call_ids.clone(),
                });
        }
        let mut reverse = self.group_call_session_by_call.write();
        for call_id in unique_call_ids {
            reverse.insert(call_id, session_id);
        }
    }

    fn remove_group_call_mapping(&self, call_id: CallId) {
        let maybe_session_id = self.group_call_session_by_call.write().remove(&call_id);
        if let Some(session_id) = maybe_session_id {
            let mut rooms = self.group_call_rooms_by_session.write();
            if let Some(room) = rooms.get_mut(&session_id) {
                room.call_ids.remove(&call_id);
                if room.call_ids.is_empty() {
                    rooms.remove(&session_id);
                }
            }
        }
    }

    fn sync_group_call_rooms_with_active_calls(
        &self,
        active_call_ids: &std::collections::HashSet<CallId>,
    ) {
        let stale_call_ids: Vec<CallId> = {
            let reverse = self.group_call_session_by_call.read();
            reverse
                .keys()
                .filter(|call_id| !active_call_ids.contains(*call_id))
                .copied()
                .collect()
        };
        for call_id in stale_call_ids {
            self.remove_group_call_mapping(call_id);
        }
    }

    fn group_call_members(&self, group_id: [u8; 16], _has_video: bool) -> Result<Vec<PeerId>> {
        // Enforce hard cap of MAX_GROUP_CALL_PARTICIPANTS (6) across all group calls:
        // 5 remote peers + 1 local peer = 6 total participants.
        let max_remote_peers: usize =
            crate::network::gossip::MAX_GROUP_CALL_PARTICIPANTS.saturating_sub(1);
        let my_peer_id = self.identity.peer_id.clone();
        let group = self
            .list_groups()
            .into_iter()
            .find(|group| group.id == group_id)
            .ok_or_else(|| ADAError::Group("Group not found".into()))?;
        Ok(group
            .members
            .into_iter()
            .filter(|member| member.peer_id != my_peer_id)
            .map(|member| member.peer_id)
            .take(max_remote_peers)
            .collect())
    }

    fn group_call_room_participants(
        &self,
        group_id: [u8; 16],
        has_video: bool,
    ) -> Result<Vec<PeerId>> {
        let members = self.group_call_members(group_id, has_video)?;
        let mut participants = Vec::with_capacity(members.len() + 1);
        participants.push(self.identity.peer_id.clone());
        participants.extend(members);
        Ok(participants)
    }

    async fn start_or_join_group_call_room(
        &self,
        group_id: [u8; 16],
        session_id: [u8; 16],
        _offer_sdp: String,
        has_video: bool,
        announce_room: bool,
    ) -> Result<[u8; 16]> {
        self.ensure_realtime_capable().await?;
        let participants = self.group_call_room_participants(group_id, has_video)?;
        if participants.len() > crate::network::gossip::MAX_GROUP_CALL_PARTICIPANTS {
            return Err(ADAError::Call("Group call participant limit exceeded (maximum 6 participants)".into()));
        }

        if announce_room {
            self.announce_group_call(group_id, session_id, has_video)
                .await?;
        }

        self.register_group_call_room(group_id, session_id, has_video, participants, &[]);

        if let Some(gossip) = self.gossip.read().await.as_ref() {
            let _ = gossip
                .broadcast(
                    &group_id,
                    crate::network::gossip::GossipPayload::CallSignal(
                        crate::network::gossip::GroupCallSignal::JoinRequest { call_id: session_id },
                    ),
                )
                .await;
        }

        Ok(session_id)
    }

    pub async fn start_group_call_room(
        &self,
        group_id: [u8; 16],
        offer_sdp: String,
        has_video: bool,
    ) -> Result<[u8; 16]> {
        let mut session_id = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut session_id);
        self.start_or_join_group_call_room(group_id, session_id, offer_sdp, has_video, true)
            .await
    }

    pub async fn join_group_call_room(
        &self,
        group_id: [u8; 16],
        session_id: [u8; 16],
        offer_sdp: String,
        has_video: bool,
    ) -> Result<[u8; 16]> {
        self.start_or_join_group_call_room(group_id, session_id, offer_sdp, has_video, false)
            .await
    }

    pub fn attach_call_to_group_room(
        &self,
        call_id: CallId,
        group_id: [u8; 16],
        session_id: [u8; 16],
        has_video: bool,
    ) -> Result<()> {
        let participants = self.group_call_room_participants(group_id, has_video)?;
        if participants.len() > crate::network::gossip::MAX_GROUP_CALL_PARTICIPANTS {
            return Err(ADAError::Call("Group call participant limit exceeded (maximum 6 participants)".into()));
        }
        self.register_group_call_room(group_id, session_id, has_video, participants, &[call_id]);
        Ok(())
    }

    pub async fn hangup_group_call_room(&self, session_id: [u8; 16]) -> Result<()> {
        let room = self
            .group_call_rooms_by_session
            .read()
            .get(&session_id)
            .cloned();
        let Some(room) = room else {
            return Ok(());
        };

        let active_calls: std::collections::HashMap<CallId, PeerId> = self
            .call_mgr
            .active_calls_info()
            .await
            .into_iter()
            .map(|(call_id, peer, _, _, _)| (call_id, peer))
            .collect();

        for call_id in room.call_ids.iter().copied().collect::<Vec<_>>() {
            if let Some(peer) = active_calls.get(&call_id).cloned() {
                if let Err(error) = self.hangup(call_id, peer).await {
                    tracing::warn!(
                        "group room {} hangup for {} failed: {}",
                        hex::encode(session_id),
                        hex::encode(call_id),
                        error,
                    );
                }
            } else {
                self.remove_group_call_mapping(call_id);
            }
        }
        if let Some(gossip) = self.gossip.read().await.as_ref() {
            let _ = gossip
                .broadcast(
                    &room.group_id,
                    crate::network::gossip::GossipPayload::CallSignal(
                        crate::network::gossip::GroupCallSignal::Leave { call_id: session_id },
                    ),
                )
                .await;
        }
        self.group_call_rooms_by_session.write().remove(&session_id);
        Ok(())
    }

    /// Phase-1 audio call initiation: validate route + register call state.
    /// Returns (call_id, offer_sdp) without sending the invite over the network.
    /// Call `deliver_call_invite_bg` from a background task to complete delivery
    /// without blocking the JNI / IO thread.
    pub async fn prepare_call_audio(
        &self,
        peer: PeerId,
        offer_sdp: String,
    ) -> Result<([u8; 16], String)> {
        self.ensure_realtime_capable().await?;
        let (call_id, offer) = self.call_mgr.initiate_call(peer, offer_sdp, false).await?;
        Ok((call_id, offer))
    }

    /// Phase-1 video call initiation — same contract as `prepare_call_audio`.
    pub async fn prepare_call_video(
        &self,
        peer: PeerId,
        offer_sdp: String,
    ) -> Result<([u8; 16], String)> {
        self.ensure_realtime_capable().await?;
        let (call_id, offer) = self.call_mgr.initiate_call(peer, offer_sdp, true).await?;
        Ok((call_id, offer))
    }

    /// Phase-1 group call initiation: register call state, bind it to the room,
    /// then let the caller deliver the invite in the background.
    pub async fn prepare_call_in_group_room(
        &self,
        peer: PeerId,
        offer_sdp: String,
        group_id: [u8; 16],
        session_id: [u8; 16],
        has_video: bool,
    ) -> Result<([u8; 16], String)> {
        self.ensure_realtime_capable().await?;
        let (call_id, offer) = self
            .call_mgr
            .initiate_call(peer, offer_sdp, has_video)
            .await?;
        self.attach_call_to_group_room(call_id, group_id, session_id, has_video)?;
        Ok((call_id, offer))
    }

    /// Phase-2: deliver a prepared call invite over the network.
    /// Intended to run inside `runtime().spawn(...)` so it never blocks the JNI thread.
    pub async fn deliver_call_invite_bg(
        &self,
        peer: PeerId,
        call_id: [u8; 16],
        offer: String,
        has_video: bool,
    ) {
        if let Err(e) = self.send_call_invite(peer, call_id, offer, has_video).await {
            tracing::warn!(
                "[call] invite bg delivery failed for {}: {}",
                hex::encode(call_id),
                e
            );
        }
    }

    /// Answer an incoming call; `answer_sdp` is the WebRTC answer generated by the Android layer.
    pub async fn answer_call(
        &self,
        call_id: CallId,
        peer: PeerId,
        answer_sdp: String,
    ) -> Result<()> {
        tracing::info!(
            "[call] answer start peer={} call_id={} answer_sdp_len={} profile={} relay_only={}",
            peer,
            hex::encode(call_id),
            answer_sdp.len(),
            self.connection_profile().as_str(),
            self.relay_only_enabled(),
        );
        let answer = self.call_mgr.answer_call(call_id, answer_sdp).await?;
        self.send_call_answer(peer, call_id, answer).await
    }

    /// Phase-1 answer: update local call state in the CallManager (fast, no network).
    /// Returns the processed answer SDP to pass to `deliver_call_answer_bg`.
    pub async fn prepare_call_answer(&self, call_id: CallId, answer_sdp: String) -> Result<String> {
        self.ensure_realtime_capable().await?;
        self.call_mgr.answer_call(call_id, answer_sdp).await
    }

    /// Phase-2: deliver the prepared call answer over the network.
    /// Intended to run inside `runtime().spawn(...)` so it never blocks the JNI thread.
    pub async fn deliver_call_answer_bg(&self, peer: PeerId, call_id: CallId, answer_sdp: String) {
        if let Err(e) = self.send_call_answer(peer, call_id, answer_sdp).await {
            tracing::warn!(
                "[call] answer bg delivery failed for {}: {}",
                hex::encode(call_id),
                e
            );
        }
    }

    /// Delete a message locally (fast, no network I/O).
    /// Pair with `deliver_delete_request_bg` to notify the peer in the background.
    pub fn delete_message_local(&self, msg_id: &[u8; 16]) -> Result<()> {
        self.messages.delete_message(msg_id)
    }

    /// Deliver a DeleteRequest to the peer in the background.
    /// Intended to run inside `runtime().spawn(...)`.
    pub async fn deliver_delete_request_bg(&self, peer: PeerId, msg_id: [u8; 16]) {
        let req = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::DeleteRequest {
                target_msg_id: msg_id,
            },
        );
        if let Err(e) = self.send_message(req).await {
            tracing::warn!("[delete_for_everyone] bg delivery failed: {}", e);
        }
    }

    /// Deliver a call Answer with the same retry strategy used for Invite:
    /// iroh QUIC up to 15 attempts (2-second gaps).
    async fn send_call_answer(
        &self,
        peer: PeerId,
        call_id: CallId,
        answer_sdp: String,
    ) -> Result<()> {
        self.ensure_realtime_capable().await?;
        self.record_local_sdp_ice_creds(&peer, &answer_sdp);
        tracing::info!(
            "[call] send answer peer={} call_id={} answer_sdp_len={}",
            peer,
            hex::encode(call_id),
            answer_sdp.len(),
        );
        let kind = MessageKind::Call(crate::messaging::types::CallEvent::Answer {
            call_id,
            answer_sdp: answer_sdp.clone(),
        });
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);

        // Prepare once (sign + encrypt + store); never duplicate-store on retries.
        let (peer_id, wire_bytes, _) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("call answer prepare failed: {}", e);
                return Err(e);
            }
        };

        self.send_live_call_signal(&peer_id, call_id, wire_bytes, "call answer", 9, false)
            .await
    }

    /// Hang up a call
    pub async fn hangup(&self, call_id: CallId, peer: PeerId) -> Result<()> {
        tracing::info!("[call] hangup start peer={} call_id={}", peer, hex::encode(call_id));
        // Look up has_video and connected_at before removing the call from the map.
        let call_info = self
            .call_mgr
            .active_calls_info()
            .await
            .into_iter()
            .find(|(id, ..)| *id == call_id);
        let has_video = call_info
            .as_ref()
            .map(|(_, _, hv, _, _)| *hv)
            .unwrap_or(false);
        let is_outgoing = call_info
            .as_ref()
            .map(|(_, _, _, out, _)| *out)
            .unwrap_or(false);

        let duration = self.call_mgr.call_duration(call_id).await;
        let ended_at = unix_now_secs();
        let started_at = ended_at.saturating_sub(duration as i64);

        self.call_mgr.hangup(call_id).await?;
        self.remove_group_call_mapping(call_id);
        self.revoke_direct_p2p_for_peer(&peer);

        // Persist to call log.
        self.id_store.kv().save_call_log_entry(
            &hex::encode(call_id),
            &peer.to_base64(),
            if is_outgoing { "outgoing" } else { "incoming" },
            has_video,
            duration as i64,
            started_at,
            ended_at,
            "hung_up",
        );

        // Emit local CallStateChanged so the local UI updates immediately.
        let ended_state = crate::media::call::CallState::Ended {
            duration_secs: duration,
            reason: crate::media::call::EndReason::HungUp,
        };
        self.calls_ended_total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let _ = self
            .event_tx
            .send(ADAEvent::CallStateChanged {
                call_id,
                peer: peer.clone(),
                has_video,
                state: ended_state,
                answer_sdp: None,
            })
            .await;

        self.send_call_hangup(peer, call_id, crate::messaging::types::HangupReason::Normal)
            .await;
        Ok(())
    }

    /// Deliver a Hangup with the same retry strategy used for Invite/Answer.
    async fn send_call_hangup(
        &self,
        peer: PeerId,
        call_id: CallId,
        reason: crate::messaging::types::HangupReason,
    ) {
        let kind =
            MessageKind::Call(crate::messaging::types::CallEvent::Hangup { call_id, reason });
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);

        let (peer_id, wire_bytes, _) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("call hangup prepare failed: {}", e);
                return;
            }
        };

        // A live hangup is ideal, but losing teardown leaves the remote UI stuck in-call.
        // Try live signaling first; if that fails, allow the normal reliable routes
        // (bridge mailbox / local offline queue) to carry the hangup by call_id.
        if self
            .send_live_call_signal(
                &peer_id,
                call_id,
                wire_bytes.clone(),
                "call hangup",
                3,
                false,
            )
            .await
            .is_ok()
        {
            return;
        }

        tracing::warn!(
            "call hangup live delivery failed for {}; falling back to reliable routes",
            peer_id
        );

        match self
            .route_wire_with_policy(
                &peer_id,
                call_id,
                wire_bytes,
                DeliveryClass::DirectMessage,
                true,
            )
            .await
        {
            Ok(outcome) => {
                tracing::info!(
                    "call hangup fallback delivered via {}",
                    outcome.route.as_str()
                );
                self.publish_transport_outcome(
                    call_id,
                    outcome.route.as_str(),
                    outcome.queue_depth,
                    outcome.latency_ms,
                )
                .await;
            }
            Err(error) => {
                tracing::warn!("call hangup fallback failed: {}", error);
            }
        }
    }

    /// Decline (reject) an incoming call — sends Declined hangup reason to the peer.
    pub async fn decline_call(&self, call_id: CallId, peer: PeerId) -> Result<()> {
        tracing::info!("[call] decline start peer={} call_id={}", peer, hex::encode(call_id));
        let ended_at = unix_now_secs();
        self.id_store.kv().save_call_log_entry(
            &hex::encode(call_id),
            &peer.to_base64(),
            "incoming",
            false,
            0,
            ended_at,
            ended_at,
            "rejected",
        );

        self.call_mgr.hangup(call_id).await?;
        self.revoke_direct_p2p_for_peer(&peer);

        let ended_state = crate::media::call::CallState::Ended {
            duration_secs: 0,
            reason: crate::media::call::EndReason::Rejected,
        };
        let _ = self
            .event_tx
            .send(ADAEvent::CallStateChanged {
                call_id,
                peer: peer.clone(),
                has_video: false,
                state: ended_state,
                answer_sdp: None,
            })
            .await;

        self.send_call_hangup(
            peer,
            call_id,
            crate::messaging::types::HangupReason::Declined,
        )
        .await;
        Ok(())
    }

    // =====================================================================
    // FILE TRANSFER
    // =====================================================================

    /// Send a file to a peer.
    ///
    /// ## Hybrid routing
    /// - Files **≥ `config.network.blob_threshold_bytes`** (default 256 KiB): stored
    ///   in the Iroh blob cache and announced via a `BlobRef` DM.  The receiver
    ///   pulls the bytes on demand using `fetch_file_blob()`.
    pub async fn send_file_from_path(
        &self,
        peer: PeerId,
        file_name: &str,
        mime_type: &str,
        path: std::path::PathBuf,
    ) -> Result<[u8; 16]> {
        let metadata = std::fs::metadata(&path)
            .map_err(|e| ADAError::Network(format!("metadata err {}", e)))?;
        let size = metadata.len();
        let capabilities = self.current_route_capabilities().await;

        if !capabilities.large_attachments && size > capabilities.max_attachment_bytes {
            return Err(ADAError::Transfer(format!(
                "attachments larger than {} bytes are disabled in the current censorship-safe route",
                capabilities.max_attachment_bytes
            )));
        }

        if size < self.config.network.blob_threshold_bytes || !capabilities.large_attachments {
            let data = std::fs::read(&path)
                .map_err(|e| ADAError::Transfer(format!("read file: {}", e)))?;
            return self.send_file(peer, file_name, mime_type, data).await;
        }

        let iroh_guard = self.iroh.read().await;
        if let Some(iroh) = iroh_guard.as_ref() {
            let blob_key = zeroize::Zeroizing::new(crate::crypto::symmetric::generate_key());
            let temp_dir = std::path::PathBuf::from(&self.config.storage.data_dir).join("blob_tmp");
            let (hash, plaintext_hash) = iroh
                .store_encrypted_blob_from_path_for_peer(path, &temp_dir, peer.0, &blob_key)
                .await?;

            let iroh_ref = Arc::clone(iroh);
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(
                    crate::network::relay::OFFLINE_MESSAGE_TTL_SECS,
                ))
                .await;
                iroh_ref.evict_blob(&hash).await;
            });

            // Deliver per-transfer E2EE key over Double Ratchet DM before announcing BlobRef.
            let key_msg = Message::new(
                self.identity.peer_id.clone(),
                Some(peer.clone()),
                MessageKind::BlobKey {
                    hash,
                    key: *blob_key,
                    plaintext_hash,
                },
            );
            let _ = self.send_message(key_msg).await;

            let mut file_id = [0u8; 16];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut file_id);

            let kind = MessageKind::BlobRef {
                file_id,
                name: file_name.to_string(),
                size,
                mime_type: mime_type.to_string(),
                hash,
            };
            let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);
            let result = self.send_message(msg).await;

            if let Some(relay_url) = iroh.home_relay_url() {
                let hint_kind = MessageKind::IrohHint { relay_url };
                let hint_msg =
                    Message::new(self.identity.peer_id.clone(), Some(peer.clone()), hint_kind);
                if let Ok((hint_peer, hint_wire, _)) = self.prepare_message(hint_msg).await {
                    let _ = self.try_deliver_wire(&hint_peer, hint_wire).await;
                }
            }

            result.map(|_| file_id)
        } else {
            Err(ADAError::Network(
                "Iroh transport not available for streaming".into(),
            ))
        }
    }

    /// - Smaller files use the legacy chunked transfer (encrypted chunks in-band).
    pub async fn send_file(
        &self,
        peer: PeerId,
        file_name: &str,
        mime_type: &str,
        data: Vec<u8>,
    ) -> Result<[u8; 16]> {
        let capabilities = self.current_route_capabilities().await;
        if !capabilities.large_attachments && data.len() as u64 > capabilities.max_attachment_bytes
        {
            return Err(ADAError::Transfer(format!(
                "attachments larger than {} bytes are disabled in the current censorship-safe route",
                capabilities.max_attachment_bytes
            )));
        }

        // ── Iroh Blobs path: large files (E2EE + recipient ACL) ──────────────
        if data.len() as u64 >= self.config.network.blob_threshold_bytes {
            let iroh_guard = self.iroh.read().await;
            if let Some(iroh) = iroh_guard.as_ref() {
                let size = data.len() as u64;
                let blob_key = zeroize::Zeroizing::new(crate::crypto::symmetric::generate_key());
                let (hash, plaintext_hash) = iroh
                    .store_encrypted_blob_for_peer(&data, peer.0, &blob_key)
                    .await?;
                // Keep blobs long enough for offline-delivered BlobRef messages
                // to be fetched by the recipient.
                let iroh_ref = Arc::clone(iroh);
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(
                        crate::network::relay::OFFLINE_MESSAGE_TTL_SECS,
                    ))
                    .await;
                    iroh_ref.evict_blob(&hash).await;
                });

                // Deliver per-transfer E2EE key over Double Ratchet DM before announcing BlobRef.
                let key_msg = Message::new(
                    self.identity.peer_id.clone(),
                    Some(peer.clone()),
                    MessageKind::BlobKey {
                        hash,
                        key: *blob_key,
                        plaintext_hash,
                    },
                );
                let _ = self.send_message(key_msg).await;

                let mut file_id = [0u8; 16];
                rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut file_id);
                let kind = MessageKind::BlobRef {
                    file_id,
                    name: file_name.to_string(),
                    size,
                    mime_type: mime_type.to_string(),
                    hash,
                };
                let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);
                let result = self.send_message(msg).await;

                if let Some(relay_url) = iroh.home_relay_url() {
                    let hint_kind = MessageKind::IrohHint { relay_url };
                    let hint_msg =
                        Message::new(self.identity.peer_id.clone(), Some(peer), hint_kind);
                    if let Ok((hint_peer, hint_wire, _)) = self.prepare_message(hint_msg).await {
                        let _ = self.try_deliver_wire(&hint_peer, hint_wire).await;
                    }
                }

                return result;
            }
        }

        // ── Legacy chunked transfer (small files or iroh unavailable) ────────
        let path = std::path::Path::new(file_name);
        let meta = self
            .transfer_mgr
            .send_file(peer.clone(), path, mime_type.to_string(), data)
            .await?;
        let transfer_id = meta.id;

        // Notify peer via message
        let kind = MessageKind::File {
            file_id: meta.id,
            name: meta.file_name.clone(),
            size: meta.file_size,
            mime_type: meta.mime_type.clone(),
            checksum: meta.checksum,
            encryption_key: meta.encryption_key,
            chunk_count: meta.chunk_count,
        };
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer), kind);
        self.send_message(msg).await?;

        Ok(transfer_id)
    }

    fn save_blob_key(&self, hash: &[u8; 32], key: &[u8; 32], plaintext_hash: &[u8; 32]) {
        let mut payload = zeroize::Zeroizing::new(Vec::with_capacity(64));
        payload.extend_from_slice(key);
        payload.extend_from_slice(plaintext_hash);
        let kv_key = format!("blob.key.{}", hex::encode(hash));
        if let Err(e) = self.id_store.kv().save_secret_blob(&kv_key, &payload) {
            tracing::warn!("blob_key: failed to persist key for {}: {}", hex::encode(hash), e);
        }
    }

    fn load_blob_key(&self, hash: &[u8; 32]) -> Option<(zeroize::Zeroizing<[u8; 32]>, [u8; 32])> {
        let kv_key = format!("blob.key.{}", hex::encode(hash));
        let plain = self.id_store.kv().load_secret_blob(&kv_key).ok()??;
        if plain.len() != 64 {
            return None;
        }
        let mut key = zeroize::Zeroizing::new([0u8; 32]);
        let mut pt_hash = [0u8; 32];
        key.copy_from_slice(&plain[..32]);
        pt_hash.copy_from_slice(&plain[32..64]);
        Some((key, pt_hash))
    }

    /// Fetch a file that a peer offered via Iroh Blobs.
    ///
    /// Call this after receiving an `ADAEvent::BlobAvailable` event.
    /// The returned bytes are blake3-verified against `hash` and decrypted via
    /// `ADABLB01` using the per-transfer E2EE key delivered in `MessageKind::BlobKey`.
    pub async fn fetch_file_blob(&self, peer: &PeerId, hash: [u8; 32]) -> Result<Vec<u8>> {
        let allow_direct = self.direct_p2p_for_file(peer).await;
        let iroh = self
            .iroh
            .read()
            .await
            .clone()
            .ok_or_else(|| ADAError::Network("iroh transport not available".into()))?;
        let mut last_err: Option<ADAError> = None;
        for attempt in 0..10 {
            match iroh.fetch_blob_with_route(&peer.0, &hash, allow_direct).await {
                Ok((bytes, _route)) => {
                    self.end_direct_p2p_if_idle(peer);
                    if bytes.starts_with(crate::network::iroh_transport::BLOB_E2EE_MAGIC) {
                        let (key, pt_hash) = self.load_blob_key(&hash).ok_or_else(|| {
                            ADAError::Crypto("Missing E2EE decryption key for blob".into())
                        })?;
                        return crate::network::iroh_transport::decrypt_blob_bytes(
                            &bytes, &key, &pt_hash,
                        );
                    }
                    if let Some((key, pt_hash)) = self.load_blob_key(&hash) {
                        return crate::network::iroh_transport::decrypt_blob_bytes(
                            &bytes, &key, &pt_hash,
                        );
                    }
                    return Ok(bytes);
                }
                Err(e) => {
                    tracing::warn!(
                        "fetch_file_blob attempt {}/10 failed for {}: {}",
                        attempt + 1,
                        hex::encode(hash),
                        e
                    );
                    last_err = Some(e);
                    if attempt < 9 {
                        let secs = 2u64.saturating_mul((attempt + 1) as u64);
                        tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                    }
                }
            }
        }
        self.end_direct_p2p_if_idle(peer);
        Err(last_err.unwrap_or_else(|| ADAError::Network("blob fetch failed".into())))
    }

    pub async fn fetch_file_blob_to_path(
        &self,
        peer: &PeerId,
        hash: [u8; 32],
        dest_path: &std::path::Path,
    ) -> Result<()> {
        let allow_direct = self.direct_p2p_for_file(peer).await;
        let iroh = self
            .iroh
            .read()
            .await
            .clone()
            .ok_or_else(|| ADAError::Network("iroh transport not available".into()))?;
        let mut last_err: Option<ADAError> = None;
        let blob_key_opt = self.load_blob_key(&hash);

        for attempt in 0..10 {
            let enc_tmp_path = if blob_key_opt.is_some() {
                Some(dest_path.with_extension("ada_enc_tmp"))
            } else {
                None
            };
            let target_path = enc_tmp_path.as_deref().unwrap_or(dest_path);
            match iroh
                .fetch_blob_to_file_with_route(&peer.0, &hash, target_path, allow_direct)
                .await
            {
                Ok(_route) => {
                    self.end_direct_p2p_if_idle(peer);
                    if let (Some(tmp_path), Some((key, pt_hash))) =
                        (enc_tmp_path.as_ref(), blob_key_opt.as_ref())
                    {
                        let dec_res = crate::network::iroh_transport::decrypt_blob_file_streaming(
                            tmp_path, dest_path, key, pt_hash,
                        )
                        .await;
                        let _ = tokio::fs::remove_file(tmp_path).await;
                        return dec_res;
                    }
                    // Guard against an encrypted blob arriving before BlobKey was stored.
                    if let Ok(mut f) = tokio::fs::File::open(dest_path).await {
                        use tokio::io::AsyncReadExt;
                        let mut magic = [0u8; 8];
                        if f.read_exact(&mut magic).await.is_ok()
                            && &magic == crate::network::iroh_transport::BLOB_E2EE_MAGIC
                        {
                            drop(f);
                            if let Some((key, pt_hash)) = self.load_blob_key(&hash) {
                                let tmp_path = dest_path.with_extension("ada_enc_tmp");
                                let _ = tokio::fs::rename(dest_path, &tmp_path).await;
                                let dec_res =
                                    crate::network::iroh_transport::decrypt_blob_file_streaming(
                                        &tmp_path, dest_path, &key, &pt_hash,
                                    )
                                    .await;
                                let _ = tokio::fs::remove_file(&tmp_path).await;
                                return dec_res;
                            }
                            let _ = tokio::fs::remove_file(dest_path).await;
                            return Err(ADAError::Crypto(
                                "Missing E2EE decryption key for encrypted blob".into(),
                            ));
                        }
                    }
                    return Ok(());
                }
                Err(e) => {
                    if let Some(tmp_path) = enc_tmp_path {
                        let _ = tokio::fs::remove_file(tmp_path).await;
                    }
                    tracing::warn!(
                        "fetch_file_blob_to_path attempt {}/10 failed for {}: {}",
                        attempt + 1,
                        hex::encode(hash),
                        e
                    );
                    last_err = Some(e);
                    if attempt < 9 {
                        let secs = 2u64.saturating_mul((attempt + 1) as u64);
                        tokio::time::sleep(std::time::Duration::from_secs(secs)).await;
                    }
                }
            }
        }
        self.end_direct_p2p_if_idle(peer);
        Err(last_err.unwrap_or_else(|| ADAError::Network("blob fetch_to_file failed".into())))
    }

    // =====================================================================
    // IDENTITY & PEERS
    // =====================================================================

    /// Save identity to persistent storage
    pub fn save_identity(&self, passphrase: &[u8]) -> Result<()> {
        self.id_store.save_identity(&self.identity, passphrase)
    }

    /// Get our public bundle (to share with others)
    pub fn public_bundle(&self) -> PublicBundle {
        let mut bundle = self.identity.public_bundle();
        // Reserve a distinct OPK from the persisted pool so repeated bundle shares
        // don't hand the same one-time pre-key to multiple peers.
        let opk = self
            .prekeys
            .try_write()
            .ok()
            .and_then(|mut pk| pk.reserve_opk())
            .or_else(|| {
                self.prekeys
                    .try_read()
                    .ok()
                    .and_then(|pk| pk.opks_peek_first())
            });
        if let Some((opk_pub, opk_id)) = opk {
            bundle.opk_public = Some(opk_pub);
            bundle.opk_id = Some(opk_id);
        }
        if let Ok(guard) = self.iroh.try_read() {
            if let Some(iroh) = guard.as_ref() {
                bundle.relay_url = iroh.home_relay_url();
            }
        }
        bundle
    }

    /// Build the contact card JSON (for QR code). Reserves a distinct OPK from the pool.
    pub fn contact_card_json(&self) -> Result<String> {
        let opk = self
            .prekeys
            .try_write()
            .ok()
            .and_then(|mut pk| pk.reserve_opk())
            .or_else(|| {
                self.prekeys
                    .try_read()
                    .ok()
                    .and_then(|pk| pk.opks_peek_first())
            });
        let relay_url = self
            .iroh
            .try_read()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|iroh| iroh.home_relay_url()));
        crate::pattern_auth::contact_card_json(&self.identity, opk, relay_url.as_deref())
    }

    /// Force an immediate SPK + PQ-SPK rotation (moving the previous pair into the
    /// 14-day grace window and persisting the new state to `keys.db`).
    pub async fn force_rotate_spk(&self) -> Result<()> {
        let _ = self
            .prekeys
            .write()
            .await
            .rotate_spk_with_identity(&self.identity, true)?;
        Ok(())
    }

    /// Get local peer ID
    pub fn peer_id(&self) -> &PeerId {
        &self.identity.peer_id
    }

    /// Get conversation list
    pub fn conversations(&self) -> Vec<crate::messaging::store::Conversation> {
        self.messages.list_conversations()
    }

    /// Search conversations by display name or local message history.
    pub fn search_conversations(&self, query: &str) -> Vec<crate::messaging::store::Conversation> {
        self.messages.search_conversations(query)
    }

    // =====================================================================
    // INCOGNITO CHATS (ephemeral per-contact identities)
    // =====================================================================

    /// Open an incognito chat with `peer_id`.
    ///
    /// Generates a fresh X25519 ephemeral IK for this conversation only.
    /// Returns a v3 QR contact card JSON that the peer scans — their X3DH
    /// will address the ephemeral key, not the long-term IK, so this chat
    /// cannot be linked to other conversations by a passive observer.
    ///
    /// The ephemeral key is persisted in the KV store under
    /// `incognito/ik/<peer_b64>` so it survives an app restart.
    pub fn create_incognito_chat(&self, peer_id: &PeerId) -> Result<String> {
        let peer_b64 = peer_id.to_base64();
        let kv_key = format!("incognito/ik/{}", peer_b64);

        // Re-use the existing key if we already opened an incognito chat with this peer.
        let eph_key = if let Some(bytes) = self.id_store.kv().get(&kv_key) {
            let arr: [u8; 32] = bytes
                .try_into()
                .map_err(|_| ADAError::Storage("Corrupt incognito key".into()))?;
            EphemeralContactKey::from_secret_bytes(arr)
        } else {
            let key = EphemeralContactKey::generate();
            self.id_store
                .kv()
                .set(&kv_key, key.to_secret_bytes().to_vec())?;
            key
        };

        // Register ephemeral_pub → conversation in the alias map (in-memory).
        self.ephemeral_aliases
            .write()
            .insert(eph_key.public, ConversationId::Direct(peer_id.clone()));

        let relay_url = self
            .iroh
            .try_read()
            .ok()
            .and_then(|guard| guard.as_ref().and_then(|iroh| iroh.home_relay_url()));
        crate::pattern_auth::ephemeral_contact_card_json(
            &self.identity,
            &eph_key.public,
            relay_url.as_deref(),
        )
    }

    /// Return the per-peer delivery token, creating one if it doesn't exist yet.
    /// The token is stored in the KV store so it survives restart.
    fn get_or_create_delivery_token(&self, peer: &PeerId) -> [u8; 32] {
        let peer_b64 = peer.to_base64();
        {
            let guard = self.delivery_tokens.read();
            if let Some(t) = guard.get(&peer_b64) {
                return *t;
            }
        }
        // Not cached — check KV store.
        let kv_key = format!("relay/token/{}", peer_b64);
        if let Some(bytes) = self.id_store.kv().get(&kv_key) {
            if let Ok(arr) = bytes.try_into() as std::result::Result<[u8; 32], _> {
                self.delivery_tokens.write().insert(peer_b64, arr);
                return arr;
            }
        }
        // Generate fresh token.
        let mut token = [0u8; 32];
        use rand::RngCore;
        rand::rngs::OsRng.fill_bytes(&mut token);
        let _ = self.id_store.kv().set(&kv_key, token.to_vec());
        self.delivery_tokens.write().insert(peer_b64, token);
        token
    }

    /// Get messages in a conversation
    pub fn get_messages(&self, conv: &ConversationId, limit: usize) -> Vec<Message> {
        self.messages.get_messages(conv, None, limit)
    }

    /// Delete a single message by its 16-byte ID (local only).
    pub fn delete_message(&self, msg_id: &[u8; 16]) -> Result<()> {
        self.messages.delete_message(msg_id)
    }

    /// Delete an entire conversation and all its messages (local only).
    pub fn delete_conversation(&self, conv: &ConversationId) -> Result<()> {
        self.messages.delete_conversation(conv)
    }

    /// Clear all messages in a conversation, keeping the conversation entry.
    pub fn clear_conversation_messages(&self, conv: &ConversationId) -> Result<()> {
        self.messages.clear_messages(conv)
    }

    /// Delete a message locally **and** ask the peer to delete their copy.
    /// The peer will only honour the request if we are the original author of
    /// the target message (enforced on the receiving end).
    pub async fn delete_message_for_everyone(
        &self,
        peer: &PeerId,
        msg_id: &[u8; 16],
    ) -> Result<()> {
        // Delete locally first (so the UI updates immediately even if send fails)
        self.messages.delete_message(msg_id)?;
        // Send delete-request to the peer
        let req = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::DeleteRequest {
                target_msg_id: *msg_id,
            },
        );
        self.send_message(req).await.map(|_| ())
    }

    /// Add a bridge for censorship circumvention
    pub async fn add_bridge(&self, bridge_line: &str) -> Result<()> {
        self.bridges.write().await.add_bridge_line(bridge_line)
    }

    /// Set obfuscation mode
    pub async fn set_obfuscation(&self, mode: ObfuscationMode) {
        self.bridges.write().await.set_mode(mode);
    }

    // =====================================================================
    // INTERNAL
    // =====================================================================

    /// Handle a message received on the iroh QUIC endpoint.
    /// Processes raw encrypted bytes received from a local offline mesh (BLE/Wi-Fi).
    pub async fn receive_mesh_bytes(&self, peer: PeerId, bytes: Vec<u8>) -> Result<()> {
        self.active_mesh_peers.write().insert(peer.clone());

        if bytes.is_empty() {
            tracing::info!(
                "local_mesh: peer {} connected, flushing offline queue",
                peer
            );
            self.flush_offline_queue_for(&peer).await;
            return Ok(());
        }

        match bincode::deserialize::<WireEnvelope>(&bytes) {
            Ok(WireEnvelope::Dm(wire)) => {
                if wire.sender != peer {
                    tracing::warn!(
                        "local_mesh: transport peer {} != wire.sender {} — dropping",
                        peer,
                        wire.sender
                    );
                    return Err(ADAError::InvalidSignature);
                }
                self.receive_encrypted_wire(wire).await
            }
            Ok(WireEnvelope::Group(skm)) => {
                self.receive_group_wire(peer.0, skm).await;
                Ok(())
            }
            Ok(WireEnvelope::WebRtcProxy(_)) => {
                // Ignore WebRTC proxy frames on offline mesh for now
                tracing::warn!("Ignoring WebRTC proxy on local mesh");
                Ok(())
            }
            Err(e) => {
                tracing::warn!(
                    "local_mesh: failed to deserialize WireEnvelope from {}: {}",
                    peer,
                    e
                );
                Err(ADAError::Serialization(e))
            }
        }
    }

    /// Mark a local mesh peer as disconnected
    pub fn disconnect_mesh_peer(&self, peer: &PeerId) {
        self.active_mesh_peers.write().remove(peer);
        tracing::info!("local_mesh: peer {} disconnected", peer);
    }

    /// Returns reference to the MeshRadioRouter engine
    pub fn mesh_radio_router(&self) -> &Arc<crate::network::mesh_radio::MeshRadioRouter> {
        &self.mesh_radio_router
    }

    /// Generates a signed, rotating `BeaconV2` (111 bytes) for off-grid radio discovery.
    /// Never leaks the raw 32-byte Ed25519 PeerId or static short ID over the air.
    pub fn generate_mesh_beacon(&self) -> Vec<u8> {
        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let beacon = crate::network::mesh_radio::CompactFrame::new_signed_beacon(
            &self.identity.signing_key,
            rand::random::<u16>(),
            now_secs,
        );
        beacon.encode().to_vec()
    }

    /// Enables or disables multi-hop epidemic DTN relay forwarding in `MeshRadioRouter`.
    pub fn set_mesh_dtn_relay_enabled(&self, enabled: bool) {
        self.mesh_radio_router.set_relay_enabled(enabled);
    }

    /// Returns a JSON array of active (non-expired) cryptographically verified radio routes.
    pub fn list_mesh_radio_routes_json(&self) -> String {
        let items: Vec<serde_json::Value> = self
            .mesh_radio_router
            .active_routes_snapshot()
            .into_iter()
            .map(|r| {
                serde_json::json!({
                    "peer_id": PeerId(r.peer_id).to_base64(),
                    "transport": r.transport,
                    "hw_addr": r.hw_addr,
                    "rssi_dbm": r.rssi_dbm,
                })
            })
            .collect();
        serde_json::Value::Array(items).to_string()
    }

    /// Registers a peer's full PeerId with its 4-byte short ID for radio frames
    pub fn register_mesh_radio_peer(&self, peer: PeerId) -> u32 {
        let short_id = crate::network::mesh_radio::compute_short_id(&peer.0);
        self.mesh_radio_router.register_peer(short_id, peer.0);
        short_id
    }

    /// Updates link metrics (RSSI, SNR) for a specific peer over a radio transport
    pub fn update_mesh_radio_metrics(
        &self,
        peer: &PeerId,
        transport: crate::network::mesh_radio::RadioTransportKind,
        hw_addr: String,
        rssi_dbm: i8,
    ) {
        self.mesh_radio_router.update_route(peer.0, transport, hw_addr, rssi_dbm);
    }

    /// Handles a raw binary radio frame received from BLE Coded PHY, Wi-Fi Aware NAN, or LAN Multicast.
    ///
    /// Security properties (Stage 4):
    /// - Beacons require a valid Ed25519-signed rotating `BeaconV2` from a known contact.
    /// - DataConfirm ACKs are emitted ONLY after `sender_id` resolves to a known contact AND
    ///   `receive_mesh_bytes` successfully authenticates/decrypts the E2EE payload (zero ACK reflection!).
    /// - AckReceived permanently purges delivered DTN bundles from SQLite via `ack_dtn`.
    pub async fn handle_incoming_radio_frame(
        &self,
        raw_bytes: &[u8],
        transport: crate::network::mesh_radio::RadioTransportKind,
        hw_addr: String,
        rssi_dbm: i8,
    ) -> Result<Option<Vec<u8>>> {
        use bytes::Bytes;
        use crate::network::mesh_radio::{CompactFrame, MeshProcessResult};

        let bytes = Bytes::copy_from_slice(raw_bytes);
        let result = self.mesh_radio_router.process_incoming_frame(bytes, transport, hw_addr, rssi_dbm)
            .map_err(|e| ADAError::Network(format!("mesh_radio error: {}", e)))?;

        match result {
            MeshProcessResult::BeaconDiscovered { peer_id, .. } => {
                let peer = PeerId(peer_id);
                self.active_mesh_peers.write().insert(peer.clone());
                let dtn_bundles = self.mesh_radio_router.peek_due_dtn(&peer_id);
                for bundle in dtn_bundles {
                    let _ = self.event_tx.send(ADAEvent::SendViaLocalMesh {
                        peer: peer.clone(),
                        payload: bundle.encrypted_payload.to_vec(),
                    }).await;
                }
                Ok(None)
            }
            MeshProcessResult::PayloadComplete {
                sender_id,
                sender_short_id,
                msg_id,
                payload,
                needs_ack,
            } => {
                let peer_raw = match sender_id {
                    Some(p) => p,
                    None => {
                        tracing::warn!(
                            "mesh_radio: dropping payload from unknown short_id 0x{:08X} without ACK",
                            sender_short_id
                        );
                        return Ok(None);
                    }
                };
                let peer = PeerId(peer_raw);
                if self.id_store.load_peer_bundle(&peer).ok().flatten().is_none() {
                    tracing::warn!(
                        "mesh_radio: dropping payload from unregistered peer {} without ACK",
                        peer
                    );
                    return Ok(None);
                }

                // Only confirm via link-layer ACK after E2EE wire authentication succeeds.
                if let Err(e) = self.receive_mesh_bytes(peer.clone(), payload.to_vec()).await {
                    tracing::warn!(
                        "mesh_radio: dropping unauthenticated/corrupt payload from {}: {}",
                        peer,
                        e
                    );
                    return Ok(None);
                }

                self.active_mesh_peers.write().insert(peer);
                let ack_bytes = if needs_ack {
                    let ack = CompactFrame::new_ack(
                        self.mesh_radio_router.local_short_id(),
                        sender_short_id,
                        msg_id,
                        4,
                    );
                    Some(ack.encode().to_vec())
                } else {
                    None
                };

                Ok(ack_bytes)
            }
            MeshProcessResult::AckReceived { sender_short_id, msg_id } => {
                let purged = self.mesh_radio_router.ack_dtn(sender_short_id, msg_id);
                tracing::debug!(
                    "mesh_radio: ACK received for msg_id {} from 0x{:08X} (purged {} DTN bundle(s))",
                    msg_id,
                    sender_short_id,
                    purged
                );
                Ok(None)
            }
            MeshProcessResult::FragmentBuffered { .. } => Ok(None),
            MeshProcessResult::Forward { forward_frame, recipient_short_id, ttl, jitter_ms } => {
                tracing::debug!(
                    "mesh_radio: forwarding multi-hop packet to short_id 0x{:08X} (ttl={}, jitter={}ms)",
                    recipient_short_id,
                    ttl,
                    jitter_ms
                );
                Ok(Some(forward_frame.to_vec()))
            }
            MeshProcessResult::DuplicateSuppressed => {
                tracing::trace!("mesh_radio: suppressed duplicate packet");
                Ok(None)
            }
            MeshProcessResult::Ignored => Ok(None),
        }
    }

    /// Prepares fragmented radio frames for sending a message payload over the optimal radio link.
    pub fn prepare_mesh_radio_frames(
        &self,
        target: &PeerId,
        wire_bytes: &[u8],
        transport: Option<crate::network::mesh_radio::RadioTransportKind>,
        requires_ack: bool,
    ) -> Result<Vec<Vec<u8>>> {
        use bytes::Bytes;
        use crate::network::mesh_radio::{compute_short_id, CompactFrame, FrameType, RadioTransportKind};

        let target_short_id = compute_short_id(&target.0);
        self.mesh_radio_router.register_peer(target_short_id, target.0);

        let chosen_transport = transport
            .or_else(|| {
                self.mesh_radio_router
                    .select_best_route(&target.0, wire_bytes.len())
                    .map(|r| r.transport)
            })
            .unwrap_or(RadioTransportKind::BleCodedPhy);

        let mtu = chosen_transport.default_mtu();
        let frame_type = if requires_ack {
            FrameType::DataConfirm
        } else {
            FrameType::DataNonConf
        };
        let msg_id = self.mesh_radio_router.bind_dtn_transmission(
            &target.0,
            wire_bytes,
            rand::random::<u16>(),
        );

        let frames = CompactFrame::fragment_payload(
            frame_type,
            self.mesh_radio_router.local_short_id(),
            target_short_id,
            msg_id,
            Bytes::copy_from_slice(wire_bytes),
            mtu,
            4,
        ).map_err(|e| ADAError::Network(format!("mesh_radio fragment error: {}", e)))?;

        let encoded = frames.into_iter().map(|f| f.encode().to_vec()).collect();
        Ok(encoded)
    }

    fn record_local_sdp_ice_creds(&self, peer: &PeerId, sdp: &str) {
        if let Some((ufrag, _pwd)) = crate::media::webrtc_proxy::extract_sdp_ice_credentials(sdp) {
            {
                let mut map = self.media_ice_creds.write();
                let entry = map.entry(peer.0).or_default();
                entry.local_ufrag = ufrag.clone();
            }
            if let Some(proxy) = self.media_proxies.read().get(peer) {
                proxy.set_local_ice_ufrag(ufrag);
            }
        }
    }

    fn record_remote_sdp_ice_creds(&self, peer: &PeerId, sdp: &str) {
        if let Some((ufrag, pwd)) = crate::media::webrtc_proxy::extract_sdp_ice_credentials(sdp) {
            {
                let mut map = self.media_ice_creds.write();
                let entry = map.entry(peer.0).or_default();
                entry.remote_ufrag = ufrag.clone();
                entry.remote_pwd = pwd.clone();
            }
            if let Some(proxy) = self.media_proxies.read().get(peer) {
                proxy.set_remote_ice_credentials(ufrag, pwd);
            }
        }
    }

    /// Starts the authenticated WebRTC local media proxy for a given peer.
    /// Returns the local UDP port that WebRTC should connect to.
    pub async fn start_webrtc_proxy(self: &Arc<Self>, peer_id: PeerId) -> Result<u16> {
        let mut proxies = self.media_proxies.write();
        if let Some(proxy) = proxies.get(&peer_id) {
            tracing::info!(
                "[call] webrtc proxy reuse peer={} port={}",
                peer_id,
                proxy.local_port()
            );
            return Ok(proxy.local_port());
        }

        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(1024);

        let core_weak = Arc::downgrade(self);
        let peer_clone = peer_id.clone();
        let peer_for_log = peer_id.clone();

        // Spawn a background task to route outbound UDP packets from the proxy -> ADA network
        // strictly through `route_media_wire` (Circuit B when mutually consented, else
        // policy-routed live delivery honoring `relay_only` and `ConnectionProfile`).
        tokio::spawn(async move {
            while let Some(udp_payload) = rx.recv().await {
                if let Some(core) = core_weak.upgrade() {
                    let wire_bytes = bincode::serialize(&WireEnvelope::WebRtcProxy(udp_payload))
                        .unwrap_or_default();
                    if !wire_bytes.is_empty() {
                        core.route_media_wire(&peer_clone, wire_bytes).await;
                    }
                } else {
                    break;
                }
            }
        });

        let proxy =
            Arc::new(crate::media::webrtc_proxy::WebRtcProxy::start(peer_id.clone(), tx).await?);
        if let Some(creds) = self.media_ice_creds.read().get(&peer_id.0).cloned() {
            if !creds.local_ufrag.is_empty() {
                proxy.set_local_ice_ufrag(creds.local_ufrag);
            }
            if !creds.remote_ufrag.is_empty() && !creds.remote_pwd.is_empty() {
                proxy.set_remote_ice_credentials(creds.remote_ufrag, creds.remote_pwd);
            }
        }
        let port = proxy.local_port();
        proxies.insert(peer_id.clone(), proxy);
        drop(proxies);

        // If user explicitly configured `AlwaysForMediaAndFiles` (verified contact) and
        // global policy allows, automatically propose ephemeral Circuit B for this call.
        if self.peer_direct_p2p_policy(&peer_id) == DirectP2pPolicy::AlwaysForMediaAndFiles
            && self.direct_p2p_block_reason(&peer_id).is_none()
        {
            let core_auto = Arc::clone(self);
            let peer_auto = peer_id;
            tokio::spawn(async move {
                let _ = core_auto.consent_direct_p2p_locally(&peer_auto).await;
            });
        }

        tracing::info!("[call] webrtc proxy started peer={} port={}", peer_for_log, port);
        Ok(port)
    }

    /// Stops the media proxy for a peer and revokes any ephemeral Direct P2P session grant.
    pub fn stop_webrtc_proxy(&self, peer_id: &PeerId) {
        self.media_proxies.write().remove(peer_id);
        self.media_ice_creds.write().remove(&peer_id.0);
        self.revoke_direct_p2p_for_peer(peer_id);
    }

    async fn handle_iroh_message(&self, msg: crate::network::iroh_transport::IrohMessage) {
        tracing::debug!(
            "iroh message from {}: {} bytes",
            hex::encode(msg.from),
            msg.data.len()
        );

        // Immediately mark sender as online (we just received data from them).
        if self.online_peers.write().insert(msg.from) {
            let _ = self
                .event_tx
                .send(ADAEvent::PeerOnline(PeerId(msg.from)))
                .await;
        }
        match bincode::deserialize::<WireEnvelope>(&msg.data) {
            Ok(WireEnvelope::Dm(wire)) => {
                // Security: cross-check the TLS-authenticated iroh NodeId (msg.from)
                // against the claimed sender in the wire message (wire.sender.0).
                // iroh authenticates the transport peer via TLS using their Ed25519 key,
                // which is identical to the ADA PeerId.  A mismatch means a relay or
                // MITM forwarded someone else's encrypted blob over our channel — reject it.
                if wire.sender.0 != msg.from {
                    tracing::warn!(
                        "iroh: transport NodeId {} ≠ wire.sender {} — dropping (possible relay attack)",
                        hex::encode(msg.from),
                        hex::encode(wire.sender.0)
                    );
                    return;
                }
                if let Err(e) = self.receive_encrypted_wire(wire).await {
                    tracing::warn!("iroh: failed to decrypt DM wire message: {}", e);
                }
            }
            Ok(WireEnvelope::WebRtcProxy(payload)) => {
                if let Some(proxy) = self.media_proxies.read().get(&PeerId(msg.from)) {
                    proxy.deliver_inbound(payload);
                }
            }

            Ok(WireEnvelope::Group(skm)) => {
                self.receive_group_wire(msg.from, skm).await;
            }
            Err(e) => tracing::warn!("iroh: failed to deserialize WireEnvelope: {}", e),
        }
    }

    async fn handle_bridge_delivery(&self, envelope: BridgeEnvelope) -> Result<()> {
        self.decrement_bridge_mailbox_depth();
        match bincode::deserialize::<WireEnvelope>(&envelope.wire_bytes) {
            Ok(WireEnvelope::Dm(wire)) => {
                if wire.sender.0 != envelope.sender {
                    tracing::warn!(
                        "bridge: envelope.sender {} != wire.sender {} — dropping poisoned DM envelope",
                        hex::encode(envelope.sender),
                        hex::encode(wire.sender.0)
                    );
                    return Ok(());
                }
                self.receive_encrypted_wire(wire).await
            }
            Ok(WireEnvelope::Group(skm)) => {
                // Group fan-out envelopes travel the bridge/mailbox lane exactly like
                // DMs: `send_group_message_internal()` fans out per member through
                // `deliver_wire()`, which may pick the bridge route.
                //
                // Until this arm existed, group envelopes were rejected here. The
                // mailbox listener only acks `Ok(())`, so every group message sent
                // over a bridge was silently dropped *and* left in the server queue,
                // to be redelivered on every reconnect until the mailbox filled up.
                //
                // Trust model: `envelope.sender` is authenticated by the bridge when
                // the envelope is submitted (Ed25519 signature over the push
                // challenge) but, unlike iroh's TLS-authenticated NodeId, it is not
                // bound to the transport. `receive_group_wire()` therefore still
                // enforces `skm.sender == envelope.sender` and verifies the identity
                // signature on the inner `Message` against `msg.sender`, so a forged
                // sender cannot inject group content — the check is simply no longer
                // backed by the transport itself.
                self.receive_group_wire(envelope.sender, skm).await;
                Ok(())
            }
            Ok(WireEnvelope::WebRtcProxy(payload)) => {
                if let Some(proxy) = self.media_proxies.read().get(&PeerId(envelope.sender)) {
                    proxy.deliver_inbound(payload);
                }
                Ok(())
            }

            // Envelopes this build cannot decode (unknown or future wire kind) land
            // here. Return an error so they are NOT acked: an older peer must not
            // silently consume a message it cannot present. The server-side mailbox
            // TTL is what stops such envelopes from being redelivered forever.
            Err(error) => Err(ADAError::Bridge(format!(
                "bridge wire deserialize failed (not acked): {}",
                error
            ))),
        }
    }

    /// Process an incoming group message (Sender Key encrypted).
    async fn receive_group_wire(
        &self,
        transport_sender: [u8; 32],
        skm: crate::group::sender_keys::SenderKeyMessage,
    ) {
        // Security: verify transport sender matches claimed sender in SenderKeyMessage.
        if skm.sender.0 != transport_sender {
            tracing::warn!(
                "group: transport NodeId {} ≠ skm.sender {} — dropping",
                hex::encode(transport_sender),
                hex::encode(skm.sender.0)
            );
            return;
        }

        // Security: enforce active group membership BEFORE touching SenderKey state.
        if !self.groups.is_member(&skm.group_id, &skm.sender) {
            tracing::warn!(
                "group: non-member {} attempted to send to group {} — dropping",
                skm.sender,
                hex::encode(skm.group_id)
            );
            return;
        }

        // Verify sender's Ed25519 signature on the ciphertext (binds group_id + sender).
        if let Err(e) = skm.verify() {
            tracing::warn!("group: invalid signature: {}", e);
            return;
        }

        // Decrypt with Sender Key.
        let plaintext = match self.groups.decrypt_group_message(&skm) {
            Ok(pt) => pt,
            Err(e) => {
                tracing::debug!("group: decrypt failed (not for us?): {}", e);
                return;
            }
        };

        let msg: Message = match bincode::deserialize(&plaintext) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!("group: message deserialise failed: {}", e);
                return;
            }
        };

        // Strict inner-to-outer binding: prevent cross-group or cross-sender injection.
        let gid = match msg.group_id {
            Some(gid) if gid == skm.group_id => gid,
            _ => {
                tracing::warn!(
                    "group: inner msg.group_id {:?} does not match skm.group_id {} — dropping",
                    msg.group_id,
                    hex::encode(skm.group_id)
                );
                return;
            }
        };
        if msg.sender != skm.sender {
            tracing::warn!(
                "group: inner msg.sender {} != skm.sender {} — dropping",
                msg.sender,
                skm.sender
            );
            return;
        }

        // Timestamp bounds & payload size check (same bounds as DMs).
        {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let min_ts = now.saturating_sub(
                crate::network::relay::OFFLINE_MESSAGE_TTL_SECS
                    + MESSAGE_TIMESTAMP_PAST_GRACE_SECS,
            );
            let max_ts = now.saturating_add(MESSAGE_TIMESTAMP_FUTURE_SKEW_SECS);
            if msg.timestamp < min_ts || msg.timestamp > max_ts {
                tracing::warn!(
                    "group: message timestamp {} out of acceptable range — dropping",
                    msg.timestamp
                );
                return;
            }
            const MAX_TEXT_BYTES: usize = 64 * 1024;
            if let MessageKind::Text(ref s) = msg.kind {
                if s.len() > MAX_TEXT_BYTES {
                    tracing::warn!("group: oversized text message ({} B) — dropping", s.len());
                    return;
                }
            }
        }

        // Replay dedup.
        if self.messages.get_message_by_id(&msg.id).is_some() {
            tracing::debug!("group: duplicate message {}", hex::encode(msg.id));
            return;
        }

        // Signature verification (Ed25519 on message payload).
        {
            use ed25519_dalek::{Signature, Verifier, VerifyingKey};
            let vk = match VerifyingKey::from_bytes(&msg.sender.0) {
                Ok(v) => v,
                Err(_) => {
                    tracing::warn!("group: invalid sender key");
                    return;
                }
            };
            let sig_bytes: [u8; 64] = match msg.signature.as_slice().try_into() {
                Ok(b) => b,
                Err(_) => {
                    tracing::warn!("group: invalid signature length");
                    return;
                }
            };
            let sig = Signature::from_bytes(&sig_bytes);
            if vk.verify(&msg.bytes_to_sign(), &sig).is_err() {
                tracing::warn!("group: invalid message signature from {}", msg.sender);
                return;
            }
        }

        let conv = ConversationId::Group(gid);
        let should_save = matches!(
            &msg.kind,
            MessageKind::Text(_)
                | MessageKind::File { .. }
                | MessageKind::BlobRef { .. }
                | MessageKind::Reaction { .. }
                | MessageKind::GroupCallStart { .. }
        );

        if should_save {
            let mut msg_to_save = msg.clone();
            msg_to_save.status = MessageStatus::Delivered;
            let _ = self
                .messages
                .save_message_with_unread(&conv, msg_to_save, true);
            let _ = self
                .event_tx
                .send(ADAEvent::MessageReceived(msg.clone()))
                .await;
        }

        match &msg.kind {
            MessageKind::Edit { target_msg_id, .. } => {
                let sender_owns_msg = self
                    .messages
                    .get_message_by_id(target_msg_id)
                    .map(|m| m.sender == msg.sender)
                    .unwrap_or(false);
                if sender_owns_msg {
                    let _ = self.messages.save_hidden_message(&conv, msg.clone());
                    let _ = self
                        .event_tx
                        .send(ADAEvent::MessageEdited {
                            target_message_id: *target_msg_id,
                        })
                        .await;
                } else {
                    tracing::warn!(
                        "group: dropping unauthorized Edit for msg {} from {}",
                        hex::encode(target_msg_id),
                        msg.sender
                    );
                }
            }
            MessageKind::DeleteRequest { target_msg_id } => {
                let sender_owns_msg = self
                    .messages
                    .get_message_by_id(target_msg_id)
                    .map(|message| message.sender == msg.sender)
                    .unwrap_or(false);
                if sender_owns_msg {
                    let _ = self.messages.delete_message(target_msg_id);
                }
            }
            MessageKind::BlobRef {
                file_id,
                name,
                size,
                mime_type,
                hash,
            } => {
                let _ = self
                    .event_tx
                    .send(ADAEvent::BlobAvailable {
                        from: msg.sender.clone(),
                        file_id: *file_id,
                        file_name: name.clone(),
                        file_size: *size,
                        mime_type: mime_type.clone(),
                        hash: *hash,
                    })
                    .await;
            }
            _ => {}
        }

        // Sender is reachable — flush offline queue for them.
        let sender_peer = PeerId(transport_sender);
        self.flush_offline_queue_for(&sender_peer).await;
    }

    /// Flush (retry) any offline-queued messages destined for `peer`.
    ///
    /// Called opportunistically whenever we confirm the peer is reachable:
    /// - after successfully delivering a wire message to them
    /// - after receiving a decrypted message *from* them
    /// This avoids the 60-second maintenance-cycle wait after transient startup
    /// failures (iroh QUIC handshake).
    async fn flush_offline_queue_for(&self, peer: &PeerId) {
        let token = self.get_or_create_delivery_token(peer);
        let queued = self.relay_mgr.drain_offline(&token);
        if queued.is_empty() {
            return;
        }
        tracing::info!(
            "[flush] peer {} reachable — retrying {} queued message(s)",
            peer,
            queued.len()
        );
        for sealed in queued {
            let mid = sealed.message_id;
            let wire_bytes = sealed.payload;
            match self
                .route_wire_with_policy(
                    peer,
                    mid,
                    wire_bytes.clone(),
                    DeliveryClass::MaintenanceRetry,
                    false,
                )
                .await
            {
                Ok(outcome) => {
                    let _ = self.messages.update_status(&mid, MessageStatus::Sent);
                    let _ = self
                        .event_tx
                        .send(ADAEvent::MessageStatusChanged {
                            message_id: mid,
                            status: MessageStatus::Sent,
                        })
                        .await;
                    self.publish_transport_outcome(
                        mid,
                        outcome.route.as_str(),
                        outcome.queue_depth,
                        outcome.latency_ms,
                    )
                    .await;
                }
                Err(_) => {
                    // Still unreachable — put back in the offline queue.
                    let sealed_back = crate::network::relay::SealedMessage {
                        message_id: mid,
                        recipient_id: peer.0,
                        payload: wire_bytes,
                        expires_at: sealed.expires_at,
                        hops: sealed.hops,
                    };
                    let _ = self.relay_mgr.enqueue_offline(token, sealed_back);
                }
            }
        }
    }

    async fn run_maintenance(&self) {
        self.purge_expired_direct_grants();
        // Ping iroh QUIC active connections to ensure they are actually alive (skip when relay_only).
        if !self.relay_only_enabled() {
            if let Some(iroh) = self.iroh.read().await.as_ref() {
                for peer_id in iroh.connected_peer_ids().await {
                    let _ = iroh.warmup_connection(&peer_id).await;
                }
            }
        }
        tracing::debug!("Running ADA maintenance cycle");

        let in_background = self
            .is_background
            .load(std::sync::atomic::Ordering::Acquire);

        // ── Rotate live SPK + PQ-SPK if expired and persist to keys.db ────────
        if let Err(e) = self
            .prekeys
            .write()
            .await
            .rotate_spk_with_identity(&self.identity, false)
        {
            tracing::warn!("[maintenance] SPK/PQ-SPK rotation failed: {}", e);
        }
        // ── Replenish one-time pre-keys if pool is low ────────────────────────
        // When all 100 OPKs are consumed X3DH falls back to no-OPK mode (weaker
        // forward secrecy).  Replenish proactively before the pool drains.
        const LOW_OPK_THRESHOLD: usize = 10;
        let opk_count = self.prekeys.read().await.opk_count();
        if opk_count < LOW_OPK_THRESHOLD {
            tracing::warn!("OPK pool low ({} keys), replenishing", opk_count);
            self.prekeys.write().await.refill_opks();
        }
        // ── Prune stale peers / clean expired relay messages ─────────────────
        self.relay_mgr.evict_expired();
        // ── Flush pending offline-queue writes to disk ────────────────────────
        // `enqueue_offline` marks the queue dirty instead of writing immediately;
        // this call batches all enqueues since the last cycle into a single fsync.
        self.relay_mgr.flush_if_dirty();

        // ── Expire ringing/connecting calls that timed out ────────────────────
        self.process_call_timeouts().await;

        // ── Periodic retry of queued offline messages ─────────────────────
        // Delivers messages that were queued during network outages even when
        // no connectivity event fires (e.g. NAT traversal completes silently).
        if !in_background {
            self.retry_queued_offline_messages().await;
        } else {
            tracing::debug!("Battery optimization: skipping offline queue retry in background.");
        }

        // ── Sweep expired ephemeral messages ──────────────────────────────────
        let expired_ids = self.messages.sweep_ephemeral();
        if !expired_ids.is_empty() {
            tracing::debug!("Swept {} expired ephemeral messages", expired_ids.len());
        }

        // ── Expire messages stuck in "Sending" for more than 5 minutes ───────
        // Covers crash-recovery, killed process, and offline-queue TTL expiry
        // scenarios where the status was never updated to Sent or Failed.
        const STALE_SENDING_SECS: u64 = 5 * 60;
        let expired = self.messages.expire_stale_sending(STALE_SENDING_SECS);
        for mid in expired {
            tracing::info!("expired stale Sending message {}", hex::encode(mid));
            let _ = self
                .event_tx
                .send(ADAEvent::MessageStatusChanged {
                    message_id: mid,
                    status: MessageStatus::Failed("expired".into()),
                })
                .await;
        }

        // Stage 2.4: Prune stale device-sync replay markers (> 24h) so keys.db stays bounded.
        let sync_cutoff = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            .saturating_sub(SYNC_SEEN_RETENTION_SECS);
        let pruned_sync = self
            .id_store
            .kv()
            .prune_prefix_older_than(SYNC_SEEN_KV_PREFIX, sync_cutoff);
        if pruned_sync > 0 {
            tracing::debug!("Pruned {} expired sync_seen markers", pruned_sync);
        }

        // ── Presence check: diff iroh conn_cache vs known online set ─────────
        // Auto-delete ephemeral messages
        let affected_convs = self.messages.prune_ephemeral_messages();
        for conv_id in affected_convs {
            tracing::debug!("ephemeral messages pruned from conv {:?}", conv_id);
        }

        self.update_peer_presence().await;

        if in_background {
            tracing::debug!("Battery optimization: maintenance cycle completed (throttled).");
        }
    }

    /// Compare iroh's live connection cache against our `online_peers` set.
    /// Emit `PeerOnline` / `PeerOffline` events for any changes.
    async fn update_peer_presence(&self) {
        let now_online: std::collections::HashSet<[u8; 32]> = {
            let guard = self.iroh.read().await;
            match guard.as_ref() {
                Some(iroh) => iroh.connected_peer_ids().await,
                None => std::collections::HashSet::new(),
            }
        };

        let prev_online = self.online_peers.read().clone();

        // Newly online peers
        for &pid in now_online.difference(&prev_online) {
            let peer_id = PeerId(pid);
            tracing::debug!("peer online: {}", peer_id);
            let _ = self
                .event_tx
                .send(ADAEvent::PeerOnline(peer_id.clone()))
                .await;
            self.request_peer_sync(&peer_id, false).await;
        }
        // Newly offline peers
        for &pid in prev_online.difference(&now_online) {
            let peer_id = PeerId(pid);
            tracing::debug!("peer offline: {}", peer_id);
            let _ = self.event_tx.send(ADAEvent::PeerOffline(peer_id)).await;
        }

        *self.online_peers.write() = now_online;
    }

    /// Called by a fast background loop (every 50 ms) to pump in-progress
    /// file-transfer chunks to their recipients.
    pub async fn tick_transfers(self: &Arc<Self>) {
        self.pump_outbound_chunks().await;
    }

    /// Sweep all pending offline queues and retry delivery for any peer whose
    /// messages have not yet been delivered.  Called once per maintenance
    /// cycle (~60 s) so messages eventually get through even when the
    /// PeerDiscovered event was missed (e.g. NAT traversal completes after
    /// a cold start without mdns discovery).
    async fn retry_queued_offline_messages(&self) {
        // Collect (peer_b64, token, peer_id_bytes) snapshot to avoid holding
        // the lock across await points.
        let snapshot: Vec<(String, [u8; 32], [u8; 32])> = {
            let tokens = self.delivery_tokens.read();
            tokens
                .iter()
                .filter_map(|(peer_b64, &token)| {
                    // Decode the base64 peer_id to get the raw bytes for transport.
                    use base64::Engine;
                    let bytes: [u8; 32] = base64::engine::general_purpose::STANDARD
                        .decode(peer_b64)
                        .ok()
                        .and_then(|v| v.try_into().ok())?;
                    // Only process tokens that actually have pending messages.
                    if self.relay_mgr.offline_count(&token) == 0 {
                        return None;
                    }
                    Some((peer_b64.clone(), token, bytes))
                })
                .collect()
        };

        for (peer_b64, token, peer_bytes) in snapshot {
            let queued = self.relay_mgr.drain_offline(&token);
            if queued.is_empty() {
                continue;
            }
            tracing::info!(
                "[maintenance] retrying {} queued message(s) for {}",
                queued.len(),
                peer_b64
            );
            for sealed in queued {
                let mid = sealed.message_id;
                let wire_bytes = sealed.payload.clone();
                let peer = PeerId(peer_bytes);
                match self
                    .route_wire_with_policy(
                        &peer,
                        mid,
                        wire_bytes,
                        DeliveryClass::MaintenanceRetry,
                        false,
                    )
                    .await
                {
                    Ok(outcome) => {
                        let _ = self.messages.update_status(&mid, MessageStatus::Sent);
                        let _ = self
                            .event_tx
                            .send(ADAEvent::MessageStatusChanged {
                                message_id: mid,
                                status: MessageStatus::Sent,
                            })
                            .await;
                        self.publish_transport_outcome(
                            mid,
                            outcome.route.as_str(),
                            outcome.queue_depth,
                            outcome.latency_ms,
                        )
                        .await;
                    }
                    Err(_) => {
                        let _ = self.relay_mgr.enqueue_offline(token, sealed);
                    }
                }
            }
        }
    }

    // =====================================================================
    // FFI HELPERS
    // =====================================================================

    /// Poll one pending event, optionally blocking with a timeout.
    /// Used by FFI/JNI polling loops. Returns None if the timeout expires or queue is empty (for timeout = 0).
    pub async fn poll_event(&self, timeout_ms: u32) -> Option<ADAEvent> {
        let mut guard = self.event_rx.write().await;
        if let Some(rx) = guard.as_mut() {
            if timeout_ms == 0 {
                return rx.try_recv().ok();
            } else {
                return tokio::time::timeout(
                    std::time::Duration::from_millis(timeout_ms.into()),
                    rx.recv(),
                )
                .await
                .ok()
                .flatten();
            }
        }
        None
    }

    /// Get own display name
    pub fn display_name(&self) -> &str {
        &self.identity.display_name
    }

    /// Look up a peer's display name from the id store (sync, used by FFI event serialiser).
    pub fn get_sender_display_name(&self, sender: &PeerId) -> String {
        self.id_store
            .load_peer_bundle(sender)
            .ok()
            .flatten()
            .map(|b| b.display_name.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_default()
    }

    /// Add a user- or community-operated DERP relay (`https://...`).
    ///
    /// The URL is strictly validated (https only; no IP literals, loopback, RFC1918,
    /// credentials), persisted, and registered in the live `RelayMap` of the running
    /// transport so it takes effect immediately and after every restart.
    pub async fn add_relay_node(&self, relay_url: &str) -> Result<()> {
        let parsed = crate::network::iroh_transport::validate_custom_relay_url(relay_url)?;
        let mut urls = self.load_custom_relay_urls();
        let canonical = parsed.to_string();
        if !urls.iter().any(|u| u == &canonical) {
            urls.push(canonical.clone());
        }
        self.save_custom_relay_urls(&urls)?;
        tracing::info!("add_relay_node: persisted custom DERP relay {}", canonical);

        if let Some(iroh) = self.iroh.read().await.as_ref() {
            iroh.add_custom_relay(&canonical).await?;
        }
        Ok(())
    }

    /// Remove a custom DERP relay. Refuses to remove the last one while default n0
    /// relays are disabled (that would leave the endpoint without any relay).
    pub async fn remove_relay_node(&self, relay_url: &str) -> Result<bool> {
        let parsed = crate::network::iroh_transport::validate_custom_relay_url(relay_url)?;
        let canonical = parsed.to_string();
        let mut urls = self.load_custom_relay_urls();
        if !self.load_use_default_n0_relays() && urls.len() <= 1 && urls.contains(&canonical) {
            return Err(ADAError::Network(
                "cannot remove the last custom relay while default n0 relays are disabled".into(),
            ));
        }
        let before = urls.len();
        urls.retain(|u| u != &canonical);
        let removed = urls.len() < before;
        self.save_custom_relay_urls(&urls)?;
        if let Some(iroh) = self.iroh.read().await.as_ref() {
            let _ = iroh.remove_custom_relay(&canonical).await;
        }
        Ok(removed)
    }

    /// Keep (`true`) or drop (`false`) the default n0.computer relays alongside the
    /// custom ones. Dropping requires at least one custom relay — this is the switch that
    /// makes the messenger fully independent of n0 infrastructure.
    pub async fn set_use_default_relays(&self, enabled: bool) -> Result<()> {
        if !enabled && self.load_custom_relay_urls().is_empty() {
            return Err(ADAError::Network(
                "add at least one custom DERP relay before disabling default relays".into(),
            ));
        }
        self.id_store
            .kv()
            .set(USE_DEFAULT_RELAYS_KV, if enabled { b"1".to_vec() } else { b"0".to_vec() })?;
        if let Some(iroh) = self.iroh.read().await.as_ref() {
            iroh.set_use_default_n0_relays(enabled).await?;
        }
        Ok(())
    }

    /// Relay configuration as JSON: `{"custom": [...], "use_default_n0": bool}`.
    pub fn list_relay_nodes_json(&self) -> String {
        serde_json::json!({
            "custom": self.load_custom_relay_urls(),
            "use_default_n0": self.load_use_default_n0_relays(),
        })
        .to_string()
    }

    /// Custom relays from config + KV (+ migrated legacy key), validated and de-duplicated.
    fn load_custom_relay_urls(&self) -> Vec<String> {
        let mut raw: Vec<String> = self.config.network.custom_relay_urls.clone();
        if let Some(bytes) = self.id_store.kv().get(CUSTOM_RELAYS_KV) {
            if let Ok(list) = serde_json::from_slice::<Vec<String>>(&bytes) {
                raw.extend(list);
            }
        }
        if let Some(bytes) = self.id_store.kv().get(LEGACY_RELAY_NODE_KV) {
            if let Ok(s) = std::str::from_utf8(&bytes) {
                raw.push(s.to_string());
            }
        }
        let mut out: Vec<String> = Vec::new();
        for url in raw {
            match crate::network::iroh_transport::validate_custom_relay_url(&url) {
                Ok(parsed) => {
                    let canonical = parsed.to_string();
                    if !out.contains(&canonical) {
                        out.push(canonical);
                    }
                }
                Err(e) => tracing::warn!("custom relay '{}' ignored: {}", url, e),
            }
        }
        out
    }

    fn save_custom_relay_urls(&self, urls: &[String]) -> Result<()> {
        let bytes = serde_json::to_vec(urls).map_err(ADAError::Json)?;
        self.id_store.kv().set(CUSTOM_RELAYS_KV, bytes)?;
        // The legacy single-relay key is superseded by the list.
        self.id_store.kv().delete(LEGACY_RELAY_NODE_KV);
        Ok(())
    }

    fn load_use_default_n0_relays(&self) -> bool {
        match self.id_store.kv().get(USE_DEFAULT_RELAYS_KV) {
            Some(bytes) => bytes.as_slice() != b"0",
            None => self.config.network.use_default_n0_relays,
        }
    }

    /// Register a known peer's public bundle (from manual contact add)
    pub fn add_contact(self: &Arc<Self>, bundle: PublicBundle) -> Result<()> {
        // Validate optional cryptographic bindings on the bundle before touching state.
        let ik_authenticated = bundle.ik_binding_verified()?;
        if bundle.pq_spk_public.is_some() != bundle.pq_spk_signature.is_some() {
            return Err(ADAError::InvalidSignature);
        }
        if let (Some(pq_pub), Some(pq_sig)) = (
            bundle.pq_spk_public.as_deref(),
            bundle.pq_spk_signature.as_deref(),
        ) {
            crate::crypto::x3dh::verify_pq_spk_signature(&bundle.peer_id.0, pq_pub, pq_sig)?;
        }

        // Prevent silent security downgrades for already-pinned contacts carrying
        // the same identity key (e.g. stripping `ik_sig` or stripping `pq_spk`).
        if let Some(record) = self.contact_key_record(&bundle.peer_id) {
            let incoming_ik_hex = hex::encode(bundle.dh_public);
            if record.ik_hex == incoming_ik_hex {
                if record.ik_authenticated && !ik_authenticated {
                    return Err(ADAError::Crypto(
                        "Refusing to downgrade authenticated contact IK to unauthenticated bundle"
                            .into(),
                    ));
                }
                if let Ok(Some(existing)) = self.id_store.load_peer_bundle(&bundle.peer_id) {
                    if existing.pq_spk_public.is_some() && bundle.pq_spk_public.is_none() {
                        return Err(ADAError::Crypto(
                            "Refusing to downgrade post-quantum contact bundle to classical".into(),
                        ));
                    }
                }
            }
        }

        // Trust-on-first-use check before anything is written. A bundle whose X3DH
        // identity key differs from the pinned one is held as pending and the user is
        // warned, while the previously accepted key stays in force — otherwise a
        // substituted contact card would silently redirect the conversation.
        if !self.pin_contact_key(&bundle) {
            return Ok(());
        }

        let conv_id = crate::messaging::store::ConversationId::Direct(bundle.peer_id.clone());
        let display_name = bundle.display_name.clone();
        let peer_bytes = bundle.peer_id.0;
        let relay_url = bundle.relay_url.clone();
        // Clear any stale in-memory ratchet session and persisted ratchet state so
        // that when this peer sends the first message after re-add, the new X3DH
        // handshake is used rather than the old (now-desynchronised) ratchet.
        self.sessions.clear_session(&bundle.peer_id);
        if let Err(e) = self.id_store.delete_ratchet_state(&bundle.peer_id) {
            tracing::warn!(
                "[add_contact] failed to delete stale ratchet for {}: {}",
                bundle.peer_id,
                e
            );
        }
        self.id_store.save_peer_bundle(&bundle)?;
        self.mesh_radio_router.register_known_peer(bundle.peer_id.0);
        self.messages.upsert_conversation(&conv_id, &display_name);

        // Warmup: preload a saved relay hint and start the iroh QUIC handshake
        // in background so the first message doesn't wait for pkarr DNS.
        if let Ok(guard) = self.iroh.try_read() {
            if let Some(iroh) = guard.clone() {
                if let Some(relay_url) = relay_url.as_deref() {
                    if let Err(error) = iroh.add_peer_relay(&peer_bytes, relay_url) {
                        tracing::debug!(
                            "contact relay hint preload failed for {}: {}",
                            bundle.peer_id,
                            error
                        );
                    }
                }
                let warmup_counter = Arc::clone(&self.contact_warmup_inflight);
                let inflight = warmup_counter.fetch_add(1, std::sync::atomic::Ordering::AcqRel) + 1;

                let in_bg = self
                    .is_background
                    .load(std::sync::atomic::Ordering::Acquire);

                if in_bg || self.relay_only_enabled() {
                    warmup_counter.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                    tracing::debug!(
                        "Skipping contact warmup for {} (in_bg={}, relay_only={})",
                        bundle.peer_id,
                        in_bg,
                        self.relay_only_enabled()
                    );
                } else if inflight > CONTACT_WARMUP_INFLIGHT_LIMIT {
                    warmup_counter.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                    tracing::debug!(
                        "contact warmup skipped for {}: inflight={} limit={}",
                        bundle.peer_id,
                        inflight,
                        CONTACT_WARMUP_INFLIGHT_LIMIT,
                    );
                } else {
                    let core_weak = Arc::downgrade(self);
                    spawn_background_task("contact-warmup", async move {
                        iroh.warmup_connection(&peer_bytes).await;
                        warmup_counter.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
                        // Warmup complete — flush any messages that landed in the offline
                        // queue because the QUIC connection wasn't ready when the user
                        // sent the first message immediately after adding the contact.
                        if let Some(core) = core_weak.upgrade() {
                            core.flush_offline_queue_for(&PeerId(peer_bytes)).await;
                        }
                    });
                }
            }
        }

        let tx = self.event_tx.clone();
        let ev = ADAEvent::ContactUpdated(bundle);
        match tx.try_send(ev.clone()) {
            Ok(()) => {}
            Err(tokio::sync::mpsc::error::TrySendError::Full(ev)) => {
                spawn_background_task("contact-updated-event", async move {
                    let _ = tx.send(ev).await;
                });
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                tracing::debug!("contact updated event dropped: channel closed");
            }
        }

        Ok(())
    }

    /// Look up a known peer bundle by base64 peer id
    pub fn get_contact(&self, peer_id_b64: &str) -> Result<Option<PublicBundle>> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        self.id_store.load_peer_bundle(&peer)
    }

    // =====================================================================
    // CONTACT KEY VERIFICATION (trust on first use + safety numbers)
    // =====================================================================

    fn contact_key_kv_key(peer: &PeerId) -> String {
        format!("contact.verification.{}", peer.to_base64())
    }

    fn contact_key_record(&self, peer: &PeerId) -> Option<ContactKeyRecord> {
        self.id_store
            .kv()
            .get_json::<ContactKeyRecord>(&Self::contact_key_kv_key(peer))
            .ok()
            .flatten()
    }

    fn save_contact_key_record(&self, peer: &PeerId, record: &ContactKeyRecord) -> Result<()> {
        self.id_store
            .kv()
            .set_json(&Self::contact_key_kv_key(peer), record)
    }

    fn safety_number_obj_for(
        &self,
        peer: &PeerId,
        override_dh: Option<[u8; 32]>,
    ) -> crate::crypto::verification::SafetyNumber {
        let resolved_dh = override_dh
            .or_else(|| {
                self.id_store
                    .load_peer_bundle(peer)
                    .ok()
                    .flatten()
                    .map(|b| b.dh_public)
            })
            .or_else(|| {
                self.contact_key_record(peer).and_then(|rec| {
                    hex::decode(&rec.ik_hex)
                        .ok()
                        .and_then(|bytes| bytes.try_into().ok())
                })
            });

        match resolved_dh {
            Some(their_dh) => {
                let our_dh = x25519_dalek::PublicKey::from(&self.identity.dh_key).to_bytes();
                crate::crypto::verification::safety_number_v2(
                    &self.identity.peer_id,
                    &our_dh,
                    peer,
                    &their_dh,
                )
            }
            None => crate::crypto::verification::safety_number(&self.identity.peer_id, peer),
        }
    }

    /// Safety number for a contact, digits only. Both sides derive the same value bound to `(PeerId, dh_public)`.
    pub fn safety_number_for(&self, peer: &PeerId) -> String {
        self.safety_number_obj_for(peer, None).digits()
    }

    fn emit_contact_key_changed(
        &self,
        peer: &PeerId,
        pending_dh: [u8; 32],
        ik_authenticated: bool,
    ) {
        let event = ADAEvent::ContactKeyChanged {
            peer_id: peer.clone(),
            safety_number: self.safety_number_obj_for(peer, Some(pending_dh)).digits(),
            ik_authenticated,
        };
        let tx = self.event_tx.clone();
        spawn_background_task("contact-key-changed", async move {
            let _ = tx.send(event).await;
        });
    }

    /// Pin or check a contact's X3DH identity key (trust on first use).
    ///
    /// Returns `true` when the caller may install `bundle` as the active bundle for
    /// this contact.  A `false` return means the bundle carries a different identity
    /// key than the pinned one: it is held as *pending* and `ContactKeyChanged` is
    /// emitted, while the previously accepted key stays in force.
    fn pin_contact_key(&self, bundle: &PublicBundle) -> bool {
        let peer = &bundle.peer_id;
        let ik_hex = hex::encode(bundle.dh_public);
        let authenticated = bundle.ik_binding_verified().unwrap_or(false);

        let Some(mut record) = self.contact_key_record(peer) else {
            // First contact: trust on first use.
            let record = ContactKeyRecord::new(bundle, authenticated);
            if let Err(error) = self.save_contact_key_record(peer, &record) {
                tracing::warn!("[verification] pin failed for {}: {}", peer, error);
            }
            return true;
        };

        if record.ik_hex == ik_hex {
            // Same key. Clear a stale pending entry and note the authentication
            // upgrade from an older, unauthenticated card.
            let mut dirty = record.pending.take().is_some();
            if authenticated && !record.ik_authenticated {
                record.ik_authenticated = true;
                dirty = true;
            }
            if dirty {
                if let Err(error) = self.save_contact_key_record(peer, &record) {
                    tracing::warn!("[verification] pin update failed for {}: {}", peer, error);
                }
            }
            return true;
        }

        tracing::warn!(
            "[verification] contact {} offered a different identity key (pinned {}, offered {}, authenticated={}) — held as pending",
            peer,
            record.ik_hex,
            ik_hex,
            authenticated
        );
        record.pending = Some(bundle.clone());
        // ContactKeyChanged: whatever the user allowed for the OLD key no longer applies.
        record.direct_p2p_policy = DirectP2pPolicy::Never;
        record.direct_p2p_allowed = false;
        self.revoke_direct_p2p_for_peer(peer);
        if let Err(error) = self.save_contact_key_record(peer, &record) {
            tracing::warn!(
                "[verification] pending key store failed for {}: {}",
                peer,
                error
            );
        }
        self.emit_contact_key_changed(peer, bundle.dh_public, authenticated);
        false
    }

    /// Backfill pins for contacts that predate key pinning, and warn when a stored
    /// bundle no longer matches its pin.
    fn audit_contact_key_pins(&self) {
        for bundle in self.id_store.list_peer_bundles() {
            let peer = bundle.peer_id.clone();
            let ik_hex = hex::encode(bundle.dh_public);
            let authenticated = bundle.ik_binding_verified().unwrap_or(false);

            let Some(mut record) = self.contact_key_record(&peer) else {
                let record = ContactKeyRecord::new(&bundle, authenticated);
                if let Err(error) = self.save_contact_key_record(&peer, &record) {
                    tracing::warn!("[verification] backfill failed for {}: {}", peer, error);
                }
                continue;
            };

            if record.ik_hex == ik_hex {
                if authenticated && !record.ik_authenticated {
                    record.ik_authenticated = true;
                    let _ = self.save_contact_key_record(&peer, &record);
                }
                continue;
            }

            tracing::warn!(
                "[verification] stored bundle for {} does not match its pinned key (pinned {}, stored {}) — held as pending",
                peer,
                record.ik_hex,
                ik_hex
            );
            let pending_dh = bundle.dh_public;
            record.pending = Some(bundle);
            record.direct_p2p_policy = DirectP2pPolicy::Never;
            record.direct_p2p_allowed = false;
            self.revoke_direct_p2p_for_peer(&peer);
            if let Err(error) = self.save_contact_key_record(&peer, &record) {
                tracing::warn!(
                    "[verification] pending key store failed for {}: {}",
                    peer,
                    error
                );
            }
            self.emit_contact_key_changed(&peer, pending_dh, authenticated);
        }
    }

    /// Returns true if the conversation/session with `peer` is post-quantum secured
    /// (either active hybrid ratchet session is established or contact bundle supports PQXDH).
    pub fn is_post_quantum(&self, peer: &PeerId) -> bool {
        if self.sessions.is_session_pq(peer) {
            return true;
        }
        if let Ok(Some(bundle)) = self.id_store.load_peer_bundle(peer) {
            return bundle.pq_spk_public.is_some();
        }
        false
    }

    /// Verification state of one contact as a JSON object.
    pub fn get_contact_security_json(&self, peer_id_b64: &str) -> String {
        let peer = match PeerId::from_base64(peer_id_b64) {
            Ok(peer) => peer,
            Err(_) => return "{}".to_string(),
        };

        let bundle = self.id_store.load_peer_bundle(&peer).ok().flatten();
        let record = self.contact_key_record(&peer);
        let active_dh = bundle
            .as_ref()
            .map(|b| b.dh_public)
            .or_else(|| {
                record.as_ref().and_then(|r| {
                    hex::decode(&r.ik_hex)
                        .ok()
                        .and_then(|bytes| bytes.try_into().ok())
                })
            });
        let safety = self.safety_number_obj_for(&peer, active_dh);
        let pending = record.as_ref().and_then(|record| record.pending.as_ref());

        let (identity_key, ik_authenticated) = match (&bundle, &record) {
            (Some(bundle), _) => (
                hex::encode(bundle.dh_public),
                bundle.ik_binding_verified().unwrap_or(false),
            ),
            (None, Some(record)) => (record.ik_hex.clone(), record.ik_authenticated),
            (None, None) => (String::new(), false),
        };

        serde_json::json!({
            "peer_id": peer.to_base64(),
            "display_name": bundle
                .as_ref()
                .map(|bundle| bundle.display_name.clone())
                .unwrap_or_default(),
            "safety_number": safety.digits(),
            "safety_number_groups": safety.groups(),
            "safety_number_formatted": safety.formatted(),
            "identity_key": identity_key,
            "ik_authenticated": ik_authenticated,
            "is_post_quantum": self.is_post_quantum(&peer),
            "pinned": record.is_some(),
            "verified": record
                .as_ref()
                .map(|record| record.verified_at_ms.is_some())
                .unwrap_or(false),
            "direct_p2p_allowed": record
                .as_ref()
                .map(|record| record.effective_direct_policy() != DirectP2pPolicy::Never)
                .unwrap_or(false),
            "direct_p2p_policy": record
                .as_ref()
                .map(|record| record.effective_direct_policy())
                .unwrap_or(DirectP2pPolicy::Never)
                .as_str(),
            "verified_at_ms": record.as_ref().and_then(|record| record.verified_at_ms),
            "verified_safety_number": record
                .as_ref()
                .and_then(|record| record.verified_safety_number.clone()),
            "key_changed": pending.is_some(),
            "pending": pending.map(|pending| {
                let pending_safety = self.safety_number_obj_for(&peer, Some(pending.dh_public));
                serde_json::json!({
                    "identity_key": hex::encode(pending.dh_public),
                    "ik_authenticated": pending.ik_binding_verified().unwrap_or(false),
                    "display_name": pending.display_name,
                    "safety_number": pending_safety.digits(),
                    "safety_number_formatted": pending_safety.formatted(),
                })
            }),
        })
        .to_string()
    }

    /// Verification state of every known contact as a JSON array.
    pub fn list_contact_security_json(&self) -> String {
        let items = self
            .id_store
            .list_peer_bundles()
            .iter()
            .map(|bundle| {
                serde_json::from_str::<serde_json::Value>(
                    &self.get_contact_security_json(&bundle.peer_id.to_base64()),
                )
                .unwrap_or(serde_json::Value::Null)
            })
            .collect::<Vec<_>>();
        serde_json::Value::Array(items).to_string()
    }

    /// Record that the user compared safety numbers with this contact out-of-band.
    pub fn mark_contact_verified(&self, peer_id_b64: &str) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        let bundle = self
            .id_store
            .load_peer_bundle(&peer)?
            .ok_or_else(|| ADAError::Unknown("unknown contact".into()))?;

        let mut record = self.contact_key_record(&peer).unwrap_or_else(|| {
            ContactKeyRecord::new(&bundle, bundle.ik_binding_verified().unwrap_or(false))
        });
        if record.pending.is_some() {
            return Err(ADAError::Crypto(
                "cannot verify while a key change is pending: decide on the new key first".into(),
            ));
        }

        record.verified_at_ms = Some(unix_now_ms());
        record.verified_safety_number = Some(self.safety_number_for(&peer));
        // `Verified` ≠ `Direct IP`: verifying a contact NEVER touches the Direct P2P
        // policy. The user must choose it explicitly (and may pick `Never` forever).
        self.save_contact_key_record(&peer, &record)?;
        Ok(())
    }

    /// Forget a previous safety-number verification.
    pub fn clear_contact_verified(&self, peer_id_b64: &str) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        if let Some(mut record) = self.contact_key_record(&peer) {
            record.verified_at_ms = None;
            record.verified_safety_number = None;
            record.direct_p2p_allowed = false;
            // `AlwaysForMediaAndFiles` requires verification: fall back to `Never`.
            if record.direct_p2p_policy == DirectP2pPolicy::AlwaysForMediaAndFiles {
                record.direct_p2p_policy = DirectP2pPolicy::Never;
            }
            self.save_contact_key_record(&peer, &record)?;
            if record.direct_p2p_policy == DirectP2pPolicy::Never {
                self.revoke_direct_p2p_for_peer(&peer);
            }
        }
        Ok(())
    }

    /// Set the per-contact Direct P2P policy (`never` / `ask_per_session` /
    /// `always_for_media_and_files`). The last one requires a verified contact.
    pub fn set_peer_direct_p2p_policy(
        &self,
        peer_id_b64: &str,
        policy: DirectP2pPolicy,
    ) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        let bundle = self
            .id_store
            .load_peer_bundle(&peer)?
            .ok_or_else(|| ADAError::Unknown("unknown contact".into()))?;
        let mut record = self.contact_key_record(&peer).unwrap_or_else(|| {
            ContactKeyRecord::new(&bundle, bundle.ik_binding_verified().unwrap_or(false))
        });
        if policy != DirectP2pPolicy::Never {
            if record.pending.is_some() {
                return Err(ADAError::Crypto(
                    "cannot enable direct P2P while a key change is pending".into(),
                ));
            }
            if policy == DirectP2pPolicy::AlwaysForMediaAndFiles && record.verified_at_ms.is_none()
            {
                return Err(ADAError::Crypto(
                    "`always` direct P2P requires a verified contact (compare safety numbers first)"
                        .into(),
                ));
            }
        }
        record.direct_p2p_policy = policy;
        record.direct_p2p_allowed = policy != DirectP2pPolicy::Never;
        self.save_contact_key_record(&peer, &record)?;
        if policy == DirectP2pPolicy::Never {
            self.revoke_direct_p2p_for_peer(&peer);
        }
        Ok(())
    }

    /// Legacy boolean toggle. `true` selects the most conservative enabled policy
    /// (`AskPerSession`, never auto-upgraded to `Always`); `false` selects `Never`.
    pub fn set_peer_direct_p2p_allowed(&self, peer_id_b64: &str, allowed: bool) -> Result<()> {
        let policy = if allowed {
            DirectP2pPolicy::AskPerSession
        } else {
            DirectP2pPolicy::Never
        };
        self.set_peer_direct_p2p_policy(peer_id_b64, policy)
    }

    /// Whether the user allowed ANY Direct P2P for this contact (policy ≠ `Never`).
    /// This is a permission, not a statement that a direct path is currently in use.
    pub fn is_peer_direct_p2p_allowed(&self, peer_id_b64: &str) -> bool {
        self.peer_direct_p2p_policy_str(peer_id_b64) != DirectP2pPolicy::Never
    }

    fn peer_direct_p2p_policy_str(&self, peer_id_b64: &str) -> DirectP2pPolicy {
        match PeerId::from_base64(peer_id_b64) {
            Ok(peer) => self.peer_direct_p2p_policy(&peer),
            Err(_) => DirectP2pPolicy::Never,
        }
    }

    /// Effective Direct P2P policy for `peer` (see [`ContactKeyRecord::effective_direct_policy`]).
    pub fn peer_direct_p2p_policy(&self, peer: &PeerId) -> DirectP2pPolicy {
        self.contact_key_record(peer)
            .map(|r| r.effective_direct_policy())
            .unwrap_or(DirectP2pPolicy::Never)
    }

    // ---------------------------------------------------------------------
    // Ephemeral Direct P2P grants (Circuit B)
    // ---------------------------------------------------------------------

    /// Why Direct P2P is currently impossible for `peer`, if it is.
    fn direct_p2p_block_reason(&self, peer: &PeerId) -> Option<&'static str> {
        if self.relay_only_enabled() {
            return Some("relay_only");
        }
        if self.peer_direct_p2p_policy(peer) == DirectP2pPolicy::Never {
            return Some("policy_never");
        }
        None
    }

    fn purge_expired_direct_grants(&self) {
        let now = std::time::Instant::now();
        let expired: Vec<[u8; 32]> = self
            .direct_p2p_grants
            .read()
            .iter()
            .filter(|(_, g)| g.expires_at <= now)
            .map(|(k, _)| *k)
            .collect();
        for peer_bytes in expired {
            self.revoke_direct_p2p_for_peer(&PeerId(peer_bytes));
        }
    }

    /// Drop the ephemeral grant for `peer` and tear down its Circuit-B path.
    /// Synchronous and idempotent; the transport teardown runs in the background.
    pub fn revoke_direct_p2p_for_peer(&self, peer: &PeerId) {
        let had_grant = self.direct_p2p_grants.write().remove(&peer.0).is_some();
        if let Ok(guard) = self.iroh.try_read() {
            if let Some(transport) = guard.as_ref().cloned() {
                let peer_bytes = peer.0;
                spawn_background_task("direct-p2p-revoke", async move {
                    transport.revoke_direct_peer(&peer_bytes).await;
                });
            }
        }
        if had_grant {
            tracing::info!("[direct-p2p] grant revoked for {}", peer);
        }
    }

    /// Revoke every grant and tear Circuit B down (global relay-only / profile switch).
    pub fn revoke_all_direct_p2p(&self) {
        self.direct_p2p_grants.write().clear();
        if let Ok(guard) = self.iroh.try_read() {
            if let Some(transport) = guard.as_ref().cloned() {
                spawn_background_task("direct-p2p-revoke-all", async move {
                    transport.revoke_all_direct_peers().await;
                });
            }
        }
    }

    /// `true` while an authorised, unexpired grant exists for `peer` and no global
    /// override forbids it. Cheap (no await) — used on the media hot path.
    fn direct_p2p_authorized_fast(&self, peer: &PeerId) -> bool {
        if self.relay_only_enabled() {
            return false;
        }
        self.direct_p2p_grants
            .read()
            .get(&peer.0)
            .map(|g| {
                g.authorized
                    && g.local_consented
                    && g.remote_consented
                    && g.expires_at > std::time::Instant::now()
            })
            .unwrap_or(false)
    }

    async fn send_direct_p2p_signal(
        &self,
        peer: &PeerId,
        session_id: [u8; 16],
        ready: bool,
        direct_node_id: Option<[u8; 32]>,
        relay_url: Option<String>,
    ) -> Result<()> {
        let msg = Message::new(
            self.identity.peer_id.clone(),
            Some(peer.clone()),
            MessageKind::DirectP2pSignal {
                session_id,
                ready,
                direct_node_id,
                relay_url,
            },
        );
        let (peer_id, wire_bytes, id) = self.prepare_message(msg).await?;
        // Live only (never parked in an offline queue): a stale grant request is worse than none.
        self.route_wire_with_policy(&peer_id, id, wire_bytes, DeliveryClass::CallSignaling, false)
            .await
            .map(|_| ())
    }

    /// Local user consents to a Direct P2P session with `peer` (UI "allow for this call"
    /// or automatic for `AlwaysForMediaAndFiles`). Sends our ephemeral Circuit-B id over
    /// E2EE signaling; the path only opens once the peer consented as well.
    pub async fn grant_ephemeral_direct_p2p(&self, peer_id_b64: &str) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        self.consent_direct_p2p_locally(&peer).await
    }

    /// Decline / end the Direct P2P session with `peer` (also tells the peer).
    pub async fn revoke_ephemeral_direct_p2p(&self, peer_id_b64: &str) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        let session_id = self
            .direct_p2p_grants
            .read()
            .get(&peer.0)
            .map(|g| g.session_id)
            .unwrap_or([0u8; 16]);
        self.revoke_direct_p2p_for_peer(&peer);
        let _ = self
            .send_direct_p2p_signal(&peer, session_id, false, None, None)
            .await;
        Ok(())
    }

    async fn consent_direct_p2p_locally(&self, peer: &PeerId) -> Result<()> {
        if let Some(reason) = self.direct_p2p_block_reason(peer) {
            return Err(ADAError::Network(format!("direct P2P not permitted: {}", reason)));
        }
        self.purge_expired_direct_grants();
        let iroh = self
            .iroh
            .read()
            .await
            .clone()
            .ok_or_else(|| ADAError::Network("iroh transport not available".into()))?;

        let session_id = {
            let mut grants = self.direct_p2p_grants.write();
            let grant = grants.entry(peer.0).or_insert_with(DirectP2pSessionGrant::new);
            grant.local_consented = true;
            grant.session_id
        };

        let (local_eph, relay) = match iroh.ensure_direct_circuit().await {
            Ok(v) => v,
            Err(e) => {
                self.revoke_direct_p2p_for_peer(peer);
                return Err(e);
            }
        };
        if let Err(e) = self
            .send_direct_p2p_signal(peer, session_id, true, Some(local_eph), relay)
            .await
        {
            self.revoke_direct_p2p_for_peer(peer);
            return Err(e);
        }
        self.try_authorize_direct_p2p(peer).await
    }

    /// Authorise Circuit B for `peer` once BOTH sides consented and the remote's ephemeral
    /// id is known.
    async fn try_authorize_direct_p2p(&self, peer: &PeerId) -> Result<()> {
        let (node_id, relay) = {
            let grants = self.direct_p2p_grants.read();
            let Some(g) = grants.get(&peer.0) else {
                return Ok(());
            };
            if !(g.local_consented && g.remote_consented) || g.authorized {
                return Ok(());
            }
            match g.remote_node_id {
                Some(id) => (id, g.remote_relay_url.clone()),
                None => return Ok(()),
            }
        };
        if self.direct_p2p_block_reason(peer).is_some() {
            self.revoke_direct_p2p_for_peer(peer);
            return Ok(());
        }
        let Some(iroh) = ({ self.iroh.read().await.clone() }) else {
            return Ok(());
        };
        let authorized = match iroh
            .authorize_direct_peer(&peer.0, node_id, relay.as_deref())
            .await
        {
            Ok(_) => true,
            // An unacceptable relay hint must not block the session: retry hint-less.
            Err(_) if relay.is_some() => iroh
                .authorize_direct_peer(&peer.0, node_id, None)
                .await
                .is_ok(),
            Err(_) => false,
        };
        if authorized {
            if let Some(g) = self.direct_p2p_grants.write().get_mut(&peer.0) {
                g.authorized = true;
            }
            tracing::info!("[direct-p2p] session authorised with {}", peer);
            Ok(())
        } else {
            self.revoke_direct_p2p_for_peer(peer);
            Err(ADAError::Network("direct P2P authorisation failed".into()))
        }
    }

    /// Is there a live media/file context with `peer` that justifies automatic consent?
    async fn has_media_session_with(&self, peer: &PeerId) -> bool {
        if self.media_proxies.read().contains_key(peer) {
            return true;
        }
        if self
            .call_mgr
            .active_calls_info()
            .await
            .iter()
            .any(|(_, p, ..)| p == peer)
        {
            return true;
        }
        if let Some(iroh) = self.iroh.read().await.as_ref() {
            return iroh
                .blob_store
                .read()
                .await
                .values()
                .any(|entry| entry.allowed_recipient == Some(peer.0));
        }
        false
    }

    async fn handle_direct_p2p_signal(
        &self,
        from: &PeerId,
        session_id: [u8; 16],
        ready: bool,
        direct_node_id: Option<[u8; 32]>,
        relay_url: Option<String>,
    ) {
        if !ready {
            self.revoke_direct_p2p_for_peer(from);
            return;
        }
        let Some(node_id) = direct_node_id else {
            return;
        };
        if self.direct_p2p_block_reason(from).is_some() {
            // Our policy/global override forbids it: say no, reveal nothing.
            let _ = self
                .send_direct_p2p_signal(from, session_id, false, None, None)
                .await;
            return;
        }
        self.purge_expired_direct_grants();
        let local_already = {
            let mut grants = self.direct_p2p_grants.write();
            let grant = grants.entry(from.0).or_insert_with(|| {
                let mut g = DirectP2pSessionGrant::new();
                g.session_id = session_id;
                g
            });
            grant.remote_consented = true;
            grant.remote_node_id = Some(node_id);
            grant.remote_relay_url = relay_url.filter(|u| u.len() <= 512);
            grant.local_consented
        };
        if local_already {
            let _ = self.try_authorize_direct_p2p(from).await;
            return;
        }
        // `AlwaysForMediaAndFiles` (verified contacts only) consents automatically, but
        // ONLY while a real call / file transfer with that peer exists — a verified
        // contact cannot make us open a direct path out of the blue.
        if self.peer_direct_p2p_policy(from) == DirectP2pPolicy::AlwaysForMediaAndFiles
            && self.has_media_session_with(from).await
        {
            let _ = self.consent_direct_p2p_locally(from).await;
        }
        // Otherwise (`AskPerSession`): wait for the user — `get_direct_p2p_status_json`
        // reports `remote_requested = true` so the UI can prompt.
    }

    /// Actual route for media/files with `peer`: `"relay"` or `"direct_p2p"`.
    /// (`"third_party_turn"` is only known to the WebRTC layer and is overlaid by the UI.)
    pub async fn effective_media_route(&self, peer: &PeerId) -> &'static str {
        if self.direct_p2p_authorized_fast(peer) {
            if let Some(iroh) = self.iroh.read().await.as_ref() {
                if iroh.active_media_route(&peer.0).await
                    == crate::network::iroh_transport::MediaRouteKind::DirectP2p
                {
                    return "direct_p2p";
                }
            }
        }
        "relay"
    }

    /// Direct P2P status for one contact as JSON (polled by call / security UI).
    pub async fn get_direct_p2p_status_json(&self, peer_id_b64: &str) -> String {
        let Ok(peer) = PeerId::from_base64(peer_id_b64) else {
            return "{}".to_string();
        };
        self.purge_expired_direct_grants();
        let record = self.contact_key_record(&peer);
        let policy = record
            .as_ref()
            .map(|r| r.effective_direct_policy())
            .unwrap_or(DirectP2pPolicy::Never);
        let (local, remote, expires_in) = {
            let grants = self.direct_p2p_grants.read();
            match grants.get(&peer.0) {
                Some(g) => (
                    g.local_consented,
                    g.remote_consented,
                    g.expires_at
                        .saturating_duration_since(std::time::Instant::now())
                        .as_secs(),
                ),
                None => (false, false, 0),
            }
        };
        let route = self.effective_media_route(&peer).await;
        serde_json::json!({
            "peer_id": peer.to_base64(),
            "policy": policy.as_str(),
            "verified": record.as_ref().map(|r| r.verified_at_ms.is_some()).unwrap_or(false),
            "blocked_reason": self.direct_p2p_block_reason(&peer),
            "local_consented": local,
            "remote_requested": remote && !local,
            "active": route == "direct_p2p",
            "route": route,
            "expires_in_secs": expires_in,
        })
        .to_string()
    }

    /// Outbound media datagram (WebRTC proxy): Circuit B while a mutually consented
    /// grant is active, otherwise policy-routed live delivery (relay / bridge) — never
    /// the offline queue, and never bypassing `relay_only`.
    async fn route_media_wire(&self, peer: &PeerId, wire_bytes: Vec<u8>) {
        if self.direct_p2p_authorized_fast(peer) {
            if let Some(iroh) = self.iroh.read().await.clone() {
                if iroh.send_direct_media(&peer.0, wire_bytes.clone()).await.is_ok() {
                    return;
                }
            }
        }
        let mut packet_id = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut packet_id);
        let _ = self
            .route_wire_with_policy(
                peer,
                packet_id,
                wire_bytes,
                DeliveryClass::CallSignaling,
                false,
            )
            .await;
    }

    /// Direct P2P is used for a blob only when a live, mutually consented grant exists.
    /// For `AlwaysForMediaAndFiles` contacts we initiate and briefly wait for it.
    async fn direct_p2p_for_file(&self, peer: &PeerId) -> bool {
        if self.direct_p2p_block_reason(peer).is_some() {
            return false;
        }
        if !self.direct_p2p_authorized_fast(peer)
            && self.peer_direct_p2p_policy(peer) == DirectP2pPolicy::AlwaysForMediaAndFiles
        {
            let _ = self.consent_direct_p2p_locally(peer).await;
            for _ in 0..30 {
                if self.direct_p2p_authorized_fast(peer) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        }
        self.direct_p2p_authorized_fast(peer)
    }

    /// After a file session, close the grant unless a call still needs it.
    fn end_direct_p2p_if_idle(&self, peer: &PeerId) {
        if !self.media_proxies.read().contains_key(peer) {
            self.revoke_direct_p2p_for_peer(peer);
        }
    }

    /// Adopt a pending key change after the user confirmed the new safety number.
    pub fn accept_contact_key_change(&self, peer_id_b64: &str) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        let mut record = self
            .contact_key_record(&peer)
            .ok_or_else(|| ADAError::Unknown("no pinned key for this contact".into()))?;
        let pending = record
            .pending
            .take()
            .ok_or_else(|| ADAError::Unknown("no pending key change for this contact".into()))?;

        // The identity key changed, so any previous verification is void.
        record.ik_hex = hex::encode(pending.dh_public);
        record.ik_authenticated = pending.ik_binding_verified().unwrap_or(false);
        record.verified_at_ms = None;
        record.verified_safety_number = None;
        // A new identity key starts from zero trust: no direct P2P until re-chosen.
        record.direct_p2p_policy = DirectP2pPolicy::Never;
        record.direct_p2p_allowed = false;
        self.revoke_direct_p2p_for_peer(&peer);

        self.id_store.save_peer_bundle(&pending)?;
        self.mesh_radio_router.register_known_peer(pending.peer_id.0);
        self.messages
            .upsert_conversation(&ConversationId::Direct(peer.clone()), &pending.display_name);
        self.save_contact_key_record(&peer, &record)?;

        // The stored ratchet was established against the old key: the next message
        // must run X3DH afresh or it would keep talking to whoever held that key.
        self.sessions.clear_session(&peer);
        if let Err(error) = self.id_store.delete_ratchet_state(&peer) {
            tracing::warn!(
                "[verification] failed to drop stale ratchet for {}: {}",
                peer,
                error
            );
        }

        tracing::info!("[verification] accepted a new identity key for {}", peer);
        Ok(())
    }

    /// Drop a pending key change without adopting it.
    pub fn reject_contact_key_change(&self, peer_id_b64: &str) -> Result<()> {
        let peer = PeerId::from_base64(peer_id_b64)?;
        if let Some(mut record) = self.contact_key_record(&peer) {
            if record.pending.take().is_some() {
                self.save_contact_key_record(&peer, &record)?;
                tracing::info!("[verification] rejected the key change for {}", peer);
            }
        }
        Ok(())
    }

    /// Mark all messages in a conversation as read (resets unread counter)
    pub fn mark_read(&self, conv: &ConversationId) {
        self.messages.mark_read(conv);
    }

    // =====================================================================
    // CALLS — query helpers
    // =====================================================================

    /// List all active calls enriched with optional group room metadata.
    pub async fn get_active_calls(&self) -> Vec<ActiveCallSnapshot> {
        let active_calls = self.call_mgr.active_calls_info().await;
        let active_call_ids: std::collections::HashSet<CallId> =
            active_calls.iter().map(|(call_id, ..)| *call_id).collect();
        self.sync_group_call_rooms_with_active_calls(&active_call_ids);

        active_calls
            .into_iter()
            .map(
                |(call_id, peer, has_video, is_outgoing, state)| ActiveCallSnapshot {
                    room: self.get_group_call_room_for_call(call_id),
                    call_id,
                    peer,
                    has_video,
                    is_outgoing,
                    state,
                },
            )
            .collect()
    }

    /// Returns the persistent call log as a JSON array (most-recent first).
    pub async fn get_call_history_json(&self, limit: usize) -> String {
        self.id_store.kv().get_call_history_json(limit)
    }

    // =====================================================================
    // FILE TRANSFER — query helpers
    // =====================================================================

    /// List all active transfers: (meta, progress 0-1, is_outbound).
    pub async fn get_active_transfers(&self) -> Vec<(crate::transfer::TransferMeta, f32, bool)> {
        self.transfer_mgr.active_transfers_info().await
    }

    /// Cancel a file transfer.
    pub async fn cancel_transfer(&self, transfer_id: [u8; 16]) {
        self.transfer_mgr.cancel(&transfer_id).await;
    }

    // =====================================================================
    // BRIDGE / CENSORSHIP
    // =====================================================================

    /// Synchronous snapshot of all runtime telemetry counters as a JSON string.
    ///
    /// Unlike `get_bridge_status_json`, this does **not** acquire any async
    /// lock — all values are read directly from atomics and parking_lot
    /// RwLocks.  Safe to call from a sync context (e.g. FFI block_on).
    pub fn get_metrics_snapshot(&self) -> String {
        use std::sync::atomic::Ordering::Acquire;
        let success = self.transport_success_total.load(Acquire);
        let failure = self.transport_failure_total.load(Acquire);
        let latency_ms = self.transport_latency_total_ms.load(Acquire);
        let latency_n = self.transport_latency_samples.load(Acquire);
        let route_totals = self.transport_route_totals.read().clone();
        let mailbox_depth = self.bridge_mailbox_depth.load(Acquire);
        let mailbox_hwm = self.bridge_mailbox_depth_high_watermark.load(Acquire);
        let sync_rounds = self.sync_rounds_total.load(Acquire);
        let sync_applied = self.sync_messages_applied_total.load(Acquire);
        let sync_dupes = self.sync_duplicates_skipped_total.load(Acquire);
        let recovery_ms = self.connection_recovery_total_ms.load(Acquire);
        let recovery_events = self.connection_recovery_events_total.load(Acquire);
        let route_flaps = self.connection_route_flaps_total.load(Acquire);
        let false_online = self.connection_false_online_detected_total.load(Acquire);
        let resync_backlog = self.connection_resync_backlog_count.load(Acquire);
        let state_trans = self.connection_state_transitions_total.load(Acquire);
        let health = self.connection_health_state();
        let iroh_consec_failures = self.iroh_consecutive_failures.load(Acquire);
        let is_bg = self.is_background.load(Acquire);
        let iroh_ready = self.iroh_started.load(Acquire);
        let calls_initiated = self.calls_initiated_total.load(Acquire);
        let calls_received = self.calls_received_total.load(Acquire);
        let calls_connected = self.calls_connected_total.load(Acquire);
        let calls_ended = self.calls_ended_total.load(Acquire);
        let calls_failed = self.calls_failed_total.load(Acquire);
        let ice_restarts = self.ice_restart_total.load(Acquire);
        let signaling_failures = self.call_signaling_failures_total.load(Acquire);
        let total = success + failure;
        serde_json::json!({
            "transport": {
                "success_total": success,
                "failure_total": failure,
                "success_rate": if total == 0 { serde_json::Value::Null }
                                 else { serde_json::json!(success as f64 / total as f64) },
                "avg_latency_ms": if latency_n == 0 { serde_json::Value::Null }
                                   else { serde_json::json!(latency_ms / latency_n) },
                "route_totals": route_totals,
            },
            "bridge": {
                "mailbox_depth": mailbox_depth,
                "mailbox_depth_hwm": mailbox_hwm,
            },
            "sync": {
                "rounds_total": sync_rounds,
                "messages_applied": sync_applied,
                "duplicates_skipped": sync_dupes,
            },
            "connection": {
                "health_state": health.as_str(),
                "state_transitions_total": state_trans,
                "recovery_events_total": recovery_events,
                "avg_recovery_ms": if recovery_events == 0 { serde_json::Value::Null }
                                    else { serde_json::json!(recovery_ms / recovery_events) },
                "route_flaps_total": route_flaps,
                "false_online_detected_total": false_online,
                "resync_backlog_count": resync_backlog,
                "iroh_consecutive_failures": iroh_consec_failures,
            },
            "process": {
                "is_background": is_bg,
                "iroh_ready": iroh_ready,
            },
            "calls": {
                "initiated_total": calls_initiated,
                "received_total": calls_received,
                "connected_total": calls_connected,
                "ended_total": calls_ended,
                "failed_total": calls_failed,
                "ice_restart_total": ice_restarts,
                "signaling_failures_total": signaling_failures,
            },
        })
        .to_string()
    }

    /// JSON description of one applied manifest, keyed by its publisher.
    fn manifest_entry_json(
        publisher_hex: &str,
        applied: &AppliedBridgeManifest,
    ) -> serde_json::Value {
        serde_json::json!({
            "publisher_key": publisher_hex,
            "version": applied.payload.version,
            "issued_at_ms": applied.payload.issued_at_ms,
            "ttl_secs": applied.payload.ttl_secs,
            "bridge_count": applied.payload.bridges.len(),
            "supports_realtime_calls": applied.payload.supports_realtime_calls,
            "max_attachment_bytes": applied.payload.max_attachment_bytes,
            "source": applied.source,
            "applied_at_ms": applied.applied_at_ms,
        })
    }

    /// Per-publisher breakdown of every manifest in force.
    fn manifest_status_list(&self) -> Vec<serde_json::Value> {
        let manifests = self.bridge_manifests.read();
        manifests
            .iter()
            .map(|(publisher_hex, applied)| Self::manifest_entry_json(publisher_hex, applied))
            .collect()
    }

    /// Aggregate view over every manifest in force, or `None` when no manifest is applied.
    ///
    /// Deliberately conservative where a client reads the value as a guarantee: the
    /// smallest advertised TTL and attachment ceiling win, while
    /// `supports_realtime_calls` is true when *any* operator supports it.
    fn aggregate_manifest_json(&self) -> Option<serde_json::Value> {
        let manifests = self.bridge_manifests.read();
        if manifests.is_empty() {
            return None;
        }

        let mut version = 0u64;
        let mut issued_at_ms = 0u64;
        let mut ttl_secs = u64::MAX;
        let mut bridge_count = 0usize;
        let mut supports_realtime_calls = false;
        let mut max_attachment_bytes: Option<u64> = None;
        let mut sources: Vec<&str> = Vec::with_capacity(manifests.len());
        let mut applied_at_ms = 0u64;

        for applied in manifests.values() {
            version = version.max(applied.payload.version);
            issued_at_ms = issued_at_ms.max(applied.payload.issued_at_ms);
            ttl_secs = ttl_secs.min(applied.payload.ttl_secs);
            bridge_count += applied.payload.bridges.len();
            supports_realtime_calls |= applied.payload.supports_realtime_calls;
            if let Some(bytes) = applied.payload.max_attachment_bytes {
                max_attachment_bytes =
                    Some(max_attachment_bytes.map_or(bytes, |current| current.min(bytes)));
            }
            sources.push(applied.source.as_str());
            applied_at_ms = applied_at_ms.max(applied.applied_at_ms);
        }

        Some(serde_json::json!({
            "count": manifests.len(),
            "version": version,
            "issued_at_ms": issued_at_ms,
            "ttl_secs": ttl_secs,
            "bridge_count": bridge_count,
            "supports_realtime_calls": supports_realtime_calls,
            "max_attachment_bytes": max_attachment_bytes,
            "source": sources.join(","),
            "applied_at_ms": applied_at_ms,
        }))
    }

    /// Get bridge list plus current runtime transport state as a JSON string.
    pub async fn get_bridge_status_json(&self) -> String {
        let bridges = self.bridges.read().await;
        let mode = match bridges.current_mode() {
            ObfuscationMode::None => "none",
            ObfuscationMode::RandomPadding { .. } => "padding",
            ObfuscationMode::TrafficShaping { .. } => "shaping",
            ObfuscationMode::TlsMorpher { .. } => "tlsmorpher",
            ObfuscationMode::WebSocketTLS { .. } => "websocket",
            ObfuscationMode::DomainFronting { .. } => "fronting",
            ObfuscationMode::Auto => "auto",
        };
        let list = bridges.status_list();
        let relay_only = self.relay_only_enabled();
        let last_outcome = self.last_transport_outcome.read().clone();
        let capabilities = self.current_route_capabilities().await;
        let manifest = self.aggregate_manifest_json();
        let manifests = self.manifest_status_list();
        let manifest_count = manifests.len();
        let listener_connected = self
            .bridge_listener_connected
            .load(std::sync::atomic::Ordering::Acquire);
        let listener_route = self.bridge_listener_route.read().clone();
        let mailbox_depth = self
            .bridge_mailbox_depth
            .load(std::sync::atomic::Ordering::Acquire);
        let mailbox_depth_high_watermark = self
            .bridge_mailbox_depth_high_watermark
            .load(std::sync::atomic::Ordering::Acquire);
        let route_totals = self.transport_route_totals.read().clone();
        let success_total = self
            .transport_success_total
            .load(std::sync::atomic::Ordering::Acquire);
        let failure_total = self
            .transport_failure_total
            .load(std::sync::atomic::Ordering::Acquire);
        let latency_total_ms = self
            .transport_latency_total_ms
            .load(std::sync::atomic::Ordering::Acquire);
        let latency_samples = self
            .transport_latency_samples
            .load(std::sync::atomic::Ordering::Acquire);
        let recovery_total_ms = self
            .connection_recovery_total_ms
            .load(std::sync::atomic::Ordering::Acquire);
        let recovery_events_total = self
            .connection_recovery_events_total
            .load(std::sync::atomic::Ordering::Acquire);
        let route_flaps_total = self
            .connection_route_flaps_total
            .load(std::sync::atomic::Ordering::Acquire);
        let false_online_detected_total = self
            .connection_false_online_detected_total
            .load(std::sync::atomic::Ordering::Acquire);
        let resync_backlog_count = self
            .connection_resync_backlog_count
            .load(std::sync::atomic::Ordering::Acquire);
        let recovering_since_ms = self
            .connection_recovering_since_ms
            .load(std::sync::atomic::Ordering::Acquire);
        let recovery_in_progress_ms = if recovering_since_ms == 0 {
            None::<u64>
        } else {
            Some(unix_now_ms().saturating_sub(recovering_since_ms))
        };
        let contact_warmup_inflight = self
            .contact_warmup_inflight
            .load(std::sync::atomic::Ordering::Acquire);
        let sync_rounds_total = self
            .sync_rounds_total
            .load(std::sync::atomic::Ordering::Acquire);
        let sync_messages_applied_total = self
            .sync_messages_applied_total
            .load(std::sync::atomic::Ordering::Acquire);
        let sync_duplicates_skipped_total = self
            .sync_duplicates_skipped_total
            .load(std::sync::atomic::Ordering::Acquire);
        let connection_state = self.connection_health_state();
        let connection_state_transitions_total = self
            .connection_state_transitions_total
            .load(std::sync::atomic::Ordering::Acquire);
        let total_outcomes = success_total + failure_total;
        let iroh_ready = self.iroh_started.load(std::sync::atomic::Ordering::Acquire);
        let profile = self.connection_profile();
        let mailbox_pull_interval_secs = self
            .mailbox_poll_interval()
            .map(|duration| duration.as_secs());
        serde_json::json!({
            "mode": mode,
            "connection_profile": profile.as_str(),
            "bridges": list,
            "has_working": bridges.has_working_bridge(),
            "relay_only": relay_only,
            "iroh_ready": iroh_ready,
            "transport_stack": if bridges.bridges().is_empty() { "iroh_only" } else { "iroh_bridge_mailbox" },
            "route_granularity": if bridges.bridges().is_empty() {
                "iroh_live_or_offline_queue"
            } else {
                "iroh_bridge_mailbox_or_offline_queue"
            },
            "relay_only_scope": if relay_only {
                if bridges.bridges().is_empty() { "queue_only" } else { "bridge_or_mailbox_only" }
            } else {
                "disabled"
            },
            "bridge_listener_connected": listener_connected,
            "bridge_listener_route": listener_route,
            "bridge_mailbox_depth": mailbox_depth,
            "mailbox_pull_interval_secs": mailbox_pull_interval_secs,
            "connection_state": connection_state.as_str(),
            "telemetry": {
                "route_success_total": success_total,
                "route_failure_total": failure_total,
                "route_success_rate": if total_outcomes == 0 {
                    None::<f64>
                } else {
                    Some(success_total as f64 / total_outcomes as f64)
                },
                "avg_latency_ms": if latency_samples == 0 {
                    None::<u64>
                } else {
                    Some(latency_total_ms / latency_samples)
                },
                "mailbox_depth_high_watermark": mailbox_depth_high_watermark,
                "route_totals": route_totals,
                "recovery_time_ms": recovery_in_progress_ms,
                "avg_recovery_time_ms": if recovery_events_total == 0 {
                    None::<u64>
                } else {
                    Some(recovery_total_ms / recovery_events_total)
                },
                "resync_backlog_count": resync_backlog_count,
                "false_online_detected_total": false_online_detected_total,
                "route_flaps_total": route_flaps_total,
                "contact_warmup_inflight": contact_warmup_inflight,
                "sync_rounds_total": sync_rounds_total,
                "sync_messages_applied_total": sync_messages_applied_total,
                "sync_duplicates_skipped_total": sync_duplicates_skipped_total,
                "connection_state_transitions_total": connection_state_transitions_total,
            },
            "capabilities": {
                "bridge_live_delivery": capabilities.bridge_live_delivery,
                "mailbox_delivery": capabilities.mailbox_delivery,
                "mailbox_pull": mailbox_pull_interval_secs.is_some(),
                "realtime_calls": capabilities.realtime_calls,
                "large_attachments": capabilities.large_attachments,
                "max_attachment_bytes": capabilities.max_attachment_bytes,
            },
            // `manifest` keeps the shape clients already parse: the conservative
            // aggregate over every manifest in force. `manifests` is the per-operator
            // breakdown that shows a federated bridge set.
            "manifest": manifest,
            "manifests": manifests,
            "manifest_count": manifest_count,
            "last_outcome": last_outcome.as_ref().map(|o| serde_json::json!({
                "message_id": hex::encode(o.message_id),
                "route": o.route,
                "queue_depth": o.queue_depth,
                "latency_ms": o.latency_ms,
                "updated_at_ms": o.updated_at_ms,
            })),
        }).to_string()
    }

    /// Detect current censorship level; returns JSON `{"level":"None"|"Light"|...}`.
    ///
    /// Also automatically applies the recommended obfuscation mode to the
    /// BridgeManager so future deliveries immediately use the right transport
    /// without requiring a manual `set_bridge_mode_str` call.
    pub async fn detect_censorship_json(&self) -> String {
        let probe_report = crate::bridge::bridge::detect_censorship_probes().await;
        let capabilities = self.current_route_capabilities().await;
        let last_successful_live_route =
            self.last_transport_outcome
                .read()
                .as_ref()
                .and_then(|outcome| {
                    (!matches!(
                        outcome.route.as_str(),
                        "failed" | "offline_queue" | "mailbox_bridge"
                    ))
                    .then(|| outcome.route.clone())
                });
        let evidence = RuntimeCensorshipEvidence {
            iroh_ready: self.iroh_started.load(std::sync::atomic::Ordering::Acquire),
            online_iroh_peers: self.online_peers.read().len(),
            relay_only: self.relay_only_enabled(),
            bridge_listener_connected: self
                .bridge_listener_connected
                .load(std::sync::atomic::Ordering::Acquire),
            realtime_calls: capabilities.realtime_calls,
            large_attachments: capabilities.large_attachments,
            last_successful_live_route,
        };
        let level = reconcile_censorship_level(probe_report.level.clone(), &evidence);

        // Auto-apply recommended mode based on detected level (GAP-1 fix).
        let mode = {
            let guard = self.bridges.read().await;
            guard.recommended_mode(level.clone())
        };
        self.bridges.write().await.set_mode(mode);

        // BUG-2 fix: In Extreme censorship (whitelist-based IP blocking) the
        // n0 public iroh relay IPs are also blocked.  Enable relay_only so
        // route_wire_with_policy skips the IrohLive attempt (which would block
        // for up to CONNECT_TIMEOUT = 15 s) and goes straight to the bridge route.
        if matches!(level, crate::bridge::bridge::CensorshipLevel::Extreme) {
            self.set_relay_only(true);
            tracing::info!(
                "[censorship] Extreme level — relay_only enabled to skip dead iroh timeout"
            );
        }

        tracing::info!(
            "[censorship] probe_level={:?} effective_level={:?} iroh_ready={} online_iroh_peers={} realtime_calls={} large_attachments={} bridge_listener_connected={}",
            probe_report.level,
            level,
            evidence.iroh_ready,
            evidence.online_iroh_peers,
            evidence.realtime_calls,
            evidence.large_attachments,
            evidence.bridge_listener_connected,
        );
        serde_json::json!({
            "level": format!("{:?}", level),
            "probe_level": format!("{:?}", probe_report.level),
            "details": {
                "probes": {
                    "tcp80_ok": probe_report.tcp80_ok,
                    "tcp443_ok": probe_report.tcp443_ok,
                    "cdn_ok": probe_report.cdn_ok,
                    "google_ok": probe_report.google_ok,
                },
                "runtime": {
                    "iroh_ready": evidence.iroh_ready,
                    "online_iroh_peers": evidence.online_iroh_peers,
                    "relay_only": evidence.relay_only,
                    "bridge_listener_connected": evidence.bridge_listener_connected,
                    "realtime_calls": evidence.realtime_calls,
                    "large_attachments": evidence.large_attachments,
                    "last_successful_live_route": evidence.last_successful_live_route,
                }
            }
        })
        .to_string()
    }

    /// Set obfuscation mode from a simple string key.
    /// Keys: "none", "padding", "shaping", "websocket", "fronting".
    /// Toggle relay-only routing at runtime.
    ///
    /// Public iroh 0.31 does not currently let ADA verify a live relay-only
    /// path via its stable API. Therefore, when `enabled = true`, ADA disables
    /// live outgoing iroh sends for unicast traffic and allows only bridge,
    /// mailbox, or local offline-queue routes.
    fn sync_transport_relay_only(&self) {
        let effective_relay_only = self.relay_only_enabled();
        if effective_relay_only {
            self.revoke_all_direct_p2p();
        }
        if let Ok(guard) = self.iroh.try_read() {
            if let Some(transport) = guard.as_ref().cloned() {
                spawn_background_task("sync-relay-only", async move {
                    transport.set_global_relay_only(effective_relay_only).await;
                });
            }
        }
    }

    pub fn set_relay_only(&self, enabled: bool) {
        self.relay_only
            .store(enabled, std::sync::atomic::Ordering::Release);
        self.sync_transport_relay_only();
        tracing::info!(
            "relay_only = {} (Anti-Deanon IP Shield v2: global override synced to transport)",
            enabled
        );
    }

    pub fn set_connection_profile(&self, profile: ConnectionProfile) {
        let old = {
            let mut guard = self.connection_profile.write();
            let old = *guard;
            *guard = profile;
            old
        };
        if old != profile {
            self.sync_transport_relay_only();
            tracing::info!(
                "connection_profile = {} (was {})",
                profile.as_str(),
                old.as_str()
            );
        }
    }

    /// Update the background execution state.
    ///
    /// Setting `is_background = true` enables aggressive battery optimization
    /// limits: throttling DHT queries, reducing background keep-alive frequency,
    /// and deferring non-critical Iroh updates.
    pub fn set_app_background_state(&self, in_background: bool) {
        let old = self
            .is_background
            .swap(in_background, std::sync::atomic::Ordering::Release);
        if old != in_background {
            tracing::info!("App background state changed: {} -> {}", old, in_background);
            if let Ok(guard) = self.gossip.try_read() {
                if let Some(gossip) = guard.as_ref() {
                    gossip.set_standby(in_background);
                }
            }
            // Throttle DHT operations if moved to background
            if in_background {
                tracing::debug!(
                    "Battery optimization active: gossip standby enabled, throttling DHT and warmups."
                );
            }
        }
    }

    pub async fn set_bridge_mode_str(&self, mode_str: &str) {
        let mode = match mode_str {
            "none" => ObfuscationMode::None,
            "padding" => ObfuscationMode::RandomPadding { max_padding: 256 },
            "shaping" => ObfuscationMode::TrafficShaping {
                target_rate_bps: 100_000,
            },
            // Step 1.4: Never use a hardcoded global passphrase — TlsMorpher v2
            // authenticates with each bridge's per-bridge `shared_secret` from BridgeConfig.
            "tlsmorpher" | "morpher" => ObfuscationMode::TlsMorpher {
                passphrase: String::new(),
            },
            "websocket" => ObfuscationMode::WebSocketTLS {
                hostname: "cdn.cloudflare.com".to_string(),
            },
            "fronting" => ObfuscationMode::DomainFronting {
                front_domain: "cdn.cloudflare.com".to_string(),
                real_host: "ada.network".to_string(),
            },
            _ => ObfuscationMode::Auto,
        };
        self.bridges.write().await.set_mode(mode);
    }

    // =====================================================================
    // CALL SIGNALING — ICE candidate routing
    // =====================================================================

    /// Send an ICE candidate to the remote peer (called by WebRTC layer).
    pub async fn send_ice_candidate(
        &self,
        call_id: CallId,
        peer: PeerId,
        candidate: String,
    ) -> Result<()> {
        self.send_ice_candidate_with_sdp(call_id, peer, candidate, None, None)
            .await
    }

    /// Send an ICE candidate with full SDP metadata to the remote peer.
    pub async fn send_ice_candidate_with_sdp(
        &self,
        call_id: CallId,
        peer: PeerId,
        candidate: String,
        sdp_mid: Option<String>,
        sdp_mline_index: Option<u16>,
    ) -> Result<()> {
        self.ensure_realtime_capable().await?;
        // Anti-Deanon IP Shield v2: never put a real host/srflx/prflx/mDNS candidate
        // on the wire. Media flows through the local Iroh proxy instead.
        if !ice_candidate_is_ip_safe(&candidate) {
            tracing::debug!(
                "ice candidate withheld (IP shield): {}",
                candidate.chars().take(24).collect::<String>()
            );
            return Ok(());
        }
        // Record locally so both sides reflect the same state
        self.call_mgr
            .add_ice_candidate(
                call_id,
                IceCandidate {
                    candidate: candidate.clone(),
                    sdp_mid: sdp_mid.clone(),
                    sdp_mline_index,
                },
            )
            .await?;

        let kind = MessageKind::Call(crate::messaging::types::CallEvent::Candidate {
            call_id,
            candidate,
            sdp_mid: sdp_mid.clone(),
            sdp_mline_index,
        });
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);

        // Sign + encrypt once; retry delivery up to 3 times.
        // ICE candidates are time-critical so we keep the window short (3 × 2s = 6s).
        let (peer_id, wire_bytes, _) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("ice candidate prepare failed: {}", e);
                return Err(e);
            }
        };

        self.send_live_call_signal(&peer_id, call_id, wire_bytes, "ice candidate", 2, false)
            .await
    }

    // =====================================================================
    // CALL SIGNALING — internal handler for received Call messages
    // =====================================================================

    async fn handle_incoming_call_event(
        &self,
        from: PeerId,
        event: crate::messaging::types::CallEvent,
    ) {
        use crate::messaging::types::CallEvent;

        match event {
            CallEvent::Invite {
                call_id,
                offer_sdp,
                has_video,
                group_id,
                session_id,
                participants,
            } => {
                tracing::info!(
                    "handle_incoming_call_event: Invite call_id={} has_video={}",
                    hex::encode(call_id),
                    has_video
                );
                self.record_remote_sdp_ice_creds(&from, &offer_sdp);
                match self
                    .call_mgr
                    .handle_incoming(from.clone(), Some(call_id), offer_sdp.clone(), has_video)
                    .await
                {
                    Ok(_) => {
                        let room = match (group_id, session_id) {
                            (Some(group_id), Some(session_id)) => {
                                let mut room_participants = participants;
                                if !room_participants
                                    .iter()
                                    .any(|participant| participant == &from)
                                {
                                    room_participants.push(from.clone());
                                }
                                if !room_participants
                                    .iter()
                                    .any(|participant| participant == &self.identity.peer_id)
                                {
                                    room_participants.push(self.identity.peer_id.clone());
                                }
                                self.register_group_call_room(
                                    group_id,
                                    session_id,
                                    has_video,
                                    room_participants,
                                    &[call_id],
                                );
                                self.get_group_call_room_for_call(call_id)
                            }
                            _ => None,
                        };
                        tracing::info!("handle_incoming_call_event: emitting IncomingCall event");
                        self.calls_received_total
                            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let _ = self
                            .event_tx
                            .send(ADAEvent::IncomingCall {
                                call_id,
                                from,
                                has_video,
                                offer_sdp,
                                room,
                            })
                            .await;
                    }
                    Err(e) => {
                        let err_str = e.to_string();
                        if err_str.contains("busy:") {
                            // Already on a call — send Busy hangup to the caller so their
                            // UI can show "busy" instead of just stalling until ring timeout.
                            tracing::info!(
                                "handle_incoming_call_event: sending Busy to {} for call {}",
                                from.to_base64(),
                                hex::encode(call_id)
                            );
                            self.call_signaling_failures_total
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            self.send_call_hangup(
                                from,
                                call_id,
                                crate::messaging::types::HangupReason::Busy,
                            )
                            .await;
                        } else {
                            // Duplicate invite or other error — silent ignore.
                            tracing::warn!("handle_incoming call failed: {}", err_str);
                        }
                    }
                }
            }
            CallEvent::Answer {
                call_id,
                answer_sdp,
            } => {
                self.record_remote_sdp_ice_creds(&from, &answer_sdp);
                if let Err(e) = self
                    .call_mgr
                    .set_remote_sdp_from_peer(call_id, &from, answer_sdp.clone())
                    .await
                {
                    tracing::warn!("set_remote_sdp_from_peer failed: {}", e);
                } else {
                    // Look up call details from the manager (already transitioned to Active).
                    let (has_video, peer) = self
                        .call_mgr
                        .active_calls_info()
                        .await
                        .into_iter()
                        .find(|(id, ..)| *id == call_id)
                        .map(|(_, p, hv, _, _)| (hv, p))
                        .unwrap_or((false, from.clone()));
                    let state = crate::media::call::CallState::Active {
                        started_at: std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs(),
                        has_video,
                    };
                    self.calls_connected_total
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let _ = self
                        .event_tx
                        .send(ADAEvent::CallStateChanged {
                            call_id,
                            peer,
                            has_video,
                            state,
                            answer_sdp: Some(answer_sdp),
                        })
                        .await;
                }
            }
            CallEvent::Candidate {
                call_id,
                candidate,
                sdp_mid,
                sdp_mline_index,
            } => {
                if !self.call_mgr.verify_call_peer(call_id, &from).await {
                    tracing::warn!(
                        "call: dropping unauthorized ICE candidate for call {} from {}",
                        hex::encode(call_id),
                        from
                    );
                    return;
                }
                if !ice_candidate_is_ip_safe(&candidate) {
                    tracing::debug!(
                        "call: dropping non-loopback/non-relay remote ICE candidate from {}",
                        from
                    );
                    return;
                }
                let _ = self
                    .event_tx
                    .send(ADAEvent::IceCandidate {
                        call_id,
                        peer: from,
                        candidate,
                        sdp_mid,
                        sdp_mline_index,
                    })
                    .await;
            }
            CallEvent::Hangup { call_id, reason } => {
                match self.call_mgr.hangup_from_peer(call_id, &from).await {
                    Ok(Some((has_video, is_outgoing, duration))) => {
                        self.remove_group_call_mapping(call_id);
                        self.revoke_direct_p2p_for_peer(&from);
                        let (log_reason, end_reason) = match reason {
                            crate::messaging::types::HangupReason::Normal => {
                                ("hung_up", crate::media::call::EndReason::HungUp)
                            }
                            crate::messaging::types::HangupReason::Declined => {
                                ("rejected", crate::media::call::EndReason::Rejected)
                            }
                            crate::messaging::types::HangupReason::Busy => {
                                ("busy", crate::media::call::EndReason::Busy)
                            }
                            crate::messaging::types::HangupReason::Error => {
                                ("failed", crate::media::call::EndReason::NetworkError)
                            }
                        };
                        let ended_at = unix_now_secs();
                        let started_at = ended_at.saturating_sub(duration as i64);
                        self.id_store.kv().save_call_log_entry(
                            &hex::encode(call_id),
                            &from.to_base64(),
                            if is_outgoing { "outgoing" } else { "incoming" },
                            has_video,
                            duration as i64,
                            started_at,
                            ended_at,
                            log_reason,
                        );
                        if matches!(
                            reason,
                            crate::messaging::types::HangupReason::Error
                        ) {
                            self.calls_failed_total
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let _ = self
                                .event_tx
                                .send(ADAEvent::CallFailed {
                                    call_id,
                                    peer: from.clone(),
                                    has_video,
                                    reason: "Peer terminated call due to network error".into(),
                                })
                                .await;
                        } else {
                            self.calls_ended_total
                                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        }
                        let state = crate::media::call::CallState::Ended {
                            duration_secs: duration,
                            reason: end_reason,
                        };
                        let _ = self
                            .event_tx
                            .send(ADAEvent::CallStateChanged {
                                call_id,
                                peer: from,
                                has_video,
                                state,
                                answer_sdp: None,
                            })
                            .await;
                    }
                    Ok(None) => {
                        tracing::debug!(
                            "call: ignoring Hangup for unknown/already-ended call {} from {}",
                            hex::encode(call_id),
                            from
                        );
                    }
                    Err(e) => {
                        tracing::warn!("call: unauthorized Hangup rejected: {}", e);
                    }
                }
            }
            CallEvent::IceRestartOffer { call_id, offer_sdp } => {
                if !self.call_mgr.verify_call_peer(call_id, &from).await {
                    tracing::warn!(
                        "call: dropping unauthorized IceRestartOffer for call {} from {}",
                        hex::encode(call_id),
                        from
                    );
                    return;
                }
                tracing::info!(
                    "handle_incoming_call_event: IceRestartOffer for call {}",
                    hex::encode(call_id)
                );
                self.record_remote_sdp_ice_creds(&from, &offer_sdp);
                self.ice_restart_total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = self
                    .event_tx
                    .send(ADAEvent::IceRestartOffer {
                        call_id,
                        peer: from,
                        offer_sdp,
                    })
                    .await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::bridge::CensorshipLevel;
    use crate::identity::PeerId;
    use crate::messaging::types::MessageKind;

    fn sync_test_message(timestamp: u64) -> Message {
        let mut message = Message::new(
            PeerId([1u8; 32]),
            Some(PeerId([2u8; 32])),
            MessageKind::Text(format!("m-{timestamp}")),
        );
        message.timestamp = timestamp;
        message
    }

    #[test]
    fn healthy_iroh_runtime_overrides_probe_to_none() {
        let evidence = RuntimeCensorshipEvidence {
            iroh_ready: true,
            online_iroh_peers: 2,
            relay_only: false,
            bridge_listener_connected: false,
            realtime_calls: true,
            large_attachments: true,
            last_successful_live_route: Some("iroh_live".to_string()),
        };

        assert_eq!(
            reconcile_censorship_level(CensorshipLevel::Moderate, &evidence),
            CensorshipLevel::None
        );
    }

    #[test]
    fn partial_runtime_softens_probe_to_light() {
        let evidence = RuntimeCensorshipEvidence {
            iroh_ready: true,
            online_iroh_peers: 1,
            relay_only: false,
            bridge_listener_connected: false,
            realtime_calls: true,
            large_attachments: false,
            last_successful_live_route: Some("iroh_live".to_string()),
        };

        assert_eq!(
            reconcile_censorship_level(CensorshipLevel::Moderate, &evidence),
            CensorshipLevel::Light
        );
    }

    #[test]
    fn relay_only_does_not_force_green() {
        let evidence = RuntimeCensorshipEvidence {
            iroh_ready: true,
            online_iroh_peers: 2,
            relay_only: true,
            bridge_listener_connected: true,
            realtime_calls: true,
            large_attachments: true,
            last_successful_live_route: Some("iroh_live".to_string()),
        };

        assert_eq!(
            reconcile_censorship_level(CensorshipLevel::Moderate, &evidence),
            CensorshipLevel::Moderate
        );
    }

    #[test]
    fn sync_cursor_mode_returns_immediately_preceding_page() {
        let candidates = (1..=488).map(sync_test_message).collect::<Vec<_>>();

        let (page, has_more, next_cursor_before_ts) = paginate_sync_candidates(candidates, 256);

        assert_eq!(page.len(), 256);
        assert_eq!(page.first().map(|m| m.timestamp), Some(233));
        assert_eq!(page.last().map(|m| m.timestamp), Some(488));
        assert!(has_more);
        assert_eq!(next_cursor_before_ts, Some(233));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sync_backlog_recovery_pages_without_gaps() {
        let alice_dir = tempfile::tempdir().expect("alice temp dir should be created");
        let bob_dir = tempfile::tempdir().expect("bob temp dir should be created");

        let mut alice_cfg = ADAConfig::default();
        alice_cfg.storage.data_dir = alice_dir
            .path()
            .join("alice")
            .to_string_lossy()
            .into_owned();
        let mut bob_cfg = ADAConfig::default();
        bob_cfg.storage.data_dir = bob_dir.path().join("bob").to_string_lossy().into_owned();

        let alice = ADACore::new(alice_cfg, "Alice")
            .await
            .expect("alice core should initialize");
        let bob = ADACore::new(bob_cfg, "Bob")
            .await
            .expect("bob core should initialize");

        let full_history = (1..=600u64)
            .map(|timestamp| {
                let mut message = Message::new(
                    bob.peer_id().clone(),
                    Some(alice.peer_id().clone()),
                    MessageKind::Text(format!("m-{timestamp}")),
                );
                message.timestamp = timestamp;
                message.signature = bob.identity.sign(&message.bytes_to_sign());
                message.status = MessageStatus::Delivered;
                message
            })
            .collect::<Vec<_>>();

        let bob_conv = ConversationId::Direct(alice.peer_id().clone());
        for message in &full_history {
            bob.messages
                .save_message_with_unread(&bob_conv, message.clone(), false)
                .expect("bob history save should succeed");
        }

        let alice_conv = ConversationId::Direct(bob.peer_id().clone());
        for message in &full_history[344..] {
            alice
                .messages
                .save_message_with_unread(&alice_conv, message.clone(), false)
                .expect("alice seed history save should succeed");
        }

        let mut rounds = 0usize;
        let mut first_round_range = None;

        loop {
            rounds += 1;
            let (latest_message_ts, known_message_ids, cursor_before_ts, max_messages) =
                alice.build_sync_request_payload(bob.peer_id());
            let (missing, has_more, next_cursor_before_ts) = bob.build_sync_response_payload(
                alice.peer_id(),
                latest_message_ts,
                known_message_ids.as_slice(),
                cursor_before_ts,
                max_messages,
            );

            if rounds == 1 {
                first_round_range = Some((
                    missing.first().map(|m| m.timestamp),
                    missing.last().map(|m| m.timestamp),
                ));
            }

            if missing.is_empty() {
                assert!(!has_more, "empty sync page must not advertise more data");
                break;
            }

            alice
                .apply_sync_response_from_peer(bob.peer_id(), missing)
                .await;

            if has_more {
                alice
                    .sync_peer_cursor_before_ts
                    .write()
                    .insert(bob.peer_id().0, next_cursor_before_ts);
            } else {
                alice
                    .sync_peer_cursor_before_ts
                    .write()
                    .remove(&bob.peer_id().0);
                break;
            }

            assert!(
                rounds < 10,
                "sync backlog recovery should finish in bounded rounds"
            );
        }

        let recovered = alice.messages.get_messages(&alice_conv, None, 1000);
        assert_eq!(
            recovered.len(),
            600,
            "alice should recover the full backlog"
        );
        assert_eq!(first_round_range, Some((Some(217), Some(344))));

        for expected_timestamp in 1..=600u64 {
            assert!(
                recovered
                    .iter()
                    .any(|message| message.timestamp == expected_timestamp),
                "missing synced message timestamp {}",
                expected_timestamp
            );
        }
    }

    #[test]
    fn only_iroh_live_route_implies_peer_online() {
        assert!(route_implies_iroh_peer_online(&TransportRoute::IrohLive));
        assert!(!route_implies_iroh_peer_online(
            &TransportRoute::BridgeWebSocketTls
        ));
        assert!(!route_implies_iroh_peer_online(
            &TransportRoute::MailboxBridge
        ));
        assert!(!route_implies_iroh_peer_online(
            &TransportRoute::OfflineQueue
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn outgoing_prepare_text_message_keeps_unread_zero() {
        let dir = tempfile::tempdir().expect("temp dir should be created");
        let mut config = ADAConfig::default();
        config.storage.data_dir = dir.path().join("alice").to_string_lossy().into_owned();

        let core = ADACore::new(config, "Alice")
            .await
            .expect("core should initialize");
        let bob = Identity::generate("Bob");

        core.add_contact(bob.public_bundle())
            .expect("contact import should succeed");
        core.prepare_text_message(&bob.peer_id, "hello".into(), None)
            .await
            .expect("message should prepare");

        let conversations = core.messages.list_conversations();
        assert_eq!(conversations.len(), 1);
        assert_eq!(conversations[0].unread_count, 0);
    }

    /// A group envelope handed over by the bridge/mailbox lane must be accepted.
    ///
    /// Regression: `handle_bridge_delivery()` only routed `Dm` and `WebRtcProxy`
    /// and returned `Err` for `Group`. Because the mailbox listener acks only
    /// `Ok(())`, every group message sent over a bridge was dropped on the floor
    /// *and* kept in the server queue, to be redelivered on each reconnect.
    #[tokio::test(flavor = "multi_thread")]
    async fn bridge_delivered_group_envelope_is_delivered_and_acked() {
        let alice_dir = tempfile::tempdir().expect("alice temp dir should be created");
        let bob_dir = tempfile::tempdir().expect("bob temp dir should be created");

        let mut alice_cfg = ADAConfig::default();
        alice_cfg.storage.data_dir = alice_dir
            .path()
            .join("alice")
            .to_string_lossy()
            .into_owned();
        let mut bob_cfg = ADAConfig::default();
        bob_cfg.storage.data_dir = bob_dir.path().join("bob").to_string_lossy().into_owned();

        let alice = ADACore::new(alice_cfg, "Alice")
            .await
            .expect("alice core should initialize");
        let bob = ADACore::new(bob_cfg, "Bob")
            .await
            .expect("bob core should initialize");

        // Mirror the GroupInvite / GroupJoinAccept handshake at the manager level.
        let (gid, _topic) = alice.create_group("team").await;
        let alice_dist = alice
            .groups
            .our_distribution(gid)
            .expect("alice should hold a sender key for the group she created");
        let mut group = crate::group::types::Group::new("team", alice.identity.peer_id.clone());
        group.id = gid;
        let bob_dist = bob
            .groups
            .join_group_and_init(group, alice_dist.clone())
            .expect("bob should join group");
        alice
            .groups
            .install_peer_key(gid, bob_dist)
            .expect("alice should install bob's sender key");
        bob.groups
            .install_peer_key(gid, alice_dist)
            .expect("bob should install alice's sender key");

        // Alice produces a real group message and we hand Bob exactly the envelope
        // the bridge would have delivered — no iroh, no DNS, pure mailbox path.
        let mut msg = Message::for_group(
            alice.identity.peer_id.clone(),
            gid,
            MessageKind::Text("hello group".into()),
        );
        msg.signature = alice.identity.sign(&msg.bytes_to_sign());
        let plaintext = bincode::serialize(&msg).expect("group plaintext should serialize");
        let skm = alice
            .groups
            .encrypt_group_message(gid, &plaintext)
            .expect("alice should encrypt for the group");

        let envelope = BridgeEnvelope {
            message_id: msg.id,
            sender: alice.identity.peer_id.0,
            recipient: bob.identity.peer_id.0,
            lane: BridgeDeliveryLane::TextDm,
            wire_bytes: bincode::serialize(&WireEnvelope::Group(skm))
                .expect("group envelope should serialize"),
            created_at_ms: 1,
            expires_at: crate::network::relay::next_offline_expiry_ts(),
        };

        bob.handle_bridge_delivery(envelope)
            .await
            .expect("bridge-delivered group envelope must be accepted so it gets acked");

        let stored = bob
            .messages
            .get_message_by_id(&msg.id)
            .expect("bridge-delivered group message must be stored locally");
        assert!(
            matches!(stored.status, MessageStatus::Delivered),
            "bridge-delivered group message must be stored as Delivered"
        );
    }

    /// An unverifiable group envelope must be accepted (and therefore acked) but
    /// must not be stored — otherwise a single undecryptable envelope would be
    /// redelivered by the mailbox on every reconnect.
    #[tokio::test(flavor = "multi_thread")]
    async fn bridge_delivered_unverifiable_group_envelope_is_dropped_safely() {
        use crate::crypto::symmetric::EncryptedData;
        use crate::group::sender_keys::SenderKeyMessage;

        let dir = tempfile::tempdir().expect("temp dir should be created");
        let mut config = ADAConfig::default();
        config.storage.data_dir = dir.path().join("bob").to_string_lossy().into_owned();
        let bob = ADACore::new(config, "Bob")
            .await
            .expect("core should initialize");
        let alice = Identity::generate("Alice");

        let bogus = SenderKeyMessage {
            sender: alice.peer_id.clone(),
            group_id: [9u8; 16],
            iteration: 0,
            ciphertext: EncryptedData {
                nonce: [0u8; 12],
                ciphertext: vec![1, 2, 3],
            },
            signing_public: [0u8; 32],
            signature: vec![0u8; 64],
        };
        let envelope = BridgeEnvelope {
            message_id: [0xAA; 16],
            sender: alice.peer_id.0,
            recipient: bob.identity.peer_id.0,
            lane: BridgeDeliveryLane::TextDm,
            wire_bytes: bincode::serialize(&WireEnvelope::Group(bogus))
                .expect("envelope should serialize"),
            created_at_ms: 1,
            expires_at: crate::network::relay::next_offline_expiry_ts(),
        };

        bob.handle_bridge_delivery(envelope)
            .await
            .expect("undecryptable group envelope must still be acked, not looped");

        assert!(
            bob.messages.get_message_by_id(&[0xAA; 16]).is_none(),
            "unverifiable group envelope must not be stored"
        );
    }

    // ── Multi-operator (federated) bridge manifests ───────────────────────────

    /// A manifest payload advertising `(bridge id, port)` pairs.
    ///
    /// Ports must differ: `BridgeManager::upsert_bridge` treats equal
    /// address+port+protocol as the same bridge regardless of id.
    fn manifest_payload(version: u64, bridges: &[(&str, u16)]) -> BridgeManifestPayload {
        BridgeManifestPayload {
            version,
            issued_at_ms: unix_now_ms(),
            ttl_secs: 3_600,
            max_attachment_bytes: Some(1_048_576),
            supports_realtime_calls: true,
            bridges: bridges
                .iter()
                .enumerate()
                .map(|(index, (id, port))| crate::bridge::ManifestBridgeEntry {
                    id: (*id).to_string(),
                    address: "127.0.0.1".to_string(),
                    port: *port,
                    protocol: "websocket".to_string(),
                    hostname: Some("bridge.example".to_string()),
                    insecure: false,
                    fingerprint_hex: hex::encode([0x11u8; 32]),
                    shared_secret_hex: None,
                    priority: 100 + index as u8,
                    is_active: true,
                    front_domain: None,
                    front_url: None,
                    wire_format: None,
                })
                .collect(),
        }
    }

    /// A core whose config trusts `keys` as manifest publishers.
    async fn core_trusting_manifest_keys(
        data_dir: std::path::PathBuf,
        keys: &[&ed25519_dalek::SigningKey],
    ) -> Arc<ADACore> {
        let mut config = ADAConfig::default();
        config.storage.data_dir = data_dir.to_string_lossy().into_owned();
        config.bridge.manifest_public_keys = keys
            .iter()
            .map(|key| hex::encode(key.verifying_key().to_bytes()))
            .collect();
        ADACore::new(config, "Alice")
            .await
            .expect("core should initialize")
    }

    async fn manifest_bridge_ids(core: &ADACore) -> Vec<String> {
        let mut ids = core
            .bridges
            .read()
            .await
            .bridges()
            .iter()
            .filter(|bridge| bridge.source == crate::bridge::BridgeSource::Manifest)
            .map(|bridge| bridge.id.clone())
            .collect::<Vec<_>>();
        ids.sort();
        ids
    }

    /// Manifests from independent operators must be additive. Before this was the
    /// case, `replace_manifest_bridges()` wiped every manifest bridge on each
    /// apply, so the second operator's manifest silently deleted the first one's
    /// bridges (and `fetch_bridge_manifest()` returned on the first success, so the
    /// second manifest was never even requested).
    #[tokio::test(flavor = "multi_thread")]
    async fn manifests_from_independent_operators_are_merged() {
        let operator_a = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let operator_b = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]);
        let dir = tempfile::tempdir().expect("temp dir should be created");

        let core =
            core_trusting_manifest_keys(dir.path().join("data"), &[&operator_a, &operator_b]).await;

        let signed_a = manifest_payload(1, &[("bridge-a", 4401)])
            .to_signed(&operator_a)
            .expect("operator A manifest should sign");
        let signed_b = manifest_payload(1, &[("bridge-b", 4402)])
            .to_signed(&operator_b)
            .expect("operator B manifest should sign");

        core.install_verified_bridge_manifest(signed_a, "https://a.example/manifest.json", false)
            .await
            .expect("operator A manifest should apply");
        core.install_verified_bridge_manifest(signed_b, "https://b.example/manifest.json", false)
            .await
            .expect("operator B manifest must not evict operator A's bridges");

        assert_eq!(
            manifest_bridge_ids(&core).await,
            vec!["bridge-a".to_string(), "bridge-b".to_string()],
            "both operators' bridges must be in the runtime set"
        );
    }

    /// Republishing one operator's manifest may only affect that operator's bridges.
    #[tokio::test(flavor = "multi_thread")]
    async fn refreshing_one_manifest_keeps_other_operators_bridges() {
        let operator_a = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let operator_b = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]);
        let dir = tempfile::tempdir().expect("temp dir should be created");

        let core =
            core_trusting_manifest_keys(dir.path().join("data"), &[&operator_a, &operator_b]).await;

        core.install_verified_bridge_manifest(
            manifest_payload(1, &[("bridge-a", 4401)])
                .to_signed(&operator_a)
                .expect("operator A manifest should sign"),
            "https://a.example/manifest.json",
            false,
        )
        .await
        .expect("operator A manifest should apply");
        core.install_verified_bridge_manifest(
            manifest_payload(1, &[("bridge-b", 4402)])
                .to_signed(&operator_b)
                .expect("operator B manifest should sign"),
            "https://b.example/manifest.json",
            false,
        )
        .await
        .expect("operator B manifest should apply");

        // Operator A retires bridge-a and publishes bridge-a2 instead.
        core.install_verified_bridge_manifest(
            manifest_payload(2, &[("bridge-a2", 4403)])
                .to_signed(&operator_a)
                .expect("operator A v2 manifest should sign"),
            "https://a.example/manifest.json",
            false,
        )
        .await
        .expect("operator A v2 manifest should apply");

        assert_eq!(
            manifest_bridge_ids(&core).await,
            vec!["bridge-a2".to_string(), "bridge-b".to_string()],
            "operator A's retired bridge must go, operator B's bridge must stay"
        );
    }

    /// A replayed older manifest from a legitimate publisher must not downgrade the
    /// bridge set (that would let an old, captured manifest retire live bridges).
    #[tokio::test(flavor = "multi_thread")]
    async fn stale_manifest_does_not_retire_newer_bridges() {
        let operator_a = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let dir = tempfile::tempdir().expect("temp dir should be created");

        let core = core_trusting_manifest_keys(dir.path().join("data"), &[&operator_a]).await;

        core.install_verified_bridge_manifest(
            manifest_payload(2, &[("bridge-new", 4401)])
                .to_signed(&operator_a)
                .expect("v2 manifest should sign"),
            "https://a.example/manifest.json",
            false,
        )
        .await
        .expect("v2 manifest should apply");

        core.install_verified_bridge_manifest(
            manifest_payload(1, &[("bridge-old", 4402)])
                .to_signed(&operator_a)
                .expect("v1 manifest should sign"),
            "https://a.example/manifest.json",
            false,
        )
        .await
        .expect("a stale manifest is a no-op, not a failure");

        assert_eq!(
            manifest_bridge_ids(&core).await,
            vec!["bridge-new".to_string()],
            "a stale manifest must not retire bridges introduced by a newer one"
        );
    }

    /// Merging manifest bridges must never touch bridges configured by hand.
    #[tokio::test(flavor = "multi_thread")]
    async fn manual_bridge_survives_manifest_merge() {
        let operator_a = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let dir = tempfile::tempdir().expect("temp dir should be created");

        let core = core_trusting_manifest_keys(dir.path().join("data"), &[&operator_a]).await;
        core.add_bridge(&format!(
            "websocket 127.0.0.1:4599 fingerprint={} host=manual.example",
            hex::encode([0x22u8; 32])
        ))
        .await
        .expect("manual bridge line should parse");

        core.install_verified_bridge_manifest(
            manifest_payload(1, &[("bridge-a", 4401)])
                .to_signed(&operator_a)
                .expect("manifest should sign"),
            "https://a.example/manifest.json",
            false,
        )
        .await
        .expect("manifest should apply");

        let manual_count = core
            .bridges
            .read()
            .await
            .bridges()
            .iter()
            .filter(|bridge| bridge.source == crate::bridge::BridgeSource::Manual)
            .count();

        assert_eq!(
            manual_count, 1,
            "a manifest update must not remove manually configured bridges"
        );
        assert_eq!(
            manifest_bridge_ids(&core).await,
            vec!["bridge-a".to_string()]
        );
    }

    /// The on-disk cache must carry one document per publisher, and every publisher
    /// must be restored: the old single-document cache format silently kept only one
    /// operator's manifest across restarts.
    #[tokio::test(flavor = "multi_thread")]
    async fn cached_manifests_from_two_operators_restore_together() {
        let operator_a = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let operator_b = ed25519_dalek::SigningKey::from_bytes(&[8u8; 32]);
        let dir = tempfile::tempdir().expect("temp dir should be created");
        let data_dir = dir.path().join("data");

        {
            let core =
                core_trusting_manifest_keys(data_dir.clone(), &[&operator_a, &operator_b]).await;
            core.install_verified_bridge_manifest(
                manifest_payload(1, &[("bridge-a", 4401)])
                    .to_signed(&operator_a)
                    .expect("operator A manifest should sign"),
                "https://a.example/manifest.json",
                true,
            )
            .await
            .expect("operator A manifest should apply");
            core.install_verified_bridge_manifest(
                manifest_payload(1, &[("bridge-b", 4402)])
                    .to_signed(&operator_b)
                    .expect("operator B manifest should sign"),
                "https://b.example/manifest.json",
                true,
            )
            .await
            .expect("operator B manifest should apply");
        }

        // A fresh core on the same data dir restores the cache during construction.
        let restored = core_trusting_manifest_keys(data_dir, &[&operator_a, &operator_b]).await;

        assert_eq!(
            manifest_bridge_ids(&restored).await,
            vec!["bridge-a".to_string(), "bridge-b".to_string()],
            "every cached publisher must be restored"
        );
    }

    // ── Contact key verification (TOFU + safety numbers) ─────────────────────

    async fn core_with_contacts() -> (Arc<ADACore>, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("temp dir should be created");
        let mut config = ADAConfig::default();
        config.storage.data_dir = dir.path().join("data").to_string_lossy().into_owned();
        let core = ADACore::new(config, "Alice")
            .await
            .expect("core should initialize");
        (core, dir)
    }

    /// A contact bundle for `identity`, optionally re-keyed to simulate a
    /// substituted (or legitimately rotated) X3DH identity key.
    fn contact_bundle(identity: &Identity, resigned_dh: Option<([u8; 32], bool)>) -> PublicBundle {
        let mut bundle = identity.public_bundle();
        if let Some((dh_public, with_signature)) = resigned_dh {
            bundle.dh_public = dh_public;
            bundle.ik_signature = with_signature
                .then(|| crate::crypto::verification::sign_ik(&identity.signing_key, &dh_public));
        }
        bundle
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn first_contact_pins_the_identity_key_and_carries_a_binding_signature() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        let bundle = bob.public_bundle();

        assert!(
            bundle.ik_binding_verified().expect("binding must verify"),
            "our own bundle must bind dh_public to peer_id"
        );

        core.add_contact(bundle.clone())
            .expect("contact import should succeed");

        let record = core
            .contact_key_record(&bob.peer_id)
            .expect("first contact must create a pin");
        assert_eq!(record.ik_hex, hex::encode(bundle.dh_public));
        assert!(record.ik_authenticated);
        assert!(record.pending.is_none());
        assert!(record.verified_at_ms.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn reimporting_the_same_key_is_not_a_key_change() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        let bundle = bob.public_bundle();

        core.add_contact(bundle.clone()).expect("first import");
        core.add_contact(bundle).expect("second import");

        let record = core
            .contact_key_record(&bob.peer_id)
            .expect("pin must exist");
        assert!(
            record.pending.is_none(),
            "a re-import of the same key must not raise a warning"
        );
    }

    /// The core guarantee: a substituted key must not take over the conversation.
    #[tokio::test(flavor = "multi_thread")]
    async fn changed_key_is_held_as_pending_and_not_applied() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        let original = bob.public_bundle();
        core.add_contact(original.clone()).expect("first import");

        // Bob "re-keys": same Ed25519 identity, different X3DH identity key. The new
        // key is properly signed, so this is not a forgery — it is exactly the case
        // the user has to confirm out-of-band.
        let rekeyed = contact_bundle(&bob, Some(([0xAB; 32], true)));
        core.add_contact(rekeyed.clone()).expect("re-import");

        let stored = core
            .id_store
            .load_peer_bundle(&bob.peer_id)
            .expect("lookup")
            .expect("contact must still be stored");
        assert_eq!(
            stored.dh_public, original.dh_public,
            "the previously accepted key must stay in force until the user confirms"
        );

        let record = core
            .contact_key_record(&bob.peer_id)
            .expect("pin must exist");
        assert_eq!(record.ik_hex, hex::encode(original.dh_public));
        let pending = record.pending.expect("the new key must be held as pending");
        assert_eq!(pending.dh_public, [0xAB; 32]);
    }

    /// An unsigned swap (no IK binding) is held as pending *and* flagged as
    /// unauthenticated — this is the man-in-the-middle case.
    #[tokio::test(flavor = "multi_thread")]
    async fn unsigned_key_swap_is_pending_and_unauthenticated() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("first import");

        let forged = contact_bundle(&bob, Some(([0xCD; 32], false)));
        assert!(
            !forged.ik_binding_verified().expect("verdict"),
            "a bundle without a binding signature must not be treated as authenticated"
        );
        core.add_contact(forged).expect("import must not error");

        let record = core
            .contact_key_record(&bob.peer_id)
            .expect("pin must exist");
        let pending = record.pending.expect("forged key must be held as pending");
        assert!(pending.ik_signature.is_none());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn accepting_a_key_change_replaces_the_pin_and_drops_the_ratchet() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("first import");

        let rekeyed = contact_bundle(&bob, Some(([0xAB; 32], true)));
        core.add_contact(rekeyed).expect("re-import");

        core.accept_contact_key_change(&bob.peer_id.to_base64())
            .expect("accepting must succeed");

        let stored = core
            .id_store
            .load_peer_bundle(&bob.peer_id)
            .expect("lookup")
            .expect("contact must be stored");
        assert_eq!(stored.dh_public, [0xAB; 32]);

        let record = core
            .contact_key_record(&bob.peer_id)
            .expect("pin must exist");
        assert_eq!(record.ik_hex, hex::encode([0xABu8; 32]));
        assert!(record.pending.is_none(), "pending must be cleared");
        assert!(
            record.verified_at_ms.is_none(),
            "a key change must invalidate a previous verification"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn rejecting_a_key_change_keeps_the_old_key() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        let original = bob.public_bundle();
        core.add_contact(original.clone()).expect("first import");
        core.add_contact(contact_bundle(&bob, Some(([0xAB; 32], true))))
            .expect("re-import");

        core.reject_contact_key_change(&bob.peer_id.to_base64())
            .expect("rejecting must succeed");

        let record = core
            .contact_key_record(&bob.peer_id)
            .expect("pin must exist");
        assert!(record.pending.is_none());
        assert_eq!(record.ik_hex, hex::encode(original.dh_public));

        let stored = core
            .id_store
            .load_peer_bundle(&bob.peer_id)
            .expect("lookup")
            .expect("contact must be stored");
        assert_eq!(stored.dh_public, original.dh_public);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn safety_number_is_reported_and_verification_is_recorded() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("import");
        let peer_b64 = bob.peer_id.to_base64();

        let json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        let safety_number = json["safety_number"].as_str().expect("safety number");
        assert_eq!(safety_number.len(), 60);
        assert!(!json["verified"].as_bool().expect("verified flag"));
        assert!(!json["key_changed"].as_bool().expect("key_changed flag"));

        // The peer computes the same value from their side (bound to PeerId + dh_public).
        let bob_dh = x25519_dalek::PublicKey::from(&bob.dh_key).to_bytes();
        let our_dh = x25519_dalek::PublicKey::from(&core.identity.dh_key).to_bytes();
        let peer_side = crate::crypto::verification::safety_number_v2(
            &bob.peer_id,
            &bob_dh,
            &core.identity.peer_id,
            &our_dh,
        );
        assert_eq!(peer_side.digits(), safety_number);

        core.mark_contact_verified(&peer_b64)
            .expect("marking verified must succeed");

        let json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        assert!(json["verified"].as_bool().expect("verified flag"));
        assert_eq!(
            json["verified_safety_number"].as_str(),
            Some(safety_number),
            "the verified value must be recorded"
        );

        // Swapping Bob's dh_public (same PeerId) MUST change the pending safety number and reset P2P on accept.
        core.set_peer_direct_p2p_policy(&peer_b64, DirectP2pPolicy::AlwaysForMediaAndFiles)
            .expect("verified contact may enable media direct P2P");
        core.add_contact(contact_bundle(&bob, Some(([0xAB; 32], true))))
            .expect("key change held as pending");
        let changed_json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        assert!(changed_json["key_changed"].as_bool().unwrap_or(false));
        let pending_safety = changed_json["pending"]["safety_number"]
            .as_str()
            .expect("pending safety_number must be present");
        assert_ne!(
            pending_safety, safety_number,
            "changing dh_public for the same PeerId must produce a distinct safety number"
        );
        core.accept_contact_key_change(&peer_b64)
            .expect("accepting key change must succeed");
        let after_accept: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        assert_eq!(after_accept["safety_number"].as_str(), Some(pending_safety));
        assert!(!after_accept["verified"].as_bool().unwrap_or(true));
        assert_eq!(after_accept["direct_p2p_policy"].as_str(), Some("never"));

        core.clear_contact_verified(&peer_b64)
            .expect("clearing must succeed");
        let json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        assert!(!json["verified"].as_bool().expect("verified flag"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn direct_p2p_is_relay_only_by_default_and_decoupled_from_verification() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("import");
        let peer_b64 = bob.peer_id.to_base64();

        // 1. Default: policy = Never, IP always hidden.
        assert!(!core.is_peer_direct_p2p_allowed(&peer_b64));
        assert_eq!(core.peer_direct_p2p_policy(&bob.peer_id), DirectP2pPolicy::Never);
        let json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        assert!(!json["direct_p2p_allowed"].as_bool().expect("direct_p2p_allowed"));
        assert_eq!(json["direct_p2p_policy"].as_str(), Some("never"));

        // 2. AlwaysForMediaAndFiles is REFUSED for unverified contact.
        assert!(core
            .set_peer_direct_p2p_policy(&peer_b64, DirectP2pPolicy::AlwaysForMediaAndFiles)
            .is_err());

        // 3. Verified != Direct IP: marking verified MUST NOT auto-enable direct P2P!
        core.mark_contact_verified(&peer_b64).expect("verify");
        assert!(!core.is_peer_direct_p2p_allowed(&peer_b64));
        assert_eq!(core.peer_direct_p2p_policy(&bob.peer_id), DirectP2pPolicy::Never);

        // 4. Verified contact CAN now opt into AlwaysForMediaAndFiles.
        core.set_peer_direct_p2p_policy(&peer_b64, DirectP2pPolicy::AlwaysForMediaAndFiles)
            .expect("verified allows always");
        assert!(core.is_peer_direct_p2p_allowed(&peer_b64));
        assert_eq!(
            core.peer_direct_p2p_policy(&bob.peer_id),
            DirectP2pPolicy::AlwaysForMediaAndFiles
        );

        // 5. Clearing verification downgrades AlwaysForMediaAndFiles -> Never.
        core.clear_contact_verified(&peer_b64).expect("clear");
        assert!(!core.is_peer_direct_p2p_allowed(&peer_b64));
        assert_eq!(core.peer_direct_p2p_policy(&bob.peer_id), DirectP2pPolicy::Never);

        // 6. Legacy boolean toggle maps to AskPerSession (never Always).
        core.set_peer_direct_p2p_allowed(&peer_b64, true).expect("enable ask");
        assert_eq!(
            core.peer_direct_p2p_policy(&bob.peer_id),
            DirectP2pPolicy::AskPerSession
        );
        core.set_peer_direct_p2p_allowed(&peer_b64, false).expect("disable");
        assert_eq!(core.peer_direct_p2p_policy(&bob.peer_id), DirectP2pPolicy::Never);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn contact_key_change_resets_direct_p2p_policy_and_blocks_reenable() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("import");
        let peer_b64 = bob.peer_id.to_base64();

        core.mark_contact_verified(&peer_b64).expect("verify");
        core.set_peer_direct_p2p_policy(&peer_b64, DirectP2pPolicy::AlwaysForMediaAndFiles)
            .expect("always");
        assert_eq!(
            core.peer_direct_p2p_policy(&bob.peer_id),
            DirectP2pPolicy::AlwaysForMediaAndFiles
        );

        // Key change must immediately reset policy to Never and refuse re-enabling while pending.
        core.add_contact(contact_bundle(&bob, Some(([0xDE; 32], true))))
            .expect("re-import triggers key change");
        assert_eq!(core.peer_direct_p2p_policy(&bob.peer_id), DirectP2pPolicy::Never);
        assert!(core
            .set_peer_direct_p2p_policy(&peer_b64, DirectP2pPolicy::AskPerSession)
            .is_err());

        // Accepting key change keeps policy = Never until user re-opts in.
        core.accept_contact_key_change(&peer_b64).expect("accept");
        assert_eq!(core.peer_direct_p2p_policy(&bob.peer_id), DirectP2pPolicy::Never);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn custom_derp_relays_validate_persist_and_enforce_n0_guard() {
        let (core, _dir) = core_with_contacts().await;

        // SSRF / http / IP literals must be rejected.
        assert!(core.add_relay_node("http://derp.community.org").await.is_err());
        assert!(core.add_relay_node("https://127.0.0.1:443").await.is_err());
        assert!(core.add_relay_node("https://192.168.0.1").await.is_err());
        assert!(core.add_relay_node("https://localhost").await.is_err());

        // Cannot disable default n0 relays when no custom relay exists.
        assert!(core.set_use_default_relays(false).await.is_err());

        // Add valid custom community DERP relay -> persisted and n0 can be disabled.
        core.add_relay_node("https://derp.community.org")
            .await
            .expect("valid custom relay");
        core.set_use_default_relays(false)
            .await
            .expect("disable default n0");
        let list: serde_json::Value =
            serde_json::from_str(&core.list_relay_nodes_json()).expect("json");
        assert_eq!(list["use_default_n0"].as_bool(), Some(false));
        assert_eq!(list["custom"].as_array().unwrap().len(), 1);

        // Cannot remove last custom relay while n0 is disabled.
        assert!(core
            .remove_relay_node("https://derp.community.org")
            .await
            .is_err());
        core.set_use_default_relays(true).await.expect("re-enable n0");
        assert!(core
            .remove_relay_node("https://derp.community.org")
            .await
            .expect("remove"));
    }

    #[test]
    fn ice_candidate_filter_blocks_direct_ip_leaks() {
        // Local loopback proxy and TURN relay candidates are allowed.
        assert!(ice_candidate_is_ip_safe(
            "candidate:9999 1 udp 2122260223 127.0.0.1 45123 typ host generation 0"
        ));
        assert!(ice_candidate_is_ip_safe(
            "candidate:2 1 udp 1677729535 198.51.100.10 50000 typ relay raddr 0.0.0.0 rport 0"
        ));
        // Real LAN/WAN host, srflx, prflx, and mDNS candidates MUST be blocked!
        assert!(!ice_candidate_is_ip_safe(
            "candidate:1 1 udp 2122260223 192.168.1.42 54321 typ host generation 0"
        ));
        assert!(!ice_candidate_is_ip_safe(
            "candidate:1 1 udp 1686052607 203.0.113.5 54321 typ srflx raddr 192.168.1.42 rport 54321"
        ));
        assert!(!ice_candidate_is_ip_safe(
            "candidate:1 1 udp 2122260223 abcdef.local 54321 typ host generation 0"
        ));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn multi_publisher_trust_store_revokes_builtin_keys_and_enforces_ttl_on_import() {
        let dir = tempfile::tempdir().unwrap();
        let builtin_key = ed25519_dalek::SigningKey::from_bytes(&[0x31u8; 32]);
        let builtin_pub_hex = hex::encode(builtin_key.verifying_key().to_bytes());
        let mut config = ADAConfig::default();
        config.storage.data_dir = dir.path().to_string_lossy().to_string();
        config.bridge.manifest_public_keys = vec![builtin_pub_hex.clone()];
        let core = ADACore::with_identity(config, Arc::new(Identity::generate("Alice")))
            .await
            .unwrap();

        // 1. Expired manifest must be rejected on import (TTL enforcement!).
        let expired_payload = BridgeManifestPayload {
            version: 1,
            issued_at_ms: unix_now_ms().saturating_sub(120_000),
            ttl_secs: 60,
            max_attachment_bytes: Some(262_144),
            supports_realtime_calls: true,
            bridges: vec![crate::bridge::manifest::ManifestBridgeEntry {
                id: "b1".into(),
                address: "bridge.example.org".into(),
                port: 443,
                protocol: "websocket_tls".into(),
                hostname: Some("bridge.example.org".into()),
                insecure: false,
                fingerprint_hex: hex::encode([0x22u8; 32]),
                shared_secret_hex: None,
                priority: 100,
                is_active: true,
                front_domain: None,
                front_url: None,
                wire_format: Some("json".into()),
            }],
        };
        let expired_signed = expired_payload.to_signed(&builtin_key).unwrap();
        let expired_json = serde_json::to_string(&expired_signed).unwrap();
        assert!(core
            .import_bridge_manifest_json(&expired_json, "manual", None)
            .await
            .is_err());

        // 2. Valid fresh manifest imports cleanly.
        let mut fresh_payload = expired_payload;
        fresh_payload.issued_at_ms = unix_now_ms();
        fresh_payload.ttl_secs = 3600;
        let fresh_signed = fresh_payload.to_signed(&builtin_key).unwrap();
        let fresh_json = serde_json::to_string(&fresh_signed).unwrap();
        core.import_bridge_manifest_json(&fresh_json, "manual", None)
            .await
            .expect("fresh manifest should apply");
        assert!(core.bridges.read().await.bridges().iter().any(|b| b.id == "b1"));

        // 3. Author-Independence: revoking the compiled-in/builtin key removes it AND its bridges!
        core.remove_trusted_manifest_publisher(&builtin_pub_hex)
            .await
            .expect("revoke builtin key");
        assert!(!core.bridges.read().await.bridges().iter().any(|b| b.id == "b1"));
        // Subsequent import signed by the revoked key is rejected!
        assert!(core
            .import_bridge_manifest_json(&fresh_json, "manual", None)
            .await
            .is_err());

        // 4. SSRF / http:// URL validation rejects non-HTTPS & private hosts.
        assert!(validate_manifest_fetch_url("http://evil.example.org/manifest.json").is_err());
        assert!(validate_manifest_fetch_url("https://192.168.1.1/manifest.json").is_err());
        assert!(validate_manifest_fetch_url("https://169.254.169.254/latest").is_err());
        assert!(validate_manifest_fetch_url("https://bridges.community.org/manifest.json").is_ok());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn verification_is_refused_while_a_key_change_is_pending() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("import");
        core.add_contact(contact_bundle(&bob, Some(([0xAB; 32], true))))
            .expect("re-import");

        let err = core
            .mark_contact_verified(&bob.peer_id.to_base64())
            .expect_err("verifying with an undecided key change must be refused");

        assert!(matches!(err, ADAError::Crypto(_)));
    }

    /// Pins must survive a restart, and a contact saved before pinning existed must
    /// be adopted rather than reported as a change.
    #[tokio::test(flavor = "multi_thread")]
    async fn pins_survive_restart_and_backfill_pre_existing_contacts() {
        let dir = tempfile::tempdir().expect("temp dir should be created");
        let data_dir = dir.path().join("data");
        let bob = Identity::generate("Bob");
        let original = bob.public_bundle();

        {
            let mut config = ADAConfig::default();
            config.storage.data_dir = data_dir.to_string_lossy().into_owned();
            let core = ADACore::new(config, "Alice").await.expect("core");
            core.add_contact(original.clone()).expect("import");
        }

        // Simulate a contact that predates pinning: drop the record, keep the bundle.
        {
            let mut config = ADAConfig::default();
            config.storage.data_dir = data_dir.to_string_lossy().into_owned();
            let core = ADACore::new(config, "Alice").await.expect("core");
            let peer = bob.peer_id.clone();
            core.id_store
                .kv()
                .delete(&ADACore::contact_key_kv_key(&peer));

            // Re-constructing the core runs the backfill.
            let mut config = ADAConfig::default();
            config.storage.data_dir = data_dir.to_string_lossy().into_owned();
            let restored = ADACore::new(config, "Alice").await.expect("core");
            let record = restored
                .contact_key_record(&peer)
                .expect("backfill must adopt the existing key");
            assert_eq!(record.ik_hex, hex::encode(original.dh_public));
            assert!(
                record.pending.is_none(),
                "adopting an existing key is not a key change"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn post_quantum_status_reported_and_persisted() {
        let (core, _dir) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        core.add_contact(bob.public_bundle()).expect("import");
        let peer_b64 = bob.peer_id.to_base64();

        // 1. Check is_post_quantum direct method
        assert!(core.is_post_quantum(&bob.peer_id));

        // 2. Check get_contact_security_json contains is_post_quantum: true
        let json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&peer_b64)).expect("valid json");
        assert_eq!(json["is_post_quantum"], serde_json::Value::Bool(true));

        // 3. Check list_contact_security_json contains is_post_quantum: true
        let list_json: serde_json::Value =
            serde_json::from_str(&core.list_contact_security_json()).expect("valid json");
        let list_arr = list_json.as_array().expect("array");
        let found = list_arr.iter().any(|item| item["peer_id"] == peer_b64 && item["is_post_quantum"] == true);
        assert!(found);

        // 4. Classical peer without PQ SPK reports false
        let classical_peer = Identity::generate("Charlie");
        let mut classical_bundle = classical_peer.public_bundle();
        classical_bundle.pq_spk_public = None;
        classical_bundle.pq_spk_signature = None;
        core.add_contact(classical_bundle).expect("import classical");
        assert!(!core.is_post_quantum(&classical_peer.peer_id));
        let c_json: serde_json::Value =
            serde_json::from_str(&core.get_contact_security_json(&classical_peer.peer_id.to_base64())).expect("valid json");
        assert_eq!(c_json["is_post_quantum"], serde_json::Value::Bool(false));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn dm_impersonation_and_invalid_x3dh_preserve_live_session_and_opk() {
        let (alice, _dir_a) = core_with_contacts().await;
        let (bob, _dir_b) = core_with_contacts().await;
        let (mallory, _dir_m) = core_with_contacts().await;

        alice.add_contact(bob.public_bundle()).expect("alice adds bob");
        bob.add_contact(alice.public_bundle()).expect("bob adds alice");
        mallory.add_contact(bob.public_bundle()).expect("mallory adds bob");

        // 1. Establish a legitimate session Alice -> Bob
        let (_, wire1_bytes) = alice
            .prepare_text_message(bob.peer_id(), "legit 1".into(), None)
            .await
            .expect("alice prepares msg 1");
        let WireEnvelope::Dm(wire1) = bincode::deserialize(&wire1_bytes).unwrap() else {
            panic!("expected Dm envelope");
        };
        let opks_before = bob.prekeys.read().await.opk_count();
        bob.receive_encrypted_wire(wire1.clone())
            .await
            .expect("legit X3DH must succeed");
        let opks_after_legit = bob.prekeys.read().await.opk_count();
        assert_eq!(opks_after_legit + 1, opks_before, "legit X3DH consumes 1 OPK");

        // 2. Replaying wire1 MUST fail and MUST NOT reset Bob's live session
        assert!(
            bob.receive_encrypted_wire(wire1).await.is_err(),
            "replayed X3DH handshake must be rejected"
        );

        // 3. Mallory crafts an X3DH packet claiming wire.sender = Alice, targeting an unused OPK of Bob
        let (_, mallory_wire_bytes) = mallory
            .prepare_text_message(bob.peer_id(), "spoof".into(), None)
            .await
            .expect("mallory prepares msg");
        let WireEnvelope::Dm(mut spoof_wire) = bincode::deserialize(&mallory_wire_bytes).unwrap() else {
            panic!("expected Dm envelope");
        };
        spoof_wire.sender = alice.peer_id().clone();
        assert!(
            bob.receive_encrypted_wire(spoof_wire).await.is_err(),
            "cross-peer wire.sender impersonation must be rejected"
        );
        // OPK pool must remain untouched after rejected spoof
        assert_eq!(
            bob.prekeys.read().await.opk_count(),
            opks_after_legit,
            "rejected X3DH must NOT consume OPKs"
        );

        // 4. Legitimate follow-up message #2 from Alice still decrypts seamlessly!
        let (_, wire2_bytes) = alice
            .prepare_text_message(bob.peer_id(), "legit 2".into(), None)
            .await
            .expect("alice prepares msg 2");
        let WireEnvelope::Dm(wire2) = bincode::deserialize(&wire2_bytes).unwrap() else {
            panic!("expected Dm envelope");
        };
        bob.receive_encrypted_wire(wire2)
            .await
            .expect("live session must survive rejected X3DH attacks");
        let conv = ConversationId::Direct(alice.peer_id().clone());
        let msgs = bob.get_messages(&conv, 10);
        assert_eq!(msgs.len(), 2, "only the 2 legitimate messages should be stored");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn pq_contact_blocks_bundle_and_x3dh_downgrades() {
        let (alice, _dir_a) = core_with_contacts().await;
        let (bob, _dir_b) = core_with_contacts().await;

        let bob_pq = bob.public_bundle();
        alice.add_contact(bob_pq.clone()).expect("initial PQ import");

        // Attempting to re-import Bob with PQ stripped must be rejected.
        let mut downgraded_pq = bob_pq.clone();
        downgraded_pq.pq_spk_public = None;
        downgraded_pq.pq_spk_signature = None;
        assert!(
            alice.add_contact(downgraded_pq).is_err(),
            "downgrading a PQ contact bundle to classical must be rejected"
        );

        // Attempting to re-import Bob with ik_signature stripped must be rejected.
        let mut downgraded_ik = bob_pq.clone();
        downgraded_ik.ik_signature = None;
        assert!(
            alice.add_contact(downgraded_ik).is_err(),
            "downgrading an authenticated contact to unsigned IK must be rejected"
        );

        // Classical X3DH wire from a known PQ contact must be rejected on receive.
        let mut alice_classical_bundle = alice.public_bundle();
        alice_classical_bundle.pq_spk_public = None;
        alice_classical_bundle.pq_spk_signature = None;
        bob.add_contact(alice_classical_bundle)
            .expect("bob adds classical bundle");
        let (_, bob_classical_wire_bytes) = bob
            .prepare_text_message(alice.peer_id(), "downgraded".into(), None)
            .await
            .expect("bob sends classical");
        let WireEnvelope::Dm(bob_classical_wire) =
            bincode::deserialize(&bob_classical_wire_bytes).unwrap()
        else {
            panic!("expected Dm envelope");
        };
        assert!(bob_classical_wire.pq_ciphertext.is_none());
        assert!(
            alice.receive_encrypted_wire(bob_classical_wire).await.is_err(),
            "classical X3DH from a known PQ contact must be rejected"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn contact_card_v4_rejects_stripped_pq_and_tampered_bundle_sig() {
        let (alice, _dir_a) = core_with_contacts().await;
        let (bob, _dir_b) = core_with_contacts().await;

        let card_json = bob.contact_card_json().expect("v4 card json");
        let card: crate::pattern_auth::PatternContactCard =
            crate::pattern_auth::parse_contact_card(&card_json).expect("parse v4 card");
        assert_eq!(card.v, 4);
        assert!(!card.bundle_sig.is_empty(), "v4 card must carry bundle_sig");
        assert!(!card.pq_spk.is_empty(), "v4 card must carry pq_spk");

        // Verify valid card via FFI
        let handle = crate::ffi::AdaCoreHandle::for_test(alice.clone());
        let c_valid = std::ffi::CString::new(card_json.clone()).unwrap();
        let res_ok = unsafe {
            crate::ffi::ada_add_contact_json(&handle as *const _, c_valid.as_ptr())
        };
        assert_eq!(res_ok, crate::ffi::AdaResult::Ok);

        // Tamper OPK ID while leaving bundle_sig untouched -> must fail
        let mut tampered_opk = card.clone();
        tampered_opk.opk_id = "999999".to_string();
        let c_tampered =
            std::ffi::CString::new(serde_json::to_string(&tampered_opk).unwrap()).unwrap();
        let res_tampered = unsafe {
            crate::ffi::ada_add_contact_json(&handle as *const _, c_tampered.as_ptr())
        };
        assert_eq!(res_tampered, crate::ffi::AdaResult::InvalidArg);

        // Strip PQ SPK from v4 card -> must fail
        let mut stripped_pq = card.clone();
        stripped_pq.pq_spk.clear();
        stripped_pq.pq_spk_sig.clear();
        let c_stripped =
            std::ffi::CString::new(serde_json::to_string(&stripped_pq).unwrap()).unwrap();
        let res_stripped = unsafe {
            crate::ffi::ada_add_contact_json(&handle as *const _, c_stripped.as_ptr())
        };
        assert_eq!(res_stripped, crate::ffi::AdaResult::InvalidArg);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn spk_is_random_and_prekeys_persist_and_rotate_with_grace_window() {
        // 1. Random SPK/PQ-SPK: importing the same IdentityExport standalone produces distinct random SPKs.
        let id = Identity::generate("Bob");
        let exp = id.export_secret();
        let id_a = Identity::import_secret(crate::identity::IdentityExport {
            signing_key_bytes: exp.signing_key_bytes,
            dh_key_bytes: exp.dh_key_bytes,
            display_name: exp.display_name.clone(),
            spk_epoch: exp.spk_epoch,
        })
        .unwrap();
        let id_b = Identity::import_secret(crate::identity::IdentityExport {
            signing_key_bytes: exp.signing_key_bytes,
            dh_key_bytes: exp.dh_key_bytes,
            display_name: exp.display_name.clone(),
            spk_epoch: exp.spk_epoch,
        })
        .unwrap();
        assert_ne!(
            id_a.spk_public(),
            id_b.spk_public(),
            "SPK must be randomly generated, not deterministically derived from signing_key"
        );
        assert_ne!(
            id_a.pq_spk_public().0,
            id_b.pq_spk_public().0,
            "PQ-SPK must be randomly generated, not deterministically derived from signing_key"
        );

        // 2. Restart persistence + distinct OPK reservation per bundle share.
        let dir = tempfile::tempdir().unwrap();
        let bob_dir = dir.path().join("bob");
        let mut cfg_b = ADAConfig::default();
        cfg_b.storage.data_dir = bob_dir.to_string_lossy().into_owned();
        cfg_b.network.stun_servers = vec![];

        let bob_boot1 = ADACore::new(cfg_b.clone(), "Bob").await.unwrap();
        bob_boot1.save_identity(b"test-pass").unwrap();
        let bundle_1 = bob_boot1.public_bundle();
        let bundle_2 = bob_boot1.public_bundle();
        let bundle_pre_rot_eve = bob_boot1.public_bundle();
        assert!(bundle_1.opk_id.is_some() && bundle_2.opk_id.is_some());
        assert_ne!(
            bundle_1.opk_id, bundle_2.opk_id,
            "repeated public_bundle() calls must reserve distinct OPKs"
        );
        drop(bob_boot1);

        // Restart Bob from the same data_dir — persisted random SPK/PQ-SPK and OPK pool must restore!
        let bob_boot2 = ADACore::load(cfg_b, b"test-pass").await.unwrap();
        assert_eq!(
            bob_boot2.identity.spk_public(),
            bundle_1.spk_public,
            "persisted random SPK must survive restart"
        );
        assert_eq!(
            bob_boot2.identity.pq_spk_public().0,
            bundle_1.pq_spk_public.clone().unwrap(),
            "persisted random PQ-SPK must survive restart"
        );

        // Alice encrypts using pre-restart bundle_1 (including its OPK) -> restarted Bob decrypts!
        let (alice, _dir_a) = core_with_contacts().await;
        alice.add_contact(bundle_1).unwrap();
        let (_, w_alice_bytes) = alice
            .prepare_text_message(bob_boot2.peer_id(), "after restart".into(), None)
            .await
            .unwrap();
        let WireEnvelope::Dm(w_alice) = bincode::deserialize(&w_alice_bytes).unwrap() else {
            panic!("expected Dm");
        };
        bob_boot2
            .receive_encrypted_wire(w_alice)
            .await
            .expect("restarted Bob must decrypt X3DH using persisted SPK + OPK");

        // 3. Rotate Bob's SPK/PQ-SPK -> grace window accepts pre-rotation bundle_2,
        //    live SPK accepts post-rotation bundle_3!
        let old_spk = bob_boot2.identity.spk_public();
        let old_pq = bob_boot2.identity.pq_spk_public().0;
        bob_boot2.force_rotate_spk().await.unwrap();
        assert_ne!(bob_boot2.identity.spk_public(), old_spk);
        assert_ne!(bob_boot2.identity.pq_spk_public().0, old_pq);
        assert_eq!(bob_boot2.prekeys.read().await.grace_spk_count(), 1);

        // Charlie uses pre-rotation bundle_2 -> succeeds via grace window!
        let (charlie, _dir_c) = core_with_contacts().await;
        charlie.add_contact(bundle_2).unwrap();
        let (_, w_charlie_bytes) = charlie
            .prepare_text_message(bob_boot2.peer_id(), "grace window ok".into(), None)
            .await
            .unwrap();
        let WireEnvelope::Dm(w_charlie) = bincode::deserialize(&w_charlie_bytes).unwrap() else {
            panic!("expected Dm");
        };
        bob_boot2
            .receive_encrypted_wire(w_charlie)
            .await
            .expect("pre-rotation bundle must decrypt during grace window");

        // Dave uses post-rotation bundle_3 -> succeeds via new live SPK/PQ-SPK!
        let bundle_3 = bob_boot2.public_bundle();
        let (dave, _dir_d) = core_with_contacts().await;
        dave.add_contact(bundle_3).unwrap();
        let (_, w_dave_bytes) = dave
            .prepare_text_message(bob_boot2.peer_id(), "new spk ok".into(), None)
            .await
            .unwrap();
        let WireEnvelope::Dm(w_dave) = bincode::deserialize(&w_dave_bytes).unwrap() else {
            panic!("expected Dm");
        };
        bob_boot2
            .receive_encrypted_wire(w_dave)
            .await
            .expect("post-rotation bundle must decrypt with new SPK");

        // 4. After grace window is purged, Eve's stale pre-rotation bundle is rejected!
        bob_boot2.prekeys.write().await.purge_grace_spks().unwrap();
        let (eve, _dir_e) = core_with_contacts().await;
        eve.add_contact(bundle_pre_rot_eve).unwrap();
        let (_, w_eve_bytes) = eve
            .prepare_text_message(bob_boot2.peer_id(), "expired grace".into(), None)
            .await
            .unwrap();
        let WireEnvelope::Dm(w_eve) = bincode::deserialize(&w_eve_bytes).unwrap() else {
            panic!("expected Dm");
        };
        assert!(
            bob_boot2.receive_encrypted_wire(w_eve).await.is_err(),
            "handshake encrypted to retired SPK must fail once grace window expires"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn group_persistence_kick_rotation_and_spoof_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg_a = ADAConfig::default();
        cfg_a.storage.data_dir = dir.path().join("alice").to_string_lossy().into_owned();
        cfg_a.network.stun_servers = vec![];
        let mut cfg_b = ADAConfig::default();
        cfg_b.storage.data_dir = dir.path().join("bob").to_string_lossy().into_owned();
        cfg_b.network.stun_servers = vec![];
        let (mallory, _dir_m) = core_with_contacts().await;

        let alice = ADACore::new(cfg_a.clone(), "Alice").await.unwrap();
        alice.save_identity(b"pass-a").unwrap();
        let bob = ADACore::new(cfg_b.clone(), "Bob").await.unwrap();
        bob.save_identity(b"pass-b").unwrap();

        let (gid, _topic) = alice.create_group("Ops").await;
        alice
            .groups
            .add_member(gid, bob.peer_id().clone(), "Bob".into(), alice.peer_id())
            .unwrap();
        let alice_dist = alice.groups.our_distribution(gid).unwrap();
        let mut g_bob = crate::group::types::Group::new("Ops", alice.peer_id().clone());
        g_bob.id = gid;
        let bob_dist = bob.groups.join_group_and_init(g_bob.clone(), alice_dist.clone()).unwrap();
        alice
            .groups
            .install_peer_key_authenticated(gid, bob.peer_id(), bob_dist, true)
            .unwrap();

        // Spoofed duplicate GroupInvite must NOT overwrite existing group
        assert!(
            bob.groups.join_group_and_init(g_bob, alice_dist.clone()).is_err(),
            "existing group must not be overwritten by duplicate invite"
        );

        // Non-member Mallory cannot install a SenderKey into Alice's group
        let mut mallory_sess = crate::group::sender_keys::SenderKeySession::new(gid);
        let mallory_dist = mallory_sess.init_sender_key(mallory.peer_id().clone());
        assert!(
            alice
                .groups
                .install_peer_key_authenticated(gid, mallory.peer_id(), mallory_dist, true)
                .is_err(),
            "non-member SenderKeyDistribution must be rejected"
        );

        // Restart both Alice & Bob: persisted groups + SenderKey sessions must survive!
        let alice_pid = alice.peer_id().clone();
        let bob_pid = bob.peer_id().clone();
        drop(alice);
        drop(bob);

        let alice2 = ADACore::load(cfg_a, b"pass-a").await.unwrap();
        let bob2 = ADACore::load(cfg_b, b"pass-b").await.unwrap();
        assert!(alice2.groups.is_member(&gid, &bob_pid));
        assert!(bob2.groups.is_member(&gid, &alice_pid));

        let skm = alice2
            .groups
            .encrypt_group_message(gid, b"after group restart")
            .unwrap();
        assert_eq!(
            bob2.groups.decrypt_group_message(&skm).unwrap(),
            b"after group restart"
        );

        // Kick Bob: Alice purges Bob's SenderKey and rotates to epoch 2.
        let rotated = alice2
            .groups
            .remove_member(gid, &bob_pid, &alice_pid)
            .unwrap();
        assert_eq!(rotated.epoch, 2);
        assert!(!alice2.groups.is_member(&gid, &bob_pid));

        // Post-kick message from Alice cannot be decrypted by Bob using his old epoch-1 key!
        let post_kick = alice2
            .groups
            .encrypt_group_message(gid, b"secret after kick")
            .unwrap();
        assert!(
            bob2.groups.decrypt_group_message(&post_kick).is_err(),
            "kicked member must not decrypt post-rotation group messages"
        );

        // Cleartext SenderKeyDistribution over gossip is rejected cleanly.
        let bad_env = crate::network::gossip::GossipEnvelope::new_signed(
            &alice2.identity,
            gid,
            crate::network::gossip::GossipPayload::SenderKeyDistribution {
                sender_key_bytes: bincode::serialize(&rotated).unwrap(),
                epoch: rotated.epoch,
            },
        )
        .unwrap();
        bob2.handle_gossip_envelope(bad_env).await;
        // Bob still cannot decrypt post_kick because gossip SKD was rejected!
        assert!(
            bob2.groups.decrypt_group_message(&post_kick).is_err(),
            "cleartext gossip SenderKeyDistribution must be ignored"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn call_manager_blocks_third_party_hijack_and_hangup() {
        let (alice, _dir_a) = core_with_contacts().await;
        let bob = Identity::generate("Bob");
        let mallory = Identity::generate("Mallory");

        let valid_sdp = "v=0\r\no=ada 0 0 IN IP4 0.0.0.0\r\ns=ADA Call\r\nt=0 0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\na=sendrecv\r\n".to_string();
        let (call_id, _) = alice
            .call_mgr
            .initiate_call(bob.peer_id.clone(), valid_sdp.clone(), false)
            .await
            .unwrap();

        // Mallory tries to hijack Answer, ICE, and Hangup for Alice<->Bob call
        assert!(
            alice
                .call_mgr
                .set_remote_sdp_from_peer(call_id, &mallory.peer_id, valid_sdp.clone())
                .await
                .is_err(),
            "third-party Answer SDP must be rejected"
        );
        assert!(
            alice
                .call_mgr
                .hangup_from_peer(call_id, &mallory.peer_id)
                .await
                .is_err(),
            "third-party Hangup must be rejected"
        );
        assert!(
            !alice.call_mgr.verify_call_peer(call_id, &mallory.peer_id).await,
            "verify_call_peer must return false for third party"
        );
        // Call with Bob is STILL active/ringing!
        assert!(alice.call_mgr.active_calls().await.contains(&call_id));

        // Legitimate Bob Answer and Hangup succeed!
        alice
            .call_mgr
            .set_remote_sdp_from_peer(call_id, &bob.peer_id, valid_sdp)
            .await
            .expect("legitimate peer Answer must succeed");
        let ended = alice
            .call_mgr
            .hangup_from_peer(call_id, &bob.peer_id)
            .await
            .expect("legitimate peer Hangup must succeed");
        assert!(ended.is_some());
        assert!(alice.call_mgr.active_calls().await.is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn sync_response_rejects_forged_messages_and_unauthorized_edits() {
        let (alice, _dir_a) = core_with_contacts().await;
        let (bob, _dir_b) = core_with_contacts().await;
        let (charlie, _dir_c) = core_with_contacts().await;

        let conv = ConversationId::Direct(bob.peer_id().clone());
        // Seed one legitimate Alice-authored message in Alice's history
        let mut alice_orig = Message::new(
            alice.peer_id().clone(),
            Some(bob.peer_id().clone()),
            MessageKind::Text("Alice original".into()),
        );
        alice_orig.signature = alice.identity.sign(&alice_orig.bytes_to_sign());
        let alice_orig_id = alice_orig.id;
        alice
            .messages
            .save_message_with_unread(&conv, alice_orig, false)
            .unwrap();

        // 1. Unsigned message claiming to be from Alice (history fabrication!)
        let forged_from_alice = Message::new(
            alice.peer_id().clone(),
            Some(bob.peer_id().clone()),
            MessageKind::Text("I never said this!".into()),
        );

        // 2. Validly signed message by Charlie smuggled in Bob's SyncResponse
        let mut charlie_msg = Message::new(
            charlie.peer_id().clone(),
            Some(alice.peer_id().clone()),
            MessageKind::Text("Impersonating Charlie".into()),
        );
        charlie_msg.signature = charlie.identity.sign(&charlie_msg.bytes_to_sign());

        // 3. Validly signed Edit by Bob attempting to overwrite Alice's message!
        let mut spoofed_edit = Message::new(
            bob.peer_id().clone(),
            Some(alice.peer_id().clone()),
            MessageKind::Edit {
                target_msg_id: alice_orig_id,
                new_text: "Tampered Alice text".into(),
            },
        );
        spoofed_edit.signature = bob.identity.sign(&spoofed_edit.bytes_to_sign());

        // 4. Legitimate signed message from Bob -> should be the ONLY one inserted!
        let mut legit_bob = Message::new(
            bob.peer_id().clone(),
            Some(alice.peer_id().clone()),
            MessageKind::Text("Genuine Bob message".into()),
        );
        legit_bob.signature = bob.identity.sign(&legit_bob.bytes_to_sign());
        let legit_bob_id = legit_bob.id;

        let applied = alice
            .apply_sync_response_from_peer(
                bob.peer_id(),
                vec![forged_from_alice, charlie_msg, spoofed_edit, legit_bob],
            )
            .await;
        assert_eq!(applied, 1, "only the 1 authentic signed message should be applied");
        assert!(alice.messages.get_message_by_id(&legit_bob_id).is_some());
        let stored = alice.messages.get_messages(&conv, None, 20);
        assert_eq!(stored.len(), 2, "Alice original + genuine Bob message only");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn transfer_rejects_oom_size_and_unauthorized_chunk_requests() {
        let (mgr, _rx) = crate::transfer::TransferManager::new();
        let bob = Identity::generate("Bob");
        let mallory = Identity::generate("Mallory");

        // 1. OOM attack: file_size = u64::MAX with chunk_count = 1 must be rejected cleanly
        let evil_meta = crate::transfer::TransferMeta {
            id: [7u8; 16],
            peer: bob.peer_id.clone(),
            file_name: "bomb.bin".into(),
            file_size: u64::MAX,
            mime_type: "application/octet-stream".into(),
            checksum: [0u8; 32],
            encryption_key: [1u8; 32],
            chunk_count: 1,
            chunk_size: crate::CHUNK_SIZE as u32,
            is_outbound: false,
        };
        assert!(
            mgr.accept_transfer(evil_meta).await.is_err(),
            "oversized file_size transfer must be rejected before allocation"
        );

        // 2. Outbound transfer owned by Bob: Mallory's ChunkRequest must be rejected!
        let meta = mgr
            .send_file(
                bob.peer_id.clone(),
                std::path::Path::new("secret.txt"),
                "text/plain".into(),
                b"top secret payload".to_vec(),
            )
            .await
            .unwrap();
        assert!(
            mgr.outbound_chunk_for_peer(&meta.id, &mallory.peer_id, 0)
                .await
                .is_err(),
            "non-recipient peer must not fetch outbound chunks"
        );
        let legit_chunk = mgr
            .outbound_chunk_for_peer(&meta.id, &bob.peer_id, 0)
            .await
            .unwrap();
        assert!(legit_chunk.is_some());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn blob_e2ee_streaming_roundtrip_and_tamper_rejection() {
        let key = crate::crypto::symmetric::generate_key();
        let payload = vec![0x5Au8; 150_000]; // spans 3 x 64 KiB chunks

        let (mut ct, _ct_hash, pt_hash) =
            crate::network::iroh_transport::encrypt_blob_bytes(&payload, &key).unwrap();
        assert!(ct.starts_with(crate::network::iroh_transport::BLOB_E2EE_MAGIC));
        assert_ne!(&ct[..], &payload[..]);

        let dec =
            crate::network::iroh_transport::decrypt_blob_bytes(&ct, &key, &pt_hash).unwrap();
        assert_eq!(dec, payload);

        // Wrong key must fail
        let wrong_key = crate::crypto::symmetric::generate_key();
        assert!(
            crate::network::iroh_transport::decrypt_blob_bytes(&ct, &wrong_key, &pt_hash).is_err()
        );

        // Truncated ciphertext (dropping last chunk) must fail due to is_final AAD binding
        let truncated = &ct[..ct.len() - 40];
        assert!(
            crate::network::iroh_transport::decrypt_blob_bytes(truncated, &key, &pt_hash).is_err()
        );

        // Tampered ciphertext byte must fail Poly1305 verification
        ct[40] ^= 0x01;
        assert!(crate::network::iroh_transport::decrypt_blob_bytes(&ct, &key, &pt_hash).is_err());

        // File streaming encrypt/decrypt roundtrip
        let dir = tempfile::tempdir().unwrap();
        let src_file = dir.path().join("plain.bin");
        let enc_file = dir.path().join("enc.bin");
        let dec_file = dir.path().join("dec.bin");
        tokio::fs::write(&src_file, &payload).await.unwrap();
        let (_f_ct_hash, f_pt_hash, _f_ct_len) =
            crate::network::iroh_transport::encrypt_blob_file_streaming(&src_file, &enc_file, &key)
                .await
                .unwrap();
        assert_eq!(f_pt_hash, pt_hash);
        crate::network::iroh_transport::decrypt_blob_file_streaming(
            &enc_file, &dec_file, &key, &f_pt_hash,
        )
        .await
        .unwrap();
        assert_eq!(tokio::fs::read(&dec_file).await.unwrap(), payload);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn offgrid_mesh_beacon_v2_dtn_and_no_ack_reflection() {
        use crate::network::mesh_radio::{compute_short_id, CompactFrame, FrameType, RadioTransportKind};

        let (alice, _dir_a) = core_with_contacts().await;
        let (bob, _dir_b) = core_with_contacts().await;

        let alice_bundle = alice.public_bundle();
        let bob_bundle = bob.public_bundle();
        alice.add_contact(bob_bundle).unwrap();
        bob.add_contact(alice_bundle).unwrap();

        // 1. Offline send queues a DTN bundle in Alice's mesh_radio_router
        let msg = Message::new(
            alice.peer_id().clone(),
            Some(bob.peer_id().clone()),
            MessageKind::Text("Off-grid DTN hello!".into()),
        );
        let (peer, wire_bytes, msg_id) = alice.prepare_message(msg).await.unwrap();
        let outcome = alice
            .route_wire_with_policy(&peer, msg_id, wire_bytes.clone(), DeliveryClass::DirectMessage, true)
            .await
            .unwrap();
        assert_eq!(outcome.route, TransportRoute::OfflineQueue);

        // 2. Spoofed/unauthenticated DataConfirm from unknown or bogus payload MUST NOT produce an ACK
        let bogus_frame = CompactFrame {
            version: 1,
            frame_type: FrameType::DataConfirm,
            sender_short_id: compute_short_id(&bob.peer_id().0),
            recipient_short_id: compute_short_id(&alice.peer_id().0),
            msg_id: 555,
            frag_index: 0,
            frag_total: 1,
            ttl: 2,
            payload: bytes::Bytes::from_static(b"not-valid-wire-envelope"),
        };
        let reflected = alice
            .handle_incoming_radio_frame(
                &bogus_frame.encode(),
                RadioTransportKind::LanMulticast,
                "192.168.1.99".into(),
                -50,
            )
            .await
            .unwrap();
        assert!(reflected.is_none(), "unauthenticated garbage payload must never trigger an ACK");

        // 3. Signed BeaconV2 from Bob authenticates Bob, registers route, and flushes DTN via SendViaLocalMesh
        let bob_beacon = bob.generate_mesh_beacon();
        assert!(
            !bob_beacon.windows(32).any(|w| w == bob.peer_id().0),
            "beacon must never expose raw 32-byte PeerId"
        );
        alice
            .handle_incoming_radio_frame(
                &bob_beacon,
                RadioTransportKind::LanMulticast,
                "192.168.1.42".into(),
                -55,
            )
            .await
            .unwrap();

        let routes_json = alice.list_mesh_radio_routes_json();
        assert!(routes_json.contains(&bob.peer_id().to_base64()));
        assert!(routes_json.contains("192.168.1.42"));

        // 4. Alice prepares fragments -> Bob receives them and generates an authenticated ACK -> Alice purges DTN
        let alice_beacon = alice.generate_mesh_beacon();
        bob.handle_incoming_radio_frame(
            &alice_beacon,
            RadioTransportKind::LanMulticast,
            "192.168.1.10".into(),
            -55,
        )
        .await
        .unwrap();

        let frames = alice
            .prepare_mesh_radio_frames(
                bob.peer_id(),
                &wire_bytes,
                Some(RadioTransportKind::LanMulticast),
                true,
            )
            .unwrap();
        assert!(!frames.is_empty());

        let mut ack_from_bob = None;
        for f in frames {
            if let Some(ack) = bob
                .handle_incoming_radio_frame(
                    &f,
                    RadioTransportKind::LanMulticast,
                    "192.168.1.10".into(),
                    -55,
                )
                .await
                .unwrap()
            {
                ack_from_bob = Some(ack);
            }
        }
        let ack_bytes = ack_from_bob.expect("Bob must ACK authentic E2EE mesh payload");
        alice
            .handle_incoming_radio_frame(
                &ack_bytes,
                RadioTransportKind::LanMulticast,
                "192.168.1.42".into(),
                -55,
            )
            .await
            .unwrap();

        // DTN queue for Bob must now be permanently empty (deleted from RAM and SQLite)
        assert!(alice.mesh_radio_router().drain_dtn(&bob.peer_id().0).is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn call_unavailable_logs_and_emits_explicit_event_and_sla_differs() {
        let (alice, _dir_a) = core_with_contacts().await;
        let (bob, _dir_b) = core_with_contacts().await;
        alice.add_contact(bob.public_bundle()).unwrap();

        // Separate retry SLAs: Invite vs Answer vs ICE vs Hangup
        let invite_delays = ADACore::call_signal_retry_delays_ms("call invite", 8);
        let ice_delays = ADACore::call_signal_retry_delays_ms("ice candidate", 2);
        let hangup_delays = ADACore::call_signal_retry_delays_ms("call hangup", 3);
        assert_eq!(invite_delays.len(), 7);
        assert_eq!(ice_delays, vec![400]);
        assert_eq!(hangup_delays, vec![250, 500]);

        // In relay_only without a live bridge listener, calling Bob must emit CallUnavailable and log "unavailable"
        alice.set_relay_only(true);
        let err = alice
            .call_audio(bob.peer_id().clone(), "v=0\r\n".into())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("unavailable"));

        let mut saw_unavailable = false;
        for _ in 0..8 {
            match alice.poll_event(50).await {
                Some(ADAEvent::CallUnavailable { peer, reason, .. }) if peer == *bob.peer_id() => {
                    assert_eq!(reason, "live_bridge_required");
                    saw_unavailable = true;
                    break;
                }
                Some(_) => continue,
                None => break,
            }
        }
        assert!(saw_unavailable, "expected explicit ADAEvent::CallUnavailable");

        let log_json = alice.get_call_history_json(10).await;
        assert!(
            log_json.contains("\"unavailable\""),
            "call_log must persist unavailable reason: {log_json}"
        );
    }
}

impl ADACore {
    /// Send an ICE restart offer to the peer (called by the original offerer when
    /// ICE fails). The peer will respond with a CallEvent::Answer (same call_id).
    pub async fn send_ice_restart_offer(&self, call_id: CallId, peer: PeerId, offer_sdp: String) {
        if self.ensure_realtime_capable().await.is_err() {
            tracing::warn!("ice restart offer suppressed: realtime route unavailable");
            return;
        }
        self.record_local_sdp_ice_creds(&peer, &offer_sdp);
        let kind = MessageKind::Call(crate::messaging::types::CallEvent::IceRestartOffer {
            call_id,
            offer_sdp: offer_sdp.clone(),
        });
        let msg = Message::new(self.identity.peer_id.clone(), Some(peer.clone()), kind);
        let (peer_id, wire_bytes, _) = match self.prepare_message(msg).await {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("ice restart offer prepare failed: {}", e);
                return;
            }
        };
        let _ = self
            .send_live_call_signal(&peer_id, call_id, wire_bytes, "ice restart offer", 4, false)
            .await;
    }

    /// Send an ICE restart answer (called by the answerer in response to IceRestartOffer).
    /// Reuses CallEvent::Answer so the caller’s existing answer handler updates remote SDP.
    pub async fn send_ice_restart_answer(&self, call_id: CallId, peer: PeerId, answer_sdp: String) {
        if let Err(err) = self.send_call_answer(peer, call_id, answer_sdp).await {
            tracing::warn!("ice restart answer send failed: {}", err);
        }
    }
}
