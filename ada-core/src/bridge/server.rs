use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, State,
    },
    http::HeaderMap,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use ed25519_dalek::{Signature, SigningKey, Verifier, VerifyingKey};
use futures::{SinkExt, StreamExt};
use tokio::sync::{mpsc, Mutex};
use zeroize::Zeroizing;

use crate::{
    bridge::{
        mailbox::{
            http_ack_challenge, http_pull_challenge, http_push_challenge, register_challenge,
            sign_bridge_identity_proof, BridgeAuth, BridgeEnvelope, BridgeFrame,
            BridgePushDisposition, HttpAckRequest, HttpAckResponse, HttpPullRequest,
            HttpPullResponse, HttpPushRequest, HttpPushResponse, BRIDGE_AUTH_MAX_SKEW_MS,
        },
        manifest::SignedBridgeManifest,
    },
    error::{ADAError, Result},
};

pub const MAX_WIRE_BYTES: usize = 4 * 1024 * 1024;
pub const DEFAULT_MAILBOX_TTL_SECS: u64 = 48 * 3600;
pub const DEFAULT_MAX_TOTAL_QUEUED: usize = 8192;
const LIVE_PEER_CHANNEL_CAPACITY: usize = 256;
const MAX_ACK_IDS_PER_REQUEST: usize = 256;

const RATE_LIMIT_IDLE_TTL_MS: u64 = 15 * 60 * 1000;
const MAILBOX_IP_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 60.0,
    refill_tokens_per_sec: 10.0,
};
const MAILBOX_PEER_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 30.0,
    refill_tokens_per_sec: 5.0,
};
const WS_UPGRADE_IP_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 20.0,
    refill_tokens_per_sec: 2.0,
};
const WS_REGISTER_IP_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 12.0,
    refill_tokens_per_sec: 1.0,
};
const WS_REGISTER_PEER_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 12.0,
    refill_tokens_per_sec: 1.0,
};
const WS_PUSH_PEER_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 30.0,
    refill_tokens_per_sec: 5.0,
};
const WS_ACK_PEER_RATE_LIMIT: RateLimitSpec = RateLimitSpec {
    capacity: 60.0,
    refill_tokens_per_sec: 10.0,
};

/// Pluggable replay-nonce store so community operators running multi-instance
/// bridge clusters can share replay protection across replicas (or use sticky
/// routing on `X-Ada-Peer` with the default in-memory store).
pub trait BridgeNonceStore: Send + Sync {
    /// Returns `Ok(())` if `(peer_id, nonce)` was fresh and has now been recorded,
    /// or `Err` if it was already seen before `expires_at_ms`.
    fn check_and_record(
        &self,
        peer_id: &[u8; 32],
        nonce: &[u8; 16],
        now_ms: u64,
        expires_at_ms: u64,
    ) -> Result<()>;
}

struct InMemoryNonceStore {
    seen: std::sync::Mutex<HashMap<[u8; 32], HashMap<[u8; 16], u64>>>,
}

impl InMemoryNonceStore {
    fn new() -> Self {
        Self {
            seen: std::sync::Mutex::new(HashMap::new()),
        }
    }
}

impl BridgeNonceStore for InMemoryNonceStore {
    fn check_and_record(
        &self,
        peer_id: &[u8; 32],
        nonce: &[u8; 16],
        now_ms: u64,
        expires_at_ms: u64,
    ) -> Result<()> {
        let mut seen = self.seen.lock().unwrap_or_else(|e| e.into_inner());
        seen.retain(|_, peer_nonces| {
            peer_nonces.retain(|_, exp| *exp > now_ms);
            !peer_nonces.is_empty()
        });
        let peer_nonces = seen.entry(*peer_id).or_default();
        if peer_nonces.contains_key(nonce) {
            return Err(ADAError::Bridge("bridge auth replay detected".into()));
        }
        peer_nonces.insert(*nonce, expires_at_ms);
        Ok(())
    }
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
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

#[derive(Clone, Copy)]
struct RateLimitSpec {
    capacity: f64,
    refill_tokens_per_sec: f64,
}

#[derive(Clone, Copy)]
struct RateBucketState {
    available_tokens: f64,
    last_refill_ms: u64,
}

impl RateBucketState {
    fn new(spec: RateLimitSpec, now_ms: u64) -> Self {
        Self {
            available_tokens: spec.capacity,
            last_refill_ms: now_ms,
        }
    }

    fn allow(&mut self, spec: RateLimitSpec, now_ms: u64) -> bool {
        let elapsed_ms = now_ms.saturating_sub(self.last_refill_ms);
        let refill = (elapsed_ms as f64 / 1000.0) * spec.refill_tokens_per_sec;
        self.available_tokens = (self.available_tokens + refill).min(spec.capacity);
        self.last_refill_ms = now_ms;
        if self.available_tokens < 1.0 {
            return false;
        }
        self.available_tokens -= 1.0;
        true
    }
}

#[derive(Clone)]
pub struct BridgeServerState {
    inner: Arc<BridgeServerInner>,
}

struct BridgeServerInner {
    manifest: SignedBridgeManifest,
    signing_key: SigningKey,
    bridge_fingerprint: [u8; 32],
    ops_token: Option<Zeroizing<String>>,
    max_queue_per_peer: usize,
    max_total_queued: usize,
    mailbox_ttl_secs: u64,
    queues: Mutex<HashMap<[u8; 32], Vec<BridgeEnvelope>>>,
    /// `(session_id, bounded_sender)` so closing an old replaced socket never
    /// unregisters a newer active live session for the same peer.
    live_peers: Mutex<HashMap<[u8; 32], (u64, mpsc::Sender<BridgeFrame>)>>,
    next_session_id: AtomicU64,
    ws_register_total: AtomicU64,
    ws_register_rejected_total: AtomicU64,
    ws_push_total: AtomicU64,
    ws_ack_total: AtomicU64,
    http_push_total: AtomicU64,
    http_pull_total: AtomicU64,
    http_ack_total: AtomicU64,
    live_delivery_total: AtomicU64,
    mailbox_enqueue_total: AtomicU64,
    acked_message_total: AtomicU64,
    auth_failures_total: AtomicU64,
    rate_limited_total: AtomicU64,
    http_rate_limited_total: AtomicU64,
    ws_rate_limited_total: AtomicU64,
    expired_evicted_total: AtomicU64,
    oversize_rejected_total: AtomicU64,
    nonce_store: Arc<dyn BridgeNonceStore>,
    rate_limit_buckets: Mutex<HashMap<String, RateBucketState>>,
    /// Active Meek HTTPS-POST sessions: `session_id -> (peer_id, last_seen_ms)`.
    meek_sessions: Mutex<HashMap<String, ([u8; 32], u64)>>,
    /// Replay cache shared across all inbound DpiMorpher v2 / ada-obfs-v2 listeners.
    obfs_replay_cache: crate::network::dpi::HandshakeReplayCache,
}

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn unix_now_secs() -> u64 {
    unix_now_ms() / 1000
}

impl BridgeServerState {
    pub fn new(
        manifest: SignedBridgeManifest,
        signing_key: SigningKey,
        max_queue_per_peer: usize,
    ) -> Self {
        let bridge_fingerprint = signing_key.verifying_key().to_bytes();
        Self {
            inner: Arc::new(BridgeServerInner {
                manifest,
                signing_key,
                bridge_fingerprint,
                ops_token: None,
                max_queue_per_peer,
                max_total_queued: DEFAULT_MAX_TOTAL_QUEUED,
                mailbox_ttl_secs: DEFAULT_MAILBOX_TTL_SECS,
                queues: Mutex::new(HashMap::new()),
                live_peers: Mutex::new(HashMap::new()),
                next_session_id: AtomicU64::new(1),
                ws_register_total: AtomicU64::new(0),
                ws_register_rejected_total: AtomicU64::new(0),
                ws_push_total: AtomicU64::new(0),
                ws_ack_total: AtomicU64::new(0),
                http_push_total: AtomicU64::new(0),
                http_pull_total: AtomicU64::new(0),
                http_ack_total: AtomicU64::new(0),
                live_delivery_total: AtomicU64::new(0),
                mailbox_enqueue_total: AtomicU64::new(0),
                acked_message_total: AtomicU64::new(0),
                auth_failures_total: AtomicU64::new(0),
                rate_limited_total: AtomicU64::new(0),
                http_rate_limited_total: AtomicU64::new(0),
                ws_rate_limited_total: AtomicU64::new(0),
                expired_evicted_total: AtomicU64::new(0),
                oversize_rejected_total: AtomicU64::new(0),
                nonce_store: Arc::new(InMemoryNonceStore::new()),
                rate_limit_buckets: Mutex::new(HashMap::new()),
                meek_sessions: Mutex::new(HashMap::new()),
                obfs_replay_cache: crate::network::dpi::HandshakeReplayCache::default(),
            }),
        }
    }

    pub fn with_ops_token(self, token: impl Into<String>) -> Self {
        let token_str = token.into().trim().to_string();
        let inner = Arc::try_unwrap(self.inner).unwrap_or_else(|arc| {
            panic!(
                "with_ops_token must be called before cloning BridgeServerState (refs={})",
                Arc::strong_count(&arc)
            )
        });
        Self {
            inner: Arc::new(BridgeServerInner {
                ops_token: if token_str.is_empty() {
                    None
                } else {
                    Some(Zeroizing::new(token_str))
                },
                ..inner
            }),
        }
    }

    pub fn with_nonce_store(self, nonce_store: Arc<dyn BridgeNonceStore>) -> Self {
        let inner = Arc::try_unwrap(self.inner).unwrap_or_else(|arc| {
            panic!(
                "with_nonce_store must be called before cloning BridgeServerState (refs={})",
                Arc::strong_count(&arc)
            )
        });
        Self {
            inner: Arc::new(BridgeServerInner {
                nonce_store,
                ..inner
            }),
        }
    }

    pub fn with_max_total_queued(self, max_total_queued: usize) -> Self {
        let inner = Arc::try_unwrap(self.inner).unwrap_or_else(|arc| {
            panic!(
                "with_max_total_queued must be called before cloning BridgeServerState (refs={})",
                Arc::strong_count(&arc)
            )
        });
        Self {
            inner: Arc::new(BridgeServerInner {
                max_total_queued,
                ..inner
            }),
        }
    }

    fn sign_identity_proof(&self, auth: &BridgeAuth) -> Option<Vec<u8>> {
        sign_bridge_identity_proof(&self.inner.signing_key, auth).ok()
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route("/manifest", get(get_manifest))
            .route("/healthz", get(healthz))
            .route("/ops/status", get(ops_status))
            .route("/mailbox/push", post(http_push))
            .route("/mailbox/pull", post(http_pull))
            .route("/mailbox/ack", post(http_ack))
            .route("/meek", post(http_meek))
            .route("/ada", get(ws_upgrade))
            .with_state(self.clone())
    }

    pub async fn serve(self, listener: tokio::net::TcpListener) -> Result<()> {
        axum::serve(
            listener,
            self.router()
                .into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .map_err(|e| ADAError::Bridge(format!("bridge server: {}", e)))
    }

    /// Serve an authenticated `DpiMorpher v2` / `ada-obfs-v2` TCP listener backed
    /// by this `BridgeServerState` (X25519 FS + ChaCha20-Poly1305 AEAD + RFC 8446
    /// `<= 16_384` B TLS 1.3 record framing + active-probe replay protection).
    pub async fn serve_obfs_listener(
        self,
        listener: tokio::net::TcpListener,
        shared_secret: [u8; 32],
    ) -> Result<()> {
        if shared_secret.iter().all(|&b| b == 0) {
            return Err(ADAError::Crypto(
                "obfs/DpiMorpher v2 server refuses all-zero shared_secret".into(),
            ));
        }
        loop {
            let (tcp_stream, remote_addr) = listener
                .accept()
                .await
                .map_err(|e| ADAError::Bridge(format!("obfs accept: {}", e)))?;
            let state = self.clone();
            tokio::spawn(async move {
                handle_obfs_connection(tcp_stream, remote_addr, state, shared_secret).await;
            });
        }
    }

    fn evict_expired_locked(
        queues: &mut HashMap<[u8; 32], Vec<BridgeEnvelope>>,
        now_secs: u64,
    ) -> u64 {
        let mut evicted = 0u64;
        queues.retain(|_, queue| {
            let before = queue.len();
            queue.retain(|env| env.expires_at > now_secs);
            evicted += before.saturating_sub(queue.len()) as u64;
            !queue.is_empty()
        });
        evicted
    }

    async fn evict_expired(&self) -> u64 {
        let now_secs = unix_now_secs();
        let mut queues = self.inner.queues.lock().await;
        let evicted = Self::evict_expired_locked(&mut queues, now_secs);
        if evicted > 0 {
            self.inner
                .expired_evicted_total
                .fetch_add(evicted, Ordering::Relaxed);
        }
        evicted
    }

    async fn enqueue(&self, mut envelope: BridgeEnvelope) -> Result<u32> {
        if envelope.wire_bytes.len() > MAX_WIRE_BYTES {
            self.inner
                .oversize_rejected_total
                .fetch_add(1, Ordering::Relaxed);
            return Err(ADAError::Bridge("bridge envelope exceeds size limit".into()));
        }
        let now_ms = unix_now_ms();
        let now_secs = now_ms / 1000;
        let max_expiry = now_secs.saturating_add(self.inner.mailbox_ttl_secs);
        // Server stamps created_at_ms and strictly clamps expires_at <= now + TTL.
        envelope.created_at_ms = now_ms;
        envelope.expires_at = if envelope.expires_at == 0 {
            max_expiry
        } else {
            envelope.expires_at.min(max_expiry)
        };
        if envelope.expires_at <= now_secs {
            return Err(ADAError::Bridge("bridge envelope already expired".into()));
        }

        let mut queues = self.inner.queues.lock().await;
        let evicted = Self::evict_expired_locked(&mut queues, now_secs);
        if evicted > 0 {
            self.inner
                .expired_evicted_total
                .fetch_add(evicted, Ordering::Relaxed);
        }
        let total_queued: usize = queues.values().map(|q| q.len()).sum();
        let queue = queues.entry(envelope.recipient).or_default();
        if !queue
            .iter()
            .any(|item| item.message_id == envelope.message_id)
        {
            if queue.len() >= self.inner.max_queue_per_peer
                || total_queued >= self.inner.max_total_queued
            {
                return Err(ADAError::Bridge("mailbox quota exceeded".into()));
            }
            queue.push(envelope);
        }
        Ok(queue.len() as u32)
    }

    async fn pending(&self, peer_id: [u8; 32]) -> Vec<BridgeEnvelope> {
        let now_secs = unix_now_secs();
        let mut queues = self.inner.queues.lock().await;
        let evicted = Self::evict_expired_locked(&mut queues, now_secs);
        if evicted > 0 {
            self.inner
                .expired_evicted_total
                .fetch_add(evicted, Ordering::Relaxed);
        }
        queues.get(&peer_id).cloned().unwrap_or_default()
    }

    async fn ack(&self, peer_id: [u8; 32], message_ids: &[[u8; 16]]) -> u32 {
        let capped = &message_ids[..message_ids.len().min(MAX_ACK_IDS_PER_REQUEST)];
        let mut queues = self.inner.queues.lock().await;
        let queue = queues.entry(peer_id).or_default();
        queue.retain(|item| !capped.contains(&item.message_id));
        queue.len() as u32
    }

    async fn send_live(&self, envelope: &BridgeEnvelope) -> bool {
        let entry = self
            .inner
            .live_peers
            .lock()
            .await
            .get(&envelope.recipient)
            .cloned();
        if let Some((_session_id, tx)) = entry {
            tx.try_send(BridgeFrame::Deliver {
                envelope: envelope.clone(),
            })
            .is_ok()
        } else {
            false
        }
    }

    async fn register_live_peer(
        &self,
        peer_id: [u8; 32],
        tx: mpsc::Sender<BridgeFrame>,
    ) -> u64 {
        let session_id = self.inner.next_session_id.fetch_add(1, Ordering::Relaxed);
        self.inner
            .live_peers
            .lock()
            .await
            .insert(peer_id, (session_id, tx));
        session_id
    }

    async fn unregister_live_peer(&self, peer_id: [u8; 32], session_id: u64) {
        let mut live = self.inner.live_peers.lock().await;
        if let Some((current_session_id, _)) = live.get(&peer_id) {
            if *current_session_id == session_id {
                live.remove(&peer_id);
            }
        }
    }

    async fn ops_status_value(&self) -> serde_json::Value {
        let _ = self.evict_expired().await;
        let now_ms = unix_now_ms();
        let (active_mailbox_peers, total_queued_envelopes, max_queue_depth, oldest_mailbox_age_ms) = {
            let queues = self.inner.queues.lock().await;
            let active_mailbox_peers =
                queues.values().filter(|queue| !queue.is_empty()).count() as u64;
            let total_queued_envelopes =
                queues.values().map(|queue| queue.len() as u64).sum::<u64>();
            let max_queue_depth = queues
                .values()
                .map(|queue| queue.len() as u64)
                .max()
                .unwrap_or_default();
            let oldest_created_at = queues
                .values()
                .flat_map(|queue| queue.iter().map(|envelope| envelope.created_at_ms))
                .min();
            (
                active_mailbox_peers,
                total_queued_envelopes,
                max_queue_depth,
                oldest_created_at.map(|created_at_ms| now_ms.saturating_sub(created_at_ms)),
            )
        };
        let live_peer_count = self.inner.live_peers.lock().await.len() as u64;
        let max_queue_utilization_pct = if self.inner.max_queue_per_peer == 0 {
            0.0
        } else {
            (max_queue_depth as f64 / self.inner.max_queue_per_peer as f64) * 100.0
        };
        let push_total = self.inner.ws_push_total.load(Ordering::Relaxed)
            + self.inner.http_push_total.load(Ordering::Relaxed);
        let live_delivery_total = self.inner.live_delivery_total.load(Ordering::Relaxed);
        let mailbox_enqueue_total = self.inner.mailbox_enqueue_total.load(Ordering::Relaxed);

        serde_json::json!({
            "bridge_fingerprint": hex::encode(self.inner.bridge_fingerprint),
            "max_queue_per_peer": self.inner.max_queue_per_peer,
            "live_peer_count": live_peer_count,
            "active_mailbox_peers": active_mailbox_peers,
            "total_queued_envelopes": total_queued_envelopes,
            "max_queue_depth": max_queue_depth,
            "max_queue_utilization_pct": max_queue_utilization_pct,
            "oldest_mailbox_age_ms": oldest_mailbox_age_ms,
            "delivery": {
                "push_total": push_total,
                "live_delivery_total": live_delivery_total,
                "mailbox_enqueue_total": mailbox_enqueue_total,
                "live_delivery_rate": if push_total == 0 {
                    None::<f64>
                } else {
                    Some(live_delivery_total as f64 / push_total as f64)
                },
                "mailbox_offload_rate": if push_total == 0 {
                    None::<f64>
                } else {
                    Some(mailbox_enqueue_total as f64 / push_total as f64)
                },
                "acked_message_total": self.inner.acked_message_total.load(Ordering::Relaxed),
            },
            "counters": {
                "ws_register_total": self.inner.ws_register_total.load(Ordering::Relaxed),
                "ws_register_rejected_total": self.inner.ws_register_rejected_total.load(Ordering::Relaxed),
                "ws_push_total": self.inner.ws_push_total.load(Ordering::Relaxed),
                "ws_ack_total": self.inner.ws_ack_total.load(Ordering::Relaxed),
                "http_push_total": self.inner.http_push_total.load(Ordering::Relaxed),
                "http_pull_total": self.inner.http_pull_total.load(Ordering::Relaxed),
                "http_ack_total": self.inner.http_ack_total.load(Ordering::Relaxed),
                "auth_failures_total": self.inner.auth_failures_total.load(Ordering::Relaxed),
                "rate_limited_total": self.inner.rate_limited_total.load(Ordering::Relaxed),
                "http_rate_limited_total": self.inner.http_rate_limited_total.load(Ordering::Relaxed),
                "ws_rate_limited_total": self.inner.ws_rate_limited_total.load(Ordering::Relaxed),
            },
            "health": {
                "status": if max_queue_utilization_pct >= 95.0 || oldest_mailbox_age_ms.unwrap_or_default() >= 300_000 {
                    "degraded"
                } else {
                    "ok"
                },
                "mailbox_backlog_present": total_queued_envelopes > 0,
                "mailbox_lag_state": match oldest_mailbox_age_ms {
                    Some(age_ms) if age_ms >= 300_000 => "critical",
                    Some(age_ms) if age_ms >= 60_000 => "warning",
                    Some(_) => "ok",
                    None => "empty",
                },
            },
        })
    }
}

async fn get_manifest(State(state): State<BridgeServerState>) -> Json<SignedBridgeManifest> {
    Json(state.inner.manifest.clone())
}

async fn healthz(State(state): State<BridgeServerState>) -> Json<serde_json::Value> {
    let ops = state.ops_status_value().await;
    Json(serde_json::json!({
        "status": ops["health"]["status"],
        "mailbox_lag_state": ops["health"]["mailbox_lag_state"],
        "live_peer_count": ops["live_peer_count"],
        "total_queued_envelopes": ops["total_queued_envelopes"],
        "max_queue_utilization_pct": ops["max_queue_utilization_pct"],
        "oldest_mailbox_age_ms": ops["oldest_mailbox_age_ms"],
    }))
}

async fn ops_status(
    headers: HeaderMap,
    State(state): State<BridgeServerState>,
) -> std::result::Result<Json<serde_json::Value>, axum::http::StatusCode> {
    let Some(expected) = state.inner.ops_token.as_ref() else {
        return Err(axum::http::StatusCode::NOT_FOUND);
    };
    let provided = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or("");
    if provided.is_empty() || !constant_time_str_eq(provided, expected.as_str()) {
        return Err(axum::http::StatusCode::NOT_FOUND);
    }
    Ok(Json(state.ops_status_value().await))
}

fn ip_rate_limit_key(scope: &str, remote_addr: SocketAddr) -> String {
    format!("{}:ip:{}", scope, remote_addr.ip())
}

fn peer_rate_limit_key(scope: &str, peer_id: &[u8; 32]) -> String {
    format!("{}:peer:{}", scope, hex::encode(peer_id))
}

async fn enforce_rate_limit(
    state: &BridgeServerState,
    key: String,
    spec: RateLimitSpec,
) -> Result<()> {
    let now_ms = unix_now_ms();
    let mut buckets = state.inner.rate_limit_buckets.lock().await;
    buckets
        .retain(|_, bucket| now_ms.saturating_sub(bucket.last_refill_ms) <= RATE_LIMIT_IDLE_TTL_MS);

    let bucket = buckets
        .entry(key)
        .or_insert_with(|| RateBucketState::new(spec, now_ms));
    if bucket.allow(spec, now_ms) {
        return Ok(());
    }
    Err(ADAError::Bridge("bridge rate limit exceeded".into()))
}

async fn enforce_mailbox_rate_limits(
    state: &BridgeServerState,
    remote_addr: SocketAddr,
    peer_id: &[u8; 32],
) -> Result<()> {
    enforce_rate_limit(
        state,
        ip_rate_limit_key("mailbox", remote_addr),
        MAILBOX_IP_RATE_LIMIT,
    )
    .await?;
    enforce_rate_limit(
        state,
        peer_rate_limit_key("mailbox", peer_id),
        MAILBOX_PEER_RATE_LIMIT,
    )
    .await
}

async fn enforce_ws_register_rate_limits(
    state: &BridgeServerState,
    remote_addr: SocketAddr,
    peer_id: &[u8; 32],
) -> Result<()> {
    enforce_rate_limit(
        state,
        ip_rate_limit_key("ws-register", remote_addr),
        WS_REGISTER_IP_RATE_LIMIT,
    )
    .await?;
    enforce_rate_limit(
        state,
        peer_rate_limit_key("ws-register", peer_id),
        WS_REGISTER_PEER_RATE_LIMIT,
    )
    .await
}

fn record_http_rate_limit(state: &BridgeServerState) {
    state
        .inner
        .rate_limited_total
        .fetch_add(1, Ordering::Relaxed);
    state
        .inner
        .http_rate_limited_total
        .fetch_add(1, Ordering::Relaxed);
}

fn record_ws_rate_limit(state: &BridgeServerState) {
    state
        .inner
        .rate_limited_total
        .fetch_add(1, Ordering::Relaxed);
    state
        .inner
        .ws_rate_limited_total
        .fetch_add(1, Ordering::Relaxed);
}

async fn http_push(
    ConnectInfo(remote_addr): ConnectInfo<SocketAddr>,
    State(state): State<BridgeServerState>,
    Json(request): Json<HttpPushRequest>,
) -> std::result::Result<Json<HttpPushResponse>, axum::http::StatusCode> {
    state.inner.http_push_total.fetch_add(1, Ordering::Relaxed);
    enforce_mailbox_rate_limits(&state, remote_addr, &request.sender)
        .await
        .map_err(|_| {
            record_http_rate_limit(&state);
            axum::http::StatusCode::TOO_MANY_REQUESTS
        })?;
    // Step 1.3: Verify authenticated sender matches envelope.sender (prevents sender spoofing).
    if request.envelope.sender != request.sender {
        state
            .inner
            .auth_failures_total
            .fetch_add(1, Ordering::Relaxed);
        return Err(axum::http::StatusCode::UNAUTHORIZED);
    }
    let verify_result = verify_peer_signature_with_auth(
        &state,
        &request.sender,
        &http_push_challenge(&request.envelope, &request.auth)
            .map_err(|_| axum::http::StatusCode::BAD_REQUEST)?,
        &request.signature,
        &request.auth,
    )
    .await;
    verify_result.map_err(|_| {
        state
            .inner
            .auth_failures_total
            .fetch_add(1, Ordering::Relaxed);
        axum::http::StatusCode::UNAUTHORIZED
    })?;

    let queue_depth = state
        .enqueue(request.envelope.clone())
        .await
        .map_err(|err| match err {
            ADAError::Bridge(ref msg) if msg.contains("size limit") => {
                axum::http::StatusCode::PAYLOAD_TOO_LARGE
            }
            ADAError::Bridge(ref msg) if msg.contains("expired") => {
                axum::http::StatusCode::BAD_REQUEST
            }
            _ => axum::http::StatusCode::TOO_MANY_REQUESTS,
        })?;
    let live = state.send_live(&request.envelope).await;
    if live {
        state
            .inner
            .live_delivery_total
            .fetch_add(1, Ordering::Relaxed);
    } else {
        state
            .inner
            .mailbox_enqueue_total
            .fetch_add(1, Ordering::Relaxed);
    }
    Ok(Json(HttpPushResponse {
        disposition: if live {
            BridgePushDisposition::LiveBridge
        } else {
            BridgePushDisposition::MailboxQueued
        },
        queue_depth,
        bridge_fingerprint: Some(state.inner.bridge_fingerprint),
        bridge_signature: state.sign_identity_proof(&request.auth),
    }))
}

async fn http_pull(
    ConnectInfo(remote_addr): ConnectInfo<SocketAddr>,
    State(state): State<BridgeServerState>,
    Json(request): Json<HttpPullRequest>,
) -> std::result::Result<Json<HttpPullResponse>, axum::http::StatusCode> {
    state.inner.http_pull_total.fetch_add(1, Ordering::Relaxed);
    enforce_mailbox_rate_limits(&state, remote_addr, &request.peer_id)
        .await
        .map_err(|_| {
            record_http_rate_limit(&state);
            axum::http::StatusCode::TOO_MANY_REQUESTS
        })?;
    let verify_result = verify_peer_signature_with_auth(
        &state,
        &request.peer_id,
        &http_pull_challenge(&request.peer_id, &request.auth)
            .map_err(|_| axum::http::StatusCode::BAD_REQUEST)?,
        &request.signature,
        &request.auth,
    )
    .await;
    verify_result.map_err(|_| {
        state
            .inner
            .auth_failures_total
            .fetch_add(1, Ordering::Relaxed);
        axum::http::StatusCode::UNAUTHORIZED
    })?;
    Ok(Json(HttpPullResponse {
        envelopes: state.pending(request.peer_id).await,
        bridge_fingerprint: Some(state.inner.bridge_fingerprint),
        bridge_signature: state.sign_identity_proof(&request.auth),
    }))
}

async fn http_ack(
    ConnectInfo(remote_addr): ConnectInfo<SocketAddr>,
    State(state): State<BridgeServerState>,
    Json(request): Json<HttpAckRequest>,
) -> std::result::Result<Json<HttpAckResponse>, axum::http::StatusCode> {
    state.inner.http_ack_total.fetch_add(1, Ordering::Relaxed);
    enforce_mailbox_rate_limits(&state, remote_addr, &request.peer_id)
        .await
        .map_err(|_| {
            record_http_rate_limit(&state);
            axum::http::StatusCode::TOO_MANY_REQUESTS
        })?;
    let verify_result = verify_peer_signature_with_auth(
        &state,
        &request.peer_id,
        &http_ack_challenge(&request.peer_id, &request.message_ids, &request.auth)
            .map_err(|_| axum::http::StatusCode::BAD_REQUEST)?,
        &request.signature,
        &request.auth,
    )
    .await;
    verify_result.map_err(|_| {
        state
            .inner
            .auth_failures_total
            .fetch_add(1, Ordering::Relaxed);
        axum::http::StatusCode::UNAUTHORIZED
    })?;

    let remaining = state.ack(request.peer_id, &request.message_ids).await;
    state
        .inner
        .acked_message_total
        .fetch_add(request.message_ids.len() as u64, Ordering::Relaxed);
    Ok(Json(HttpAckResponse {
        remaining,
        bridge_fingerprint: Some(state.inner.bridge_fingerprint),
        bridge_signature: state.sign_identity_proof(&request.auth),
    }))
}

async fn ws_upgrade(
    ws: WebSocketUpgrade,
    ConnectInfo(remote_addr): ConnectInfo<SocketAddr>,
    State(state): State<BridgeServerState>,
) -> std::result::Result<impl IntoResponse, axum::http::StatusCode> {
    enforce_rate_limit(
        &state,
        ip_rate_limit_key("ws-upgrade", remote_addr),
        WS_UPGRADE_IP_RATE_LIMIT,
    )
    .await
    .map_err(|_| {
        record_ws_rate_limit(&state);
        axum::http::StatusCode::TOO_MANY_REQUESTS
    })?;
    Ok(ws
        .max_message_size(MAX_WIRE_BYTES + 65_536)
        .max_frame_size(MAX_WIRE_BYTES + 65_536)
        .on_upgrade(move |socket| handle_ws(socket, state, remote_addr)))
}

async fn handle_ws(socket: WebSocket, state: BridgeServerState, remote_addr: SocketAddr) {
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::channel::<BridgeFrame>(LIVE_PEER_CHANNEL_CAPACITY);

    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            let bytes = match bincode::serialize(&frame) {
                Ok(bytes) => bytes,
                Err(_) => break,
            };
            if sink.send(Message::Binary(bytes)).await.is_err() {
                break;
            }
        }
    });

    let mut registered_peer: Option<[u8; 32]> = None;
    let mut live_session_id: Option<u64> = None;

    while let Some(message) = stream.next().await {
        let Ok(message) = message else {
            break;
        };
        let Message::Binary(bytes) = message else {
            continue;
        };
        if bytes.len() > MAX_WIRE_BYTES + 65_536 {
            let _ = tx.try_send(BridgeFrame::Error {
                message: "bridge frame exceeds size limit".into(),
            });
            continue;
        }
        let Ok(frame) = bincode::deserialize::<BridgeFrame>(&bytes) else {
            continue;
        };

        match frame {
            BridgeFrame::Register {
                peer_id,
                signature,
                listen_for_mailbox: listen,
                auth,
            } => {
                state
                    .inner
                    .ws_register_total
                    .fetch_add(1, Ordering::Relaxed);
                if enforce_ws_register_rate_limits(&state, remote_addr, &peer_id)
                    .await
                    .is_err()
                {
                    state
                        .inner
                        .ws_register_rejected_total
                        .fetch_add(1, Ordering::Relaxed);
                    record_ws_rate_limit(&state);
                    let _ = tx.try_send(BridgeFrame::Error {
                        message: "rate limit exceeded".into(),
                    });
                    break;
                }
                let register_payload = match register_challenge(&peer_id, &auth) {
                    Ok(payload) => payload,
                    Err(_) => {
                        state
                            .inner
                            .ws_register_rejected_total
                            .fetch_add(1, Ordering::Relaxed);
                        state
                            .inner
                            .auth_failures_total
                            .fetch_add(1, Ordering::Relaxed);
                        let _ = tx.try_send(BridgeFrame::Error {
                            message: "unauthorized register".into(),
                        });
                        break;
                    }
                };
                if verify_peer_signature_with_auth(
                    &state,
                    &peer_id,
                    &register_payload,
                    &signature,
                    &auth,
                )
                .await
                .is_err()
                {
                    state
                        .inner
                        .ws_register_rejected_total
                        .fetch_add(1, Ordering::Relaxed);
                    state
                        .inner
                        .auth_failures_total
                        .fetch_add(1, Ordering::Relaxed);
                    let _ = tx.try_send(BridgeFrame::Error {
                        message: "unauthorized register".into(),
                    });
                    break;
                }

                registered_peer = Some(peer_id);
                if listen {
                    live_session_id = Some(state.register_live_peer(peer_id, tx.clone()).await);
                }
                let pending_now = state.pending(peer_id).await;
                let _ = tx.try_send(BridgeFrame::RegisterOk {
                    bridge_fingerprint: state.inner.bridge_fingerprint,
                    queued_count: pending_now.len() as u32,
                    bridge_signature: state.sign_identity_proof(&auth),
                });
                if listen {
                    for envelope in pending_now {
                        if tx.try_send(BridgeFrame::Deliver { envelope }).is_err() {
                            break;
                        }
                    }
                }
            }
            BridgeFrame::Push { envelope } => {
                let Some(peer_id) = registered_peer else {
                    break;
                };
                state.inner.ws_push_total.fetch_add(1, Ordering::Relaxed);
                if enforce_rate_limit(
                    &state,
                    peer_rate_limit_key("ws-push", &peer_id),
                    WS_PUSH_PEER_RATE_LIMIT,
                )
                .await
                .is_err()
                {
                    record_ws_rate_limit(&state);
                    let _ = tx.try_send(BridgeFrame::Error {
                        message: "rate limit exceeded".into(),
                    });
                    continue;
                }
                if envelope.sender != peer_id {
                    let _ = tx.try_send(BridgeFrame::Error {
                        message: "sender mismatch".into(),
                    });
                    continue;
                }

                let queue_depth = match state.enqueue(envelope.clone()).await {
                    Ok(depth) => depth,
                    Err(e) => {
                        let _ = tx.try_send(BridgeFrame::Error {
                            message: e.to_string(),
                        });
                        continue;
                    }
                };
                let live = state.send_live(&envelope).await;
                if live {
                    state
                        .inner
                        .live_delivery_total
                        .fetch_add(1, Ordering::Relaxed);
                } else {
                    state
                        .inner
                        .mailbox_enqueue_total
                        .fetch_add(1, Ordering::Relaxed);
                }
                let _ = tx.try_send(BridgeFrame::PushAck {
                    disposition: if live {
                        BridgePushDisposition::LiveBridge
                    } else {
                        BridgePushDisposition::MailboxQueued
                    },
                    queue_depth,
                });
            }
            BridgeFrame::Ack { message_ids } => {
                let Some(peer_id) = registered_peer else {
                    break;
                };
                state.inner.ws_ack_total.fetch_add(1, Ordering::Relaxed);
                if enforce_rate_limit(
                    &state,
                    peer_rate_limit_key("ws-ack", &peer_id),
                    WS_ACK_PEER_RATE_LIMIT,
                )
                .await
                .is_err()
                {
                    record_ws_rate_limit(&state);
                    let _ = tx.try_send(BridgeFrame::Error {
                        message: "rate limit exceeded".into(),
                    });
                    continue;
                }
                let ack_count = message_ids.len().min(MAX_ACK_IDS_PER_REQUEST) as u64;
                state
                    .inner
                    .acked_message_total
                    .fetch_add(ack_count, Ordering::Relaxed);
                let _ = state.ack(peer_id, &message_ids).await;
            }
            BridgeFrame::Ping => {
                let _ = tx.try_send(BridgeFrame::Pong);
            }
            BridgeFrame::Pong
            | BridgeFrame::RegisterOk { .. }
            | BridgeFrame::PushAck { .. }
            | BridgeFrame::Deliver { .. }
            | BridgeFrame::Error { .. } => {}
        }
    }

    if let (Some(peer_id), Some(session_id)) = (registered_peer, live_session_id) {
        state.unregister_live_peer(peer_id, session_id).await;
    }
    writer.abort();
}

fn verify_peer_signature(peer_id: &[u8; 32], payload: &[u8], signature: &[u8]) -> Result<()> {
    let key = VerifyingKey::from_bytes(peer_id).map_err(|_| ADAError::InvalidSignature)?;
    let sig: [u8; 64] = signature
        .try_into()
        .map_err(|_| ADAError::InvalidSignature)?;
    key.verify(payload, &Signature::from_bytes(&sig))
        .map_err(|_| ADAError::InvalidSignature)
}

fn verify_auth_timestamp(auth: &BridgeAuth) -> Result<()> {
    let now_ms = unix_now_ms();
    if now_ms.abs_diff(auth.timestamp_ms) > BRIDGE_AUTH_MAX_SKEW_MS {
        return Err(ADAError::Bridge(
            "bridge auth timestamp outside freshness window".into(),
        ));
    }
    Ok(())
}

async fn remember_auth_nonce(
    state: &BridgeServerState,
    peer_id: &[u8; 32],
    auth: &BridgeAuth,
) -> Result<()> {
    let now_ms = unix_now_ms();
    state.inner.nonce_store.check_and_record(
        peer_id,
        &auth.nonce,
        now_ms,
        auth.timestamp_ms.saturating_add(BRIDGE_AUTH_MAX_SKEW_MS),
    )
}

async fn verify_peer_signature_with_auth(
    state: &BridgeServerState,
    peer_id: &[u8; 32],
    payload: &[u8],
    signature: &[u8],
    auth: &BridgeAuth,
) -> Result<()> {
    verify_auth_timestamp(auth)?;
    verify_peer_signature(peer_id, payload, signature)?;
    remember_auth_nonce(state, peer_id, auth).await
}

const MEEK_SESSION_IDLE_TTL_MS: u64 = 15 * 60 * 1000;

async fn http_meek(
    ConnectInfo(remote_addr): ConnectInfo<SocketAddr>,
    State(state): State<BridgeServerState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> std::result::Result<(axum::http::StatusCode, Vec<u8>), axum::http::StatusCode> {
    if body.len() > MAX_WIRE_BYTES + 65_536 {
        return Err(axum::http::StatusCode::PAYLOAD_TOO_LARGE);
    }
    enforce_rate_limit(
        &state,
        ip_rate_limit_key("meek", remote_addr),
        MAILBOX_IP_RATE_LIMIT,
    )
    .await
    .map_err(|_| {
        record_http_rate_limit(&state);
        axum::http::StatusCode::TOO_MANY_REQUESTS
    })?;

    let session_id = headers
        .get("X-Session-Id")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| s.len() >= 16 && s.len() <= 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
        .ok_or(axum::http::StatusCode::BAD_REQUEST)?
        .to_ascii_lowercase();

    let now_ms = unix_now_ms();
    // Prune stale Meek sessions opportunistically.
    {
        let mut sessions = state.inner.meek_sessions.lock().await;
        sessions.retain(|_, (_, last_seen)| now_ms.saturating_sub(*last_seen) <= MEEK_SESSION_IDLE_TTL_MS);
    }

    // Empty body = poll next queued envelope for an authenticated session (or 204).
    if body.is_empty() {
        let maybe_peer = {
            let mut sessions = state.inner.meek_sessions.lock().await;
            sessions.get_mut(&session_id).map(|(pid, seen)| {
                *seen = now_ms;
                *pid
            })
        };
        let Some(peer_id) = maybe_peer else {
            return Ok((axum::http::StatusCode::NO_CONTENT, Vec::new()));
        };
        let pending = state.pending(peer_id).await;
        if let Some(envelope) = pending.into_iter().next() {
            let encoded = bincode::serialize(&BridgeFrame::Deliver { envelope })
                .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)?;
            return Ok((axum::http::StatusCode::OK, encoded));
        }
        return Ok((axum::http::StatusCode::NO_CONTENT, Vec::new()));
    }

    let frame: BridgeFrame =
        bincode::deserialize(&body).map_err(|_| axum::http::StatusCode::BAD_REQUEST)?;

    let response_frame = match frame {
        BridgeFrame::Register {
            peer_id,
            signature,
            auth,
            ..
        } => {
            state.inner.ws_register_total.fetch_add(1, Ordering::Relaxed);
            if enforce_ws_register_rate_limits(&state, remote_addr, &peer_id)
                .await
                .is_err()
            {
                state
                    .inner
                    .ws_register_rejected_total
                    .fetch_add(1, Ordering::Relaxed);
                record_http_rate_limit(&state);
                return Err(axum::http::StatusCode::TOO_MANY_REQUESTS);
            }
            let payload = register_challenge(&peer_id, &auth)
                .map_err(|_| axum::http::StatusCode::BAD_REQUEST)?;
            if verify_peer_signature_with_auth(&state, &peer_id, &payload, &signature, &auth)
                .await
                .is_err()
            {
                state
                    .inner
                    .ws_register_rejected_total
                    .fetch_add(1, Ordering::Relaxed);
                state.inner.auth_failures_total.fetch_add(1, Ordering::Relaxed);
                return Err(axum::http::StatusCode::UNAUTHORIZED);
            }
            state
                .inner
                .meek_sessions
                .lock()
                .await
                .insert(session_id, (peer_id, now_ms));
            let pending_count = state.pending(peer_id).await.len() as u32;
            BridgeFrame::RegisterOk {
                bridge_fingerprint: state.inner.bridge_fingerprint,
                queued_count: pending_count,
                bridge_signature: state.sign_identity_proof(&auth),
            }
        }
        BridgeFrame::Push { envelope } => {
            let peer_id = {
                let mut sessions = state.inner.meek_sessions.lock().await;
                sessions
                    .get_mut(&session_id)
                    .map(|(pid, seen)| {
                        *seen = now_ms;
                        *pid
                    })
                    .ok_or(axum::http::StatusCode::UNAUTHORIZED)?
            };
            if envelope.sender != peer_id {
                state.inner.auth_failures_total.fetch_add(1, Ordering::Relaxed);
                return Err(axum::http::StatusCode::UNAUTHORIZED);
            }
            let queue_depth = state
                .enqueue(envelope.clone())
                .await
                .map_err(|_| axum::http::StatusCode::TOO_MANY_REQUESTS)?;
            let live = state.send_live(&envelope).await;
            BridgeFrame::PushAck {
                disposition: if live {
                    BridgePushDisposition::LiveBridge
                } else {
                    BridgePushDisposition::MailboxQueued
                },
                queue_depth,
            }
        }
        BridgeFrame::Ack { message_ids } => {
            let peer_id = {
                let mut sessions = state.inner.meek_sessions.lock().await;
                sessions
                    .get_mut(&session_id)
                    .map(|(pid, seen)| {
                        *seen = now_ms;
                        *pid
                    })
                    .ok_or(axum::http::StatusCode::UNAUTHORIZED)?
            };
            let _ = state.ack(peer_id, &message_ids).await;
            BridgeFrame::Pong
        }
        BridgeFrame::Ping => BridgeFrame::Pong,
        _ => return Err(axum::http::StatusCode::BAD_REQUEST),
    };

    let encoded = bincode::serialize(&response_frame)
        .map_err(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok((axum::http::StatusCode::OK, encoded))
}

async fn handle_obfs_connection(
    tcp_stream: tokio::net::TcpStream,
    remote_addr: SocketAddr,
    state: BridgeServerState,
    shared_secret: [u8; 32],
) {
    if enforce_rate_limit(
        &state,
        ip_rate_limit_key("ws-upgrade", remote_addr),
        WS_UPGRADE_IP_RATE_LIMIT,
    )
    .await
    .is_err()
    {
        record_ws_rate_limit(&state);
        return;
    }

    let Ok(mut stream) = crate::bridge::obfs4::ObfsStream::accept_server_with_replay_cache(
        tcp_stream,
        &shared_secret,
        &state.inner.obfs_replay_cache,
        crate::network::dpi::TimingProfile::BurstSafe,
    )
    .await
    else {
        // Active probe / wrong PSK / replay / stale timestamp -> silently close socket.
        return;
    };

    let (tx, mut rx) = mpsc::channel::<BridgeFrame>(LIVE_PEER_CHANNEL_CAPACITY);
    let mut registered_peer: Option<[u8; 32]> = None;
    let mut live_session_id: Option<u64> = None;

    loop {
        tokio::select! {
            outbound = rx.recv() => {
                let Some(frame) = outbound else { break; };
                let Ok(bytes) = bincode::serialize(&frame) else { break; };
                if stream.send(&bytes).await.is_err() {
                    break;
                }
            }
            inbound = stream.recv() => {
                let Ok(bytes) = inbound else { break; };
                let Ok(frame) = bincode::deserialize::<BridgeFrame>(&bytes) else { continue; };
                match frame {
                    BridgeFrame::Register { peer_id, signature, listen_for_mailbox, auth } => {
                        state.inner.ws_register_total.fetch_add(1, Ordering::Relaxed);
                        if enforce_ws_register_rate_limits(&state, remote_addr, &peer_id).await.is_err() {
                            state.inner.ws_register_rejected_total.fetch_add(1, Ordering::Relaxed);
                            record_ws_rate_limit(&state);
                            let _ = tx.try_send(BridgeFrame::Error { message: "rate limit exceeded".into() });
                            break;
                        }
                        let Ok(payload) = register_challenge(&peer_id, &auth) else { break; };
                        if verify_peer_signature_with_auth(&state, &peer_id, &payload, &signature, &auth).await.is_err() {
                            state.inner.ws_register_rejected_total.fetch_add(1, Ordering::Relaxed);
                            state.inner.auth_failures_total.fetch_add(1, Ordering::Relaxed);
                            let _ = tx.try_send(BridgeFrame::Error { message: "unauthorized register".into() });
                            break;
                        }
                        registered_peer = Some(peer_id);
                        if listen_for_mailbox {
                            live_session_id = Some(state.register_live_peer(peer_id, tx.clone()).await);
                        }
                        let pending_now = state.pending(peer_id).await;
                        let reg_ok = BridgeFrame::RegisterOk {
                            bridge_fingerprint: state.inner.bridge_fingerprint,
                            queued_count: pending_now.len() as u32,
                            bridge_signature: state.sign_identity_proof(&auth),
                        };
                        if let Ok(encoded) = bincode::serialize(&reg_ok) {
                            if stream.send(&encoded).await.is_err() {
                                break;
                            }
                        }
                        if listen_for_mailbox {
                            for envelope in pending_now {
                                if tx.try_send(BridgeFrame::Deliver { envelope }).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    BridgeFrame::Push { envelope } => {
                        let Some(peer_id) = registered_peer else { break; };
                        state.inner.ws_push_total.fetch_add(1, Ordering::Relaxed);
                        if enforce_rate_limit(&state, peer_rate_limit_key("ws-push", &peer_id), WS_PUSH_PEER_RATE_LIMIT).await.is_err() {
                            record_ws_rate_limit(&state);
                            let _ = tx.try_send(BridgeFrame::Error { message: "rate limit exceeded".into() });
                            continue;
                        }
                        if envelope.sender != peer_id {
                            let _ = tx.try_send(BridgeFrame::Error { message: "sender mismatch".into() });
                            continue;
                        }
                        let resp = match state.enqueue(envelope.clone()).await {
                            Ok(queue_depth) => {
                                let live = state.send_live(&envelope).await;
                                BridgeFrame::PushAck {
                                    disposition: if live { BridgePushDisposition::LiveBridge } else { BridgePushDisposition::MailboxQueued },
                                    queue_depth,
                                }
                            }
                            Err(e) => BridgeFrame::Error { message: e.to_string() },
                        };
                        if let Ok(encoded) = bincode::serialize(&resp) {
                            if stream.send(&encoded).await.is_err() {
                                break;
                            }
                        }
                    }
                    BridgeFrame::Ack { message_ids } => {
                        let Some(peer_id) = registered_peer else { break; };
                        state.inner.ws_ack_total.fetch_add(1, Ordering::Relaxed);
                        let _ = state.ack(peer_id, &message_ids).await;
                    }
                    BridgeFrame::Ping => {
                        if let Ok(encoded) = bincode::serialize(&BridgeFrame::Pong) {
                            let _ = stream.send(&encoded).await;
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if let (Some(peer_id), Some(session_id)) = (registered_peer, live_session_id) {
        state.unregister_live_peer(peer_id, session_id).await;
    }
}

pub fn default_bind_addr() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 8787))
}

#[cfg(test)]
mod tests {
    use super::*;

    use ed25519_dalek::{Signer, SigningKey};

    use crate::bridge::{
        mailbox::{fresh_bridge_auth, register_challenge, BridgeAuth, BridgeDeliveryLane},
        manifest::BridgeManifestPayload,
    };

    fn sample_state() -> BridgeServerState {
        let signing_key = SigningKey::from_bytes(&[3u8; 32]);
        let manifest = BridgeManifestPayload {
            version: 1,
            issued_at_ms: 1,
            ttl_secs: 600,
            max_attachment_bytes: Some(8_192),
            supports_realtime_calls: false,
            bridges: Vec::new(),
        }
        .to_signed(&signing_key)
        .expect("manifest should sign");

        BridgeServerState::new(manifest, signing_key, 8)
    }

    fn sample_envelope(message_id: [u8; 16], recipient: [u8; 32]) -> BridgeEnvelope {
        let now_ms = unix_now_ms();
        let now_secs = now_ms / 1000;
        BridgeEnvelope {
            message_id,
            sender: [1u8; 32],
            recipient,
            lane: BridgeDeliveryLane::TextDm,
            wire_bytes: vec![1, 2, 3],
            created_at_ms: now_ms,
            expires_at: now_secs + 600,
        }
    }

    #[tokio::test]
    async fn enqueue_deduplicates_and_ack_removes_messages() {
        let state = sample_state();
        let peer_id = [9u8; 32];
        let envelope = sample_envelope([7u8; 16], peer_id);

        let depth = state
            .enqueue(envelope.clone())
            .await
            .expect("first enqueue should succeed");
        let duplicate_depth = state
            .enqueue(envelope.clone())
            .await
            .expect("duplicate enqueue should be ignored");
        let pending = state.pending(peer_id).await;
        let remaining = state.ack(peer_id, &[envelope.message_id]).await;

        assert_eq!(depth, 1);
        assert_eq!(duplicate_depth, 1);
        assert_eq!(pending.len(), 1);
        assert_eq!(remaining, 0);
        assert!(state.pending(peer_id).await.is_empty());
    }

    #[tokio::test]
    async fn send_live_delivers_to_registered_peer() {
        let state = sample_state();
        let recipient = [5u8; 32];
        let envelope = sample_envelope([8u8; 16], recipient);
        let (tx, mut rx) = mpsc::channel(16);

        let sid = state.register_live_peer(recipient, tx).await;
        let delivered = state.send_live(&envelope).await;
        let frame = rx.recv().await.expect("live peer should receive delivery");

        assert!(delivered);
        match frame {
            BridgeFrame::Deliver {
                envelope: delivered,
            } => {
                assert_eq!(delivered.message_id, envelope.message_id);
                assert_eq!(delivered.recipient, envelope.recipient);
            }
            other => panic!("unexpected frame: {:?}", other),
        }

        // Replacing session: old session unregister must NOT remove the new live session!
        let (tx2, mut rx2) = mpsc::channel(16);
        let sid2 = state.register_live_peer(recipient, tx2).await;
        state.unregister_live_peer(recipient, sid).await;
        assert!(state.send_live(&envelope).await, "new session must stay registered");
        assert!(rx2.recv().await.is_some());
        state.unregister_live_peer(recipient, sid2).await;
    }

    #[tokio::test]
    async fn ops_status_reports_queue_health_and_counters() {
        let state = sample_state();
        let recipient = [4u8; 32];
        let envelope = sample_envelope([2u8; 16], recipient);
        let (tx, _rx) = mpsc::channel(16);

        state
            .enqueue(envelope)
            .await
            .expect("enqueue should succeed");
        let sid = state.register_live_peer(recipient, tx).await;
        state
            .inner
            .ws_register_total
            .fetch_add(1, Ordering::Relaxed);
        state
            .inner
            .live_delivery_total
            .fetch_add(1, Ordering::Relaxed);
        state
            .inner
            .mailbox_enqueue_total
            .fetch_add(1, Ordering::Relaxed);
        state
            .inner
            .rate_limited_total
            .fetch_add(2, Ordering::Relaxed);
        state
            .inner
            .http_rate_limited_total
            .fetch_add(1, Ordering::Relaxed);
        state
            .inner
            .ws_rate_limited_total
            .fetch_add(1, Ordering::Relaxed);

        let ops = state.ops_status_value().await;

        assert_eq!(ops["live_peer_count"].as_u64(), Some(1));
        assert_eq!(ops["total_queued_envelopes"].as_u64(), Some(1));
        assert_eq!(ops["max_queue_depth"].as_u64(), Some(1));
        assert_eq!(ops["delivery"]["mailbox_enqueue_total"].as_u64(), Some(1));
        assert_eq!(ops["delivery"]["live_delivery_total"].as_u64(), Some(1));
        assert_eq!(ops["counters"]["ws_register_total"].as_u64(), Some(1));
        assert_eq!(ops["counters"]["rate_limited_total"].as_u64(), Some(2));
        assert_eq!(ops["counters"]["http_rate_limited_total"].as_u64(), Some(1));
        assert_eq!(ops["counters"]["ws_rate_limited_total"].as_u64(), Some(1));
        assert_eq!(ops["health"]["status"].as_str(), Some("ok"));

        state.unregister_live_peer(recipient, sid).await;
    }

    #[tokio::test]
    async fn ops_status_requires_bearer_token_and_http_push_blocks_sender_spoof() {
        let state = sample_state().with_ops_token("super-secret-ops");
        let mut headers = HeaderMap::new();
        assert_eq!(
            ops_status(headers.clone(), State(state.clone())).await.unwrap_err(),
            axum::http::StatusCode::NOT_FOUND
        );
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer wrong-token"),
        );
        assert_eq!(
            ops_status(headers.clone(), State(state.clone())).await.unwrap_err(),
            axum::http::StatusCode::NOT_FOUND
        );
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_static("Bearer super-secret-ops"),
        );
        assert!(ops_status(headers, State(state.clone())).await.is_ok());

        // Sender spoof: request.sender != envelope.sender -> 401
        let attacker = SigningKey::from_bytes(&[0x55u8; 32]);
        let attacker_pk = attacker.verifying_key().to_bytes();
        let mut env = sample_envelope([0xAAu8; 16], [0xBBu8; 32]);
        env.sender = [0xCCu8; 32]; // forged victim sender!
        let auth = fresh_bridge_auth();
        let sig = attacker
            .sign(&http_push_challenge(&env, &auth).unwrap())
            .to_bytes()
            .to_vec();
        let req = HttpPushRequest {
            sender: attacker_pk,
            signature: sig,
            auth,
            envelope: env,
        };
        let res = http_push(
            ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 12345))),
            State(state),
            Json(req),
        )
        .await;
        assert_eq!(res.unwrap_err(), axum::http::StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn enqueue_enforces_max_wire_bytes_and_clamps_ttl_and_evicts_expired() {
        let state = sample_state();
        let mut huge = sample_envelope([1u8; 16], [9u8; 32]);
        huge.wire_bytes = vec![0u8; MAX_WIRE_BYTES + 1];
        let err = state.enqueue(huge).await.expect_err("oversize must fail");
        assert!(err.to_string().contains("size limit"));

        let mut immortal = sample_envelope([2u8; 16], [9u8; 32]);
        immortal.expires_at = u64::MAX;
        immortal.created_at_ms = 1;
        state.enqueue(immortal).await.expect("clamped enqueue ok");
        let stored = state.pending([9u8; 32]).await;
        assert_eq!(stored.len(), 1);
        assert!(stored[0].expires_at <= unix_now_secs() + DEFAULT_MAILBOX_TTL_SECS + 2);
        assert!(stored[0].created_at_ms > 1_000_000_000_000);
    }

    #[tokio::test]
    async fn token_bucket_rejects_burst_above_capacity() {
        let state = sample_state();
        let key = String::from("test:peer:burst");
        let spec = RateLimitSpec {
            capacity: 2.0,
            refill_tokens_per_sec: 0.0,
        };

        enforce_rate_limit(&state, key.clone(), spec)
            .await
            .expect("first token should be available");
        enforce_rate_limit(&state, key.clone(), spec)
            .await
            .expect("second token should be available");

        let err = enforce_rate_limit(&state, key, spec)
            .await
            .expect_err("third request should exceed the burst capacity");

        assert!(
            matches!(err, ADAError::Bridge(message) if message.contains("rate limit exceeded"))
        );
    }

    #[tokio::test]
    async fn auth_replay_cache_rejects_nonce_reuse() {
        let state = sample_state();
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let peer_id = signing_key.verifying_key().to_bytes();
        let auth = fresh_bridge_auth();
        let payload = register_challenge(&peer_id, &auth).expect("register challenge should build");
        let signature = signing_key.sign(&payload).to_bytes().to_vec();

        verify_peer_signature_with_auth(&state, &peer_id, &payload, &signature, &auth)
            .await
            .expect("first auth should verify");

        let err = verify_peer_signature_with_auth(&state, &peer_id, &payload, &signature, &auth)
            .await
            .expect_err("replayed nonce should be rejected");

        assert!(matches!(err, ADAError::Bridge(message) if message.contains("replay detected")));
    }

    #[tokio::test]
    async fn auth_rejects_stale_timestamp() {
        let state = sample_state();
        let signing_key = SigningKey::from_bytes(&[8u8; 32]);
        let peer_id = signing_key.verifying_key().to_bytes();
        let auth = BridgeAuth {
            nonce: [9u8; 16],
            timestamp_ms: unix_now_ms().saturating_sub(BRIDGE_AUTH_MAX_SKEW_MS + 10),
        };
        let payload = register_challenge(&peer_id, &auth).expect("register challenge should build");
        let signature = signing_key.sign(&payload).to_bytes().to_vec();

        let err = verify_peer_signature_with_auth(&state, &peer_id, &payload, &signature, &auth)
            .await
            .expect_err("stale auth timestamp should be rejected");

        assert!(matches!(err, ADAError::Bridge(message) if message.contains("freshness window")));
    }

    #[tokio::test]
    async fn obfs_dpimorpher_v2_bridge_server_and_meek_server_roundtrip() {
        use crate::bridge::domain_front::MeekSession;
        use crate::bridge::mailbox::verify_bridge_identity;
        use crate::bridge::obfs4::ObfsStream;

        let state = sample_state();
        let expected_fp = state.inner.bridge_fingerprint;

        // ── 1. DpiMorpher v2 / ada-obfs-v2 listener end-to-end ──
        let obfs_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let obfs_port = obfs_listener.local_addr().unwrap().port();
        let obfs_secret = [0x9Au8; 32];
        let obfs_state = state.clone();
        let obfs_task = tokio::spawn(async move {
            let _ = obfs_state
                .serve_obfs_listener(obfs_listener, obfs_secret)
                .await;
        });

        let alice_key = SigningKey::from_bytes(&[0x11u8; 32]);
        let alice_id = alice_key.verifying_key().to_bytes();
        let bob_id = [0x22u8; 32];

        let mut cli = ObfsStream::connect_client("127.0.0.1", obfs_port, &obfs_secret)
            .await
            .expect("connect obfs/DpiMorpher v2 bridge");
        let auth = fresh_bridge_auth();
        let sig = alice_key
            .sign(&register_challenge(&alice_id, &auth).unwrap())
            .to_bytes()
            .to_vec();
        let reg_bytes = bincode::serialize(&BridgeFrame::Register {
            peer_id: alice_id,
            signature: sig,
            listen_for_mailbox: false,
            auth,
        })
        .unwrap();
        cli.send(&reg_bytes).await.unwrap();

        let resp_bytes = cli.recv().await.unwrap();
        let resp: BridgeFrame = bincode::deserialize(&resp_bytes).unwrap();
        match resp {
            BridgeFrame::RegisterOk {
                bridge_fingerprint,
                bridge_signature,
                ..
            } => {
                verify_bridge_identity(
                    &expected_fp,
                    &bridge_fingerprint,
                    &auth,
                    bridge_signature.as_deref(),
                )
                .expect("obfs RegisterOk cryptographic proof must verify");
            }
            other => panic!("unexpected obfs frame: {:?}", other),
        }

        let mut env = sample_envelope([0x77u8; 16], bob_id);
        env.sender = alice_id;
        cli.send(&bincode::serialize(&BridgeFrame::Push { envelope: env }).unwrap())
            .await
            .unwrap();
        let push_resp: BridgeFrame = bincode::deserialize(&cli.recv().await.unwrap()).unwrap();
        assert!(matches!(push_resp, BridgeFrame::PushAck { queue_depth: 1, .. }));
        obfs_task.abort();

        // ── 2. Meek HTTPS-POST endpoint end-to-end ──
        let http_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http_port = http_listener.local_addr().unwrap().port();
        let http_state = state.clone();
        let http_task = tokio::spawn(async move {
            let _ = http_state.serve(http_listener).await;
        });

        let mut meek = MeekSession::new_with_options(
            &format!("http://127.0.0.1:{}/meek", http_port),
            "bridge.example",
            true,
        )
        .expect("local test meek session");
        let meek_auth = fresh_bridge_auth();
        let meek_sig = alice_key
            .sign(&register_challenge(&alice_id, &meek_auth).unwrap())
            .to_bytes()
            .to_vec();
        let meek_reg = bincode::serialize(&BridgeFrame::Register {
            peer_id: alice_id,
            signature: meek_sig,
            listen_for_mailbox: false,
            auth: meek_auth,
        })
        .unwrap();
        meek.send_frame_bytes(&meek_reg).await.expect("meek register POST");
        let meek_resp_bytes = meek.recv_frame_bytes().await.expect("meek buffered RegisterOk");
        let meek_resp: BridgeFrame = bincode::deserialize(&meek_resp_bytes).unwrap();
        match meek_resp {
            BridgeFrame::RegisterOk {
                bridge_fingerprint,
                bridge_signature,
                ..
            } => {
                verify_bridge_identity(
                    &expected_fp,
                    &bridge_fingerprint,
                    &meek_auth,
                    bridge_signature.as_deref(),
                )
                .expect("meek RegisterOk cryptographic proof must verify");
            }
            other => panic!("unexpected meek frame: {:?}", other),
        }
        http_task.abort();
    }
}
