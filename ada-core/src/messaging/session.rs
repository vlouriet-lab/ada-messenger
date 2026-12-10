//! Session Manager — per-peer Double Ratchet sessions
//!
//! Each pair of peers shares exactly one `RatchetState`, which is keyed
//! by the remote `PeerId`. Sessions are initialised via X3DH on the first
//! message and persisted to storage between restarts.

use crate::crypto::{
    prekeys::PreKeyManager,
    ratchet::{RatchetMessage, RatchetState},
    x3dh::{pqxdh_receive, x3dh_send, PreKeyBundle},
};
use crate::error::{ADAError, Result};
use crate::identity::{Identity, PeerId};
use crate::storage::IdentityStore;
use parking_lot::RwLock;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Maximum number of X3DH session initiations accepted from a single
/// peer within `X3DH_RATE_WINDOW`. Prevents OPK exhaustion attacks while
/// allowing both sides to complete mutual first-contact + retries.
const MAX_X3DH_PER_WINDOW: u32 = 10;
/// Rolling window for the X3DH rate limiter (5 minutes).
const X3DH_RATE_WINDOW: Duration = Duration::from_secs(300);
/// Upper bound on peers tracked in `x3dh_rate` to prevent unbounded memory growth.
const MAX_X3DH_RATE_ENTRIES: usize = 2048;
/// Upper bound on seen X3DH ephemeral keys tracked for replay prevention.
const MAX_SEEN_X3DH_ENTRIES: usize = 2048;
/// KV key prefix for persisted X3DH replay markers.
const X3DH_SEEN_KV_PREFIX: &str = "x3dh_seen.";

/// Build domain-separated Associated Data for the initial X3DH / PQXDH ciphertext.
///
/// Binds both Ed25519 peer identities (`sender`, `recipient`) AND both X25519
/// identity keys (`alice_ik_pub`, `bob_ik_pub`) into the AEAD tag of the first
/// encrypted ratchet message, preventing Unknown Key-Share (UKS) and cross-peer
/// relabeling attacks.
pub fn build_x3dh_ad(
    sender_peer_id: &[u8; 32],
    recipient_peer_id: &[u8; 32],
    alice_ik_pub: &[u8; 32],
    bob_ik_pub: &[u8; 32],
) -> Vec<u8> {
    let mut ad = Vec::with_capacity(15 + 32 * 4);
    ad.extend_from_slice(b"ADA-X3DH-AD-v1:");
    ad.extend_from_slice(sender_peer_id);
    ad.extend_from_slice(recipient_peer_id);
    ad.extend_from_slice(alice_ik_pub);
    ad.extend_from_slice(bob_ik_pub);
    ad
}

/// Build domain-separated Associated Data for post-handshake Double Ratchet messages.
///
/// Cryptographically binds `sender` and `recipient` peer IDs into every AEAD tag.
pub fn build_ratchet_ad(sender_peer_id: &[u8; 32], recipient_peer_id: &[u8; 32]) -> Vec<u8> {
    let mut ad = Vec::with_capacity(13 + 32 * 2);
    ad.extend_from_slice(b"ADA-DR-AD-v1:");
    ad.extend_from_slice(sender_peer_id);
    ad.extend_from_slice(recipient_peer_id);
    ad
}

/// Verification policy enforced during [`SessionManager::decrypt_from_validated`].
#[derive(Clone, Copy, Default)]
pub struct DecryptPolicy<'a> {
    /// Optional receiver-side ephemeral X25519 secret (for incognito chats).
    pub ik_override: Option<&'a StaticSecret>,
    /// If the sender's X25519 identity key is pinned in our contact store, enforce
    /// that `wire.x3dh_ik_public` matches it on incoming X3DH handshakes.
    pub expected_sender_ik: Option<[u8; 32]>,
    /// When `true`, reject any X3DH handshake that lacks a post-quantum ML-KEM
    /// ciphertext (prevents PQ-to-classical downgrade for known PQ contacts).
    pub require_pq: bool,
}

/// Top-level wire envelope sent over iroh QUIC streams.
///
/// Before the iroh-only migration, DMs and group messages travelled on
/// separate gossipsub topics so the receiver could disambiguate by topic
/// name.  Now everything goes through the same QUIC uni-stream, so we
/// need a tagged enum to tell the receiver which payload it is reading.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum WireEnvelope {
    /// Direct message (X3DH + Double Ratchet encrypted).
    Dm(EncryptedWire),
    /// Group message (Sender Key encrypted fan-out).
    Group(crate::group::sender_keys::SenderKeyMessage),
    /// Encapsulated WebRTC UDP Proxy traffic.
    WebRtcProxy(Vec<u8>),
}

/// A `WireMessage` enriched with the ratchet header bytes so the receiver
/// can advance its ratchet state.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct EncryptedWire {
    pub sender: PeerId,
    pub recipient: PeerId,
    /// Serialised `RatchetMessage` (header + AES-GCM ciphertext)
    pub ratchet_message: Vec<u8>,
    /// Alice's ephemeral public key — only present on the very first message
    /// that initialises the X3DH handshake
    pub x3dh_ephemeral: Option<[u8; 32]>,
    /// Alice's identity public IK key — needed by Bob to complete X3DH
    pub x3dh_ik_public: Option<[u8; 32]>,
    /// OPK ID consumed from Bob's bundle (so Bob can delete it)
    pub opk_id_used: Option<u32>,
    /// The IK_B that the sender targeted in their X3DH handshake.
    ///
    /// For incognito (v3) contacts this is the per-contact ephemeral X25519 public
    /// key, NOT the long-term identity IK.  The receiver uses this field to look up
    /// the matching ephemeral secret via `ephemeral_aliases` so decryption produces
    /// the same shared secret as the sender computed.
    ///
    /// `None` for regular (non-incognito) sessions → receiver uses `identity.dh_key`.
    ///
    /// NOTE: `skip_serializing_if` must NOT be used here because bincode serialises
    /// by field position (not name).  Skipping a field shifts all subsequent fields
    /// and causes UnexpectedEof on the receiver side.
    pub target_ik_public: Option<[u8; 32]>,
    /// Optional post-quantum ML-KEM-768 ciphertext (if initial PQXDH handshake was performed)
    #[serde(default)]
    pub pq_ciphertext: Option<Vec<u8>>,
}

/// Maximum size of a serialised `RatchetMessage` from the network.
/// 512 KiB is generous for any real message; larger values are a DoS vector
/// (a remote peer could force 4 MB allocations per decryption attempt).
const MAX_RATCHET_MSG_BYTES: usize = 512 * 1024;

// ── Metadata protection: message-size bucketing ───────────────────────────
//
// Pad every plaintext to a fixed-size bucket before encryption so that a
// passive observer cannot infer message length (and therefore likely content
// type) from ciphertext size.  Buckets are powers-of-two up to 64 KiB, then
// multiples of 64 KiB above that.
//
// Wire format of padded payload:
//   bytes [0..4]  — LE u32: actual plaintext length
//   bytes [4..4+len] — actual plaintext
//   bytes [4+len..bucket] — zero padding

const BUCKETS: &[usize] = &[256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];

fn bucket_size(n: usize) -> usize {
    for &b in BUCKETS {
        if n <= b {
            return b;
        }
    }
    (n + 65535) / 65536 * 65536
}

fn pad_to_bucket(plaintext: &[u8]) -> Vec<u8> {
    let real_len = plaintext.len();
    let header = (real_len as u32).to_le_bytes();
    let content_size = 4 + real_len;
    let total = bucket_size(content_size);
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&header);
    out.extend_from_slice(plaintext);
    out.resize(total, 0u8);
    out
}

fn unpad_from_bucket(data: &[u8]) -> crate::error::Result<Vec<u8>> {
    if data.len() < 4 {
        return Err(ADAError::Message("bucket unpad: payload too short".into()));
    }
    let real_len = u32::from_le_bytes(data[..4].try_into().unwrap()) as usize;
    if data.len() < 4 + real_len {
        return Err(ADAError::Message(format!(
            "bucket unpad: declared len {} exceeds payload {}",
            real_len,
            data.len()
        )));
    }
    Ok(data[4..4 + real_len].to_vec())
}

/// Per-peer session state
struct PeerSession {
    ratchet: RatchetState,
    /// Did Alice already receive Bob's first response (confirming mutual ratchet)?
    #[allow(dead_code)]
    handshake_complete: bool,
}

/// Bounded replay cache of accepted `(peer_b64, x3dh_ephemeral_pub)` pairs.
struct SeenX3dhCache {
    set: HashSet<(String, [u8; 32])>,
    order: VecDeque<(String, [u8; 32])>,
}

impl SeenX3dhCache {
    fn new() -> Self {
        Self {
            set: HashSet::new(),
            order: VecDeque::new(),
        }
    }

    fn kv_key(peer_b64: &str, ek_pub: &[u8; 32]) -> String {
        format!("{}{}.{}", X3DH_SEEN_KV_PREFIX, hex::encode(peer_b64.as_bytes()), hex::encode(ek_pub))
    }

    fn contains(&self, peer_b64: &str, ek_pub: &[u8; 32]) -> bool {
        self.set.contains(&(peer_b64.to_string(), *ek_pub))
    }

    fn insert(&mut self, peer_b64: String, ek_pub: [u8; 32], storage: Option<&IdentityStore>) {
        let entry = (peer_b64, ek_pub);
        if !self.set.insert(entry.clone()) {
            return;
        }
        self.order.push_back(entry.clone());
        if let Some(store) = storage {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let _ = store.kv().set(&Self::kv_key(&entry.0, &entry.1), now.to_le_bytes().to_vec());
        }
        while self.order.len() > MAX_SEEN_X3DH_ENTRIES {
            if let Some(evicted) = self.order.pop_front() {
                self.set.remove(&evicted);
                if let Some(store) = storage {
                    store.kv().delete(&Self::kv_key(&evicted.0, &evicted.1));
                }
            }
        }
    }

    fn load_from_storage(store: &IdentityStore) -> Self {
        let mut cache = Self::new();
        let mut entries: Vec<(u64, String, [u8; 32])> = Vec::new();
        for key in store.kv().keys_with_prefix(X3DH_SEEN_KV_PREFIX) {
            let Some(rest) = key.strip_prefix(X3DH_SEEN_KV_PREFIX) else {
                continue;
            };
            let Some((peer_hex, ek_hex)) = rest.split_once('.') else {
                continue;
            };
            let Ok(peer_bytes) = hex::decode(peer_hex) else {
                continue;
            };
            let Ok(peer_b64) = String::from_utf8(peer_bytes) else {
                continue;
            };
            let Ok(ek_vec) = hex::decode(ek_hex) else {
                continue;
            };
            let Ok(ek_pub): std::result::Result<[u8; 32], _> = ek_vec.try_into() else {
                continue;
            };
            let ts = store
                .kv()
                .get(&key)
                .and_then(|v| v.try_into().ok().map(u64::from_le_bytes))
                .unwrap_or(0);
            entries.push((ts, peer_b64, ek_pub));
        }
        entries.sort_by_key(|(ts, _, _)| *ts);
        if entries.len() > MAX_SEEN_X3DH_ENTRIES {
            let drop_count = entries.len() - MAX_SEEN_X3DH_ENTRIES;
            for (_, peer_b64, ek_pub) in entries.drain(..drop_count) {
                store.kv().delete(&Self::kv_key(&peer_b64, &ek_pub));
            }
        }
        for (_, peer_b64, ek_pub) in entries {
            let entry = (peer_b64, ek_pub);
            if cache.set.insert(entry.clone()) {
                cache.order.push_back(entry);
            }
        }
        cache
    }
}

/// Manages all pairwise encrypted sessions
pub struct SessionManager {
    identity: Arc<Identity>,
    /// PeerId (base64) -> session
    sessions: RwLock<HashMap<String, PeerSession>>,
    /// Optional persistent storage — when set, ratchet states are saved after
    /// every encrypt/decrypt so they survive process restarts.
    storage: Option<Arc<IdentityStore>>,
    /// Rate-limit tracking for incoming X3DH initiations.
    /// Maps `PeerId.to_base64()` to `(count, window_start)`.
    /// Resets `count` whenever `window_start` is older than `X3DH_RATE_WINDOW`.
    x3dh_rate: RwLock<HashMap<String, (u32, Instant)>>,
    /// Replay cache for accepted X3DH ephemeral keys.
    seen_x3dh: RwLock<SeenX3dhCache>,
}

impl SessionManager {
    /// Create a session manager without persistence (used in tests).
    pub fn new(identity: Arc<Identity>) -> Self {
        SessionManager {
            identity,
            sessions: RwLock::new(HashMap::new()),
            storage: None,
            x3dh_rate: RwLock::new(HashMap::new()),
            seen_x3dh: RwLock::new(SeenX3dhCache::new()),
        }
    }

    /// Create a session manager backed by persistent storage.
    /// Ratchet states are written to `store` after every encrypt/decrypt.
    pub fn new_with_storage(identity: Arc<Identity>, store: Arc<IdentityStore>) -> Self {
        let seen = SeenX3dhCache::load_from_storage(&store);
        SessionManager {
            identity,
            sessions: RwLock::new(HashMap::new()),
            storage: Some(store),
            x3dh_rate: RwLock::new(HashMap::new()),
            seen_x3dh: RwLock::new(seen),
        }
    }

    // ──────────────────────────────────────────────────────────────────────
    // Sending
    // ──────────────────────────────────────────────────────────────────────

    /// Encrypt `plaintext` for `peer`.
    ///
    /// If no session exists yet, performs an X3DH key agreement using
    /// `bundle` (Bob's public pre-key bundle from the DHT) to seed the ratchet.
    pub fn encrypt_to(
        &self,
        peer: &PeerId,
        plaintext: &[u8],
        bundle: Option<&PreKeyBundle>,
        aad: &[u8],
    ) -> Result<EncryptedWire> {
        self.encrypt_to_with_ik(peer, plaintext, bundle, aad, None)
    }

    /// Encrypt `plaintext` for `peer` with an optional sender-side ephemeral X25519 IK
    /// override (used when initiating an incognito conversation).
    pub fn encrypt_to_with_ik(
        &self,
        peer: &PeerId,
        plaintext: &[u8],
        bundle: Option<&PreKeyBundle>,
        _aad: &[u8],
        sender_ik_override: Option<&StaticSecret>,
    ) -> Result<EncryptedWire> {
        let key = peer.to_base64();

        // Take a single write lock for the entire operation.
        // This eliminates the read → drop → write pattern that caused a race:
        // two concurrent callers could both see `contains_key == false`,
        // both run X3DH, and insert two ratchet states — the second overwriting the first.
        let mut sessions = self.sessions.write();

        if !sessions.contains_key(&key) {
            // No existing session — perform X3DH to create one.
            let b = bundle
                .ok_or_else(|| ADAError::Message("No session and no bundle for X3DH".into()))?;
            let alice_ik = match sender_ik_override {
                Some(eph) => StaticSecret::from(eph.to_bytes()),
                None => StaticSecret::from(self.identity.dh_key.to_bytes()),
            };
            let alice_ik_pub = PublicKey::from(&alice_ik).to_bytes();
            let result = x3dh_send(&alice_ik, b, &peer.0)?;
            let shared_secret = Zeroizing::new(result.shared_secret);
            let their_pq = b
                .pq_spk_public
                .as_ref()
                .map(|bytes| crate::crypto::pq::MlKem768PublicKey(bytes.clone()));
            let mut working_ratchet =
                RatchetState::init_sender_pq(*shared_secret, b.spk_public, their_pq)?;

            let padded = Zeroizing::new(pad_to_bucket(plaintext));
            let x3dh_ad = build_x3dh_ad(
                &self.identity.peer_id.0,
                &peer.0,
                &alice_ik_pub,
                &b.ik_public,
            );
            let ratchet_msg = working_ratchet.encrypt_with_ad(&padded, &x3dh_ad)?;
            let ratchet_bytes =
                bincode::serialize(&ratchet_msg).map_err(ADAError::Serialization)?;

            // Persist ratchet state BEFORE committing in-memory session so a
            // persistence failure never desynchronizes RAM from disk.
            if let Some(store) = &self.storage {
                store.save_ratchet_state(peer, &working_ratchet)?;
            }

            sessions.insert(
                key,
                PeerSession {
                    ratchet: working_ratchet,
                    handshake_complete: true,
                },
            );

            // C-2 fix: include the IK_B that was used in the X3DH handshake so
            // the receiver can route incognito sessions to the right ephemeral key.
            let target_ik_public = Some(b.ik_public);

            return Ok(EncryptedWire {
                sender: self.identity.peer_id.clone(),
                recipient: peer.clone(),
                ratchet_message: ratchet_bytes,
                x3dh_ephemeral: Some(result.ephemeral_public),
                x3dh_ik_public: Some(alice_ik_pub),
                opk_id_used: result.opk_id_used,
                target_ik_public,
                pq_ciphertext: result.pq_ciphertext.clone(),
            });
        }

        let session = sessions
            .get_mut(&key)
            .ok_or_else(|| ADAError::Message("Session disappeared".into()))?;

        // Operate on a working clone so neither encryption failure nor disk
        // persistence failure leaves the live ratchet in a desynchronised state.
        let mut working_ratchet = session.ratchet.clone();
        let padded = Zeroizing::new(pad_to_bucket(plaintext));
        let dr_ad = build_ratchet_ad(&self.identity.peer_id.0, &peer.0);
        let ratchet_msg = working_ratchet.encrypt_with_ad(&padded, &dr_ad)?;
        let ratchet_bytes = bincode::serialize(&ratchet_msg).map_err(ADAError::Serialization)?;

        if let Some(store) = &self.storage {
            store.save_ratchet_state(peer, &working_ratchet)?;
        }
        session.ratchet = working_ratchet;

        Ok(EncryptedWire {
            sender: self.identity.peer_id.clone(),
            recipient: peer.clone(),
            ratchet_message: ratchet_bytes,
            x3dh_ephemeral: None,
            x3dh_ik_public: None,
            opk_id_used: None,
            target_ik_public: None,
            pq_ciphertext: None,
        })
    }

    // ──────────────────────────────────────────────────────────────────────
    // Receiving
    // ──────────────────────────────────────────────────────────────────────

    /// Decrypt a received `EncryptedWire` without extra application-layer validation.
    ///
    /// Prefer [`Self::decrypt_from_validated`] on network entry points so that
    /// message signature/sender checks execute transactionally BEFORE any live
    /// session or one-time pre-key is mutated.
    pub fn decrypt_from(
        &self,
        wire: &EncryptedWire,
        prekeys: &mut PreKeyManager,
        ik_override: Option<&StaticSecret>,
    ) -> Result<Vec<u8>> {
        self.decrypt_from_validated(
            wire,
            prekeys,
            DecryptPolicy {
                ik_override,
                expected_sender_ik: None,
                require_pq: false,
            },
            |pt| Ok(pt.to_vec()),
        )
    }

    /// Transactionally decrypt and validate a received `EncryptedWire`.
    ///
    /// Guarantees:
    /// 1. `wire.recipient` must equal `self.identity.peer_id`.
    /// 2. `wire.ratchet_message.len()` is bounded before any cryptographic work.
    /// 3. Incoming X3DH handshakes check rate limits, replay cache, pinned sender
    ///    IK (`policy.expected_sender_ik`), and PQ downgrade protection (`policy.require_pq`
    ///    or an existing PQ session).
    /// 4. OPK consumption, X3DH replay-cache insertion, session installation/advance,
    ///    and ratchet state persistence happen ONLY AFTER decryption AND `validator`
    ///    both succeed. Any failure leaves live sessions and OPKs completely untouched.
    pub fn decrypt_from_validated<T, F>(
        &self,
        wire: &EncryptedWire,
        prekeys: &mut PreKeyManager,
        policy: DecryptPolicy<'_>,
        validator: F,
    ) -> Result<T>
    where
        F: FnOnce(&[u8]) -> Result<T>,
    {
        if wire.recipient != self.identity.peer_id {
            return Err(ADAError::Message(
                "EncryptedWire recipient does not match local identity".into(),
            ));
        }

        if wire.ratchet_message.len() > MAX_RATCHET_MSG_BYTES {
            return Err(ADAError::Message(
                "Ratchet message exceeds size limit".into(),
            ));
        }

        let ratchet_msg: RatchetMessage =
            bincode::deserialize(&wire.ratchet_message).map_err(ADAError::Serialization)?;

        let key = wire.sender.to_base64();

        // --- Transactional X3DH / PQXDH session bootstrap ---
        if let Some(ek_pub) = wire.x3dh_ephemeral {
            // Bounded X3DH rate-limit check (prunes expired / oldest entries).
            {
                let mut rate = self.x3dh_rate.write();
                let now = Instant::now();
                if rate.len() >= MAX_X3DH_RATE_ENTRIES && !rate.contains_key(&key) {
                    rate.retain(|_, (_, start)| now.duration_since(*start) < X3DH_RATE_WINDOW);
                    if rate.len() >= MAX_X3DH_RATE_ENTRIES {
                        if let Some(oldest_key) = rate
                            .iter()
                            .min_by_key(|(_, (_, start))| *start)
                            .map(|(k, _)| k.clone())
                        {
                            rate.remove(&oldest_key);
                        }
                    }
                }
                let entry = rate.entry(key.clone()).or_insert((0u32, now));
                if now.duration_since(entry.1) >= X3DH_RATE_WINDOW {
                    *entry = (0, now);
                }
                entry.0 = entry.0.saturating_add(1);
                if entry.0 > MAX_X3DH_PER_WINDOW {
                    tracing::warn!(
                        "[session] X3DH rate limit exceeded for peer {} ({} initiations in window)",
                        wire.sender,
                        entry.0,
                    );
                    return Err(ADAError::Message(format!(
                        "X3DH rate limit exceeded: {} fresh sessions in {} s (max {})",
                        entry.0,
                        X3DH_RATE_WINDOW.as_secs(),
                        MAX_X3DH_PER_WINDOW,
                    )));
                }
            }

            let ik_pub = wire
                .x3dh_ik_public
                .ok_or_else(|| ADAError::Message("X3DH IK missing".into()))?;

            if let Some(expected_ik) = policy.expected_sender_ik {
                if ik_pub != expected_ik {
                    return Err(ADAError::InvalidSignature);
                }
            }

            // Enforce post-quantum downgrade protection for known PQ contacts or active PQ sessions.
            let existing_is_pq = self
                .sessions
                .read()
                .get(&key)
                .map(|s| s.ratchet.pq_enabled)
                .unwrap_or(false);
            if (policy.require_pq || existing_is_pq) && wire.pq_ciphertext.is_none() {
                return Err(ADAError::Crypto(
                    "PQXDH downgrade rejected: missing ML-KEM ciphertext".into(),
                ));
            }
            if wire.pq_ciphertext.is_none() && ratchet_msg.header.pq_ratchet_ciphertext.is_some() {
                return Err(ADAError::Crypto(
                    "Inconsistent X3DH handshake: PQ ratchet header without PQXDH ciphertext"
                        .into(),
                ));
            }

            // Fast-path replay check before doing DH / ML-KEM work.
            if self.seen_x3dh.read().contains(&key, &ek_pub) {
                return Err(ADAError::Message(
                    "Replayed X3DH ephemeral key rejected".into(),
                ));
            }

            // Peek OPK without consuming yet — only consumed after full validation succeeds.
            let opk_secret = if let Some(opk_id) = wire.opk_id_used {
                let secret_bytes = prekeys.peek_opk_secret(opk_id).ok_or_else(|| {
                    ADAError::Message(format!("OPK {} unknown or already consumed", opk_id))
                })?;
                Some(StaticSecret::from(*secret_bytes))
            } else {
                None
            };

            // C-2 fix: use the caller-supplied ephemeral key if this message was
            // addressed to one of our per-contact incognito IKs.
            let bob_ik: StaticSecret = match policy.ik_override {
                Some(eph) => StaticSecret::from(eph.to_bytes()),
                None => StaticSecret::from(self.identity.dh_key.to_bytes()),
            };
            let bob_ik_pub = PublicKey::from(&bob_ik).to_bytes();
            let x3dh_ad = build_x3dh_ad(
                &wire.sender.0,
                &self.identity.peer_id.0,
                &ik_pub,
                &bob_ik_pub,
            );

            // Try the live SPK/PQ-SPK first, then fall back to any non-expired
            // retired SPK/PQ-SPK retained during the 14-day rotation grace window.
            let spk_candidates = prekeys.spk_candidates(&self.identity);
            let mut matched: Option<(RatchetState, Zeroizing<Vec<u8>>)> = None;
            let mut last_err: Option<ADAError> = None;

            for candidate in &spk_candidates {
                let bob_spk = StaticSecret::from(candidate.secret);
                let cand_pq_sec = crate::crypto::pq::MlKem768SecretKey(candidate.pq_secret.clone());
                let cand_pq_pub = crate::crypto::pq::MlKem768PublicKey(candidate.pq_public.clone());

                let shared_secret = match pqxdh_receive(
                    &bob_ik,
                    &bob_spk,
                    opk_secret.as_ref(),
                    Some(&cand_pq_sec),
                    ik_pub,
                    ek_pub,
                    wire.pq_ciphertext.as_deref(),
                ) {
                    Ok(ss) => Zeroizing::new(ss),
                    Err(e) => {
                        last_err = Some(e);
                        continue;
                    }
                };

                let (our_pq_sec, our_pq_pub) = if wire.pq_ciphertext.is_some() {
                    (Some(cand_pq_sec), Some(cand_pq_pub))
                } else {
                    (None, None)
                };

                let mut candidate_ratchet = RatchetState::init_receiver_pq(
                    *shared_secret,
                    candidate.secret,
                    our_pq_sec,
                    our_pq_pub,
                );

                match candidate_ratchet
                    .decrypt_with_ad(&ratchet_msg, &x3dh_ad)
                    .and_then(|padded| {
                        let padded = Zeroizing::new(padded);
                        unpad_from_bucket(&padded).map(Zeroizing::new)
                    }) {
                    Ok(plaintext) => {
                        matched = Some((candidate_ratchet, plaintext));
                        break;
                    }
                    Err(e) => {
                        last_err = Some(e);
                    }
                }
            }

            let (candidate_ratchet, plaintext) = match matched {
                Some(pair) => pair,
                None => {
                    return Err(last_err.unwrap_or_else(|| {
                        ADAError::Crypto("X3DH decryption failed against all active SPKs".into())
                    }));
                }
            };

            // Application-layer validation (deserialization, msg.sender == wire.sender,
            // Ed25519 signature, timestamp window) BEFORE mutating any session or OPK.
            let validated = validator(&plaintext)?;

            // Commit atomically under sessions + seen_x3dh locks.
            let mut sessions = self.sessions.write();
            {
                let mut seen = self.seen_x3dh.write();
                if seen.contains(&key, &ek_pub) {
                    return Err(ADAError::Message(
                        "Replayed X3DH ephemeral key rejected".into(),
                    ));
                }
                if let Some(store) = &self.storage {
                    store.save_ratchet_state(&wire.sender, &candidate_ratchet)?;
                }
                seen.insert(key.clone(), ek_pub, self.storage.as_deref());
            }
            if let Some(opk_id) = wire.opk_id_used {
                let _ = prekeys.consume_opk(opk_id);
            }
            sessions.insert(
                key,
                PeerSession {
                    ratchet: candidate_ratchet,
                    handshake_complete: true,
                },
            );
            return Ok(validated);
        }

        // --- Transactional existing-session decrypt ---
        let mut sessions = self.sessions.write();
        let session = sessions
            .get_mut(&key)
            .ok_or_else(|| ADAError::Message("No session for peer".into()))?;

        let mut working_ratchet = session.ratchet.clone();
        let dr_ad = build_ratchet_ad(&wire.sender.0, &self.identity.peer_id.0);
        let padded = Zeroizing::new(working_ratchet.decrypt_with_ad(&ratchet_msg, &dr_ad)?);
        let plaintext = Zeroizing::new(unpad_from_bucket(&padded)?);

        let validated = validator(&plaintext)?;

        if let Some(store) = &self.storage {
            store.save_ratchet_state(&wire.sender, &working_ratchet)?;
        }
        session.ratchet = working_ratchet;
        session.handshake_complete = true;
        Ok(validated)
    }

    /// Load a persisted ratchet state for a peer (called at startup).
    pub fn load_session(&self, peer: &PeerId, state: RatchetState) {
        let key = peer.to_base64();
        self.sessions.write().insert(
            key,
            PeerSession {
                ratchet: state,
                handshake_complete: true,
            },
        );
    }

    /// Export all in-memory ratchet states so they can be persisted by the caller.
    ///
    /// Previously this was a stub returning `vec![]` (СРЕД-21 fix).  Now it
    /// iterates the session map and returns a snapshot of every live session.
    ///
    /// Note: ratchet persistence is also handled automatically by the storage
    /// layer on each message send/receive.  This method provides an explicit
    /// bulk-export path for backup / migration use-cases.
    pub fn export_sessions(&self) -> Vec<(PeerId, RatchetState)> {
        self.sessions
            .read()
            .iter()
            .filter_map(|(peer_b64, session)| {
                // Only export sessions that have completed the X3DH handshake.
                if !session.handshake_complete {
                    return None;
                }
                let peer_id = PeerId::from_base64(peer_b64).ok()?;
                Some((peer_id, session.ratchet.clone()))
            })
            .collect()
    }

    /// Whether a live session exists for the given peer.
    pub fn has_session(&self, peer: &PeerId) -> bool {
        self.sessions.read().contains_key(&peer.to_base64())
    }

    /// Returns true if an established ratchet session exists with this peer and has hybrid PQ enabled.
    pub fn is_session_pq(&self, peer: &PeerId) -> bool {
        let key = peer.to_base64();
        self.sessions
            .read()
            .get(&key)
            .map(|s| s.ratchet.pq_enabled)
            .unwrap_or(false)
    }

    /// Drop the in-memory ratchet session for a peer (called when re-adding a
    /// contact so the stale session is never used to decrypt the new peer's messages).
    pub fn clear_session(&self, peer: &PeerId) {
        self.sessions.write().remove(&peer.to_base64());
    }
}
