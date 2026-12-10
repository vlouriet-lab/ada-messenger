//! Pre-Key Manager
//!
//! Manages Bob's pre-key material:
//! - One signed pre-key (SPK), rotated weekly
//! - A pool of one-time pre-keys (OPK), consumed one per X3DH handshake
//!
//! All secret keys are zeroized on drop.

use crate::crypto::x3dh::{sign_spk, PreKeyBundle};
use crate::error::{ADAError, Result};
use crate::identity::{Identity, SpkStateExport};
use crate::storage::IdentityStore;
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{ZeroizeOnDrop, Zeroizing};

/// How many seconds a signed pre-key is valid before rotation (7 days).
pub const SPK_ROTATION_SECS: u64 = 7 * 24 * 3600;
/// How many seconds a retired signed pre-key is retained in the grace window
/// to decrypt in-flight X3DH handshakes before being zeroized & purged (14 days).
pub const SPK_GRACE_WINDOW_SECS: u64 = 14 * 24 * 3600;
/// Maximum retired SPKs kept simultaneously in the grace window.
const MAX_GRACE_SPKS: usize = 2;
/// Target size of the one-time pre-key pool.
const OPK_POOL_TARGET: u32 = 100;
/// Upper bound on total OPKs (unissued + issued-pending) to prevent unbounded growth.
const MAX_OPK_POOL_SIZE: usize = 200;
/// KV key where encrypted pre-key state is persisted inside `keys.db`.
const PREKEY_STATE_KV_KEY: &str = "prekeys.state.v1";

/// Retired signed pre-key pair retained during the post-rotation grace window.
#[derive(Clone, Serialize, Deserialize, ZeroizeOnDrop)]
pub struct GraceSpkRecord {
    pub state: SpkStateExport,
    #[zeroize(skip)]
    pub retired_at: u64,
}

/// Encrypted persistence envelope for the entire pre-key pool + SPK lifecycle.
#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
struct PersistedPreKeyState {
    #[zeroize(skip)]
    next_id: u32,
    current_spk: Option<SpkStateExport>,
    previous_spks: Vec<GraceSpkRecord>,
    opks: Vec<OneTimePreKey>,
    #[zeroize(skip)]
    issued_opks: Vec<(u32, u64)>,
}

/// A signed pre-key record
#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub struct SignedPreKey {
    pub id: u32,
    pub secret: [u8; 32],
    #[zeroize(skip)]
    pub public: [u8; 32],
    #[zeroize(skip)]
    pub signature: Vec<u8>,
    #[zeroize(skip)]
    pub created_at: u64,
}

impl SignedPreKey {
    fn generate(id: u32, signing_key: &SigningKey) -> Self {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret).to_bytes();
        let signature = sign_spk(signing_key, &public);
        SignedPreKey {
            id,
            secret: secret.to_bytes(),
            public,
            signature,
            created_at: now_secs(),
        }
    }

    fn from_export(state: &SpkStateExport) -> Self {
        SignedPreKey {
            id: state.epoch,
            secret: state.secret,
            public: state.public,
            signature: state.signature.clone(),
            created_at: state.created_at,
        }
    }

    pub fn is_expired(&self) -> bool {
        now_secs().saturating_sub(self.created_at) >= SPK_ROTATION_SECS
    }
}

/// A one-time pre-key record
#[derive(Clone, Serialize, Deserialize, ZeroizeOnDrop)]
pub struct OneTimePreKey {
    #[zeroize(skip)]
    pub id: u32,
    pub secret: [u8; 32],
    #[zeroize(skip)]
    pub public: [u8; 32],
}

impl OneTimePreKey {
    fn generate(id: u32) -> Self {
        let secret = StaticSecret::random_from_rng(OsRng);
        let public = PublicKey::from(&secret).to_bytes();
        OneTimePreKey {
            id,
            secret: secret.to_bytes(),
            public,
        }
    }
}

/// Pre-Key Manager
pub struct PreKeyManager {
    /// Counter used to assign unique IDs to pre-keys
    next_id: u32,
    /// Current signed pre-key (kept in sync with `current_spk` / `Identity.spk`)
    pub spk: SignedPreKey,
    /// Full X25519 + ML-KEM-768 current SPK state (when synchronized with `Identity`)
    current_spk: Option<SpkStateExport>,
    /// Retired SPK/PQ-SPK pairs kept during the 14-day grace window, then zeroized & purged
    previous_spks: Vec<GraceSpkRecord>,
    /// Pool of unconsumed one-time pre-keys: id -> OPK
    pub opks: HashMap<u32, OneTimePreKey>,
    /// OPK IDs already handed out in a card/bundle -> timestamp issued (secs).
    /// Secrets remain in `opks` until actually consumed in X3DH, while subsequent
    /// card/bundle requests prefer unissued OPKs so two contacts don't receive the same OPK.
    issued_opks: HashMap<u32, u64>,
    /// Identity signing key (used to sign new SPKs).
    /// Zeroized on drop via the manual `impl Drop` below.
    signing_key_bytes: [u8; 32],
    /// Optional encrypted persistence store (`keys.db`)
    storage: Option<Arc<IdentityStore>>,
}

impl Drop for PreKeyManager {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.signing_key_bytes.zeroize();
    }
}

impl PreKeyManager {
    /// Create an in-memory manager and generate the initial SPK + OPK pool (used in tests).
    pub fn new(signing_key: &SigningKey) -> Self {
        let signing_key_bytes = signing_key.to_bytes();
        let spk = SignedPreKey::generate(1, signing_key);
        let mut mgr = PreKeyManager {
            next_id: 2,
            spk,
            current_spk: None,
            previous_spks: Vec::new(),
            opks: HashMap::new(),
            issued_opks: HashMap::new(),
            signing_key_bytes,
            storage: None,
        };
        mgr.refill_opks();
        mgr
    }

    /// Load persisted random SPK/PQ-SPK (including grace-window predecessors) and OPK
    /// pool from encrypted `keys.db`, or initialize and persist them on first boot.
    ///
    /// Synchronizes `identity`'s live SPK/PQ-SPK with the persisted state so restarts
    /// never invalidate previously published bundles or break in-flight X3DH handshakes.
    pub fn load_or_init(identity: &Identity, store: Arc<IdentityStore>) -> Result<Self> {
        let signing_key_bytes = identity.signing_key.to_bytes();
        if let Some(plain) = store.kv().load_secret_blob(PREKEY_STATE_KV_KEY)? {
            match bincode::deserialize::<PersistedPreKeyState>(&plain) {
                Ok(state) => {
                    let current_spk = match state.current_spk.clone() {
                        Some(persisted_spk) => {
                            // Verify persisted SPK/PQ-SPK signatures actually belong to this identity
                            // (protects against stale state if a directory is reused for a new identity).
                            let spk_valid = crate::crypto::x3dh::PreKeyBundle {
                                ik_public: [0u8; 32],
                                spk_public: persisted_spk.public,
                                spk_signature: persisted_spk.signature.clone(),
                                opk_public: None,
                                opk_id: None,
                                pq_spk_public: Some(persisted_spk.pq_public.clone()),
                                pq_spk_signature: Some(persisted_spk.pq_signature.clone()),
                            }
                            .verify_spk_signature(&identity.peer_id.0)
                            .is_ok();
                            if spk_valid && identity.install_spk_state(&persisted_spk).is_ok() {
                                persisted_spk
                            } else {
                                tracing::warn!(
                                    "[prekeys] persisted SPK does not match current identity — resetting pre-key state"
                                );
                                identity.export_spk_state()
                            }
                        }
                        None => identity.export_spk_state(),
                    };
                    let spk = SignedPreKey::from_export(&current_spk);
                    let mut opks = HashMap::with_capacity(state.opks.len());
                    for opk in &state.opks {
                        opks.insert(opk.id, opk.clone());
                    }
                    let mut issued_opks = HashMap::with_capacity(state.issued_opks.len());
                    for &(id, ts) in &state.issued_opks {
                        if opks.contains_key(&id) {
                            issued_opks.insert(id, ts);
                        }
                    }
                    let mut mgr = PreKeyManager {
                        next_id: state.next_id.max(current_spk.epoch.saturating_add(1)),
                        spk,
                        current_spk: Some(current_spk),
                        previous_spks: state.previous_spks.clone(),
                        opks,
                        issued_opks,
                        signing_key_bytes,
                        storage: Some(store),
                    };
                    let pruned = mgr.prune_expired_grace_spks(now_secs());
                    let low_opks = mgr.opks.len() < OPK_POOL_TARGET as usize;
                    if low_opks {
                        mgr.refill_opks();
                    } else if pruned || state.current_spk.is_none() {
                        let _ = mgr.persist();
                    }
                    return Ok(mgr);
                }
                Err(e) => {
                    tracing::warn!(
                        "[prekeys] failed to deserialize persisted pre-key state, re-initializing: {}",
                        e
                    );
                }
            }
        }

        let current_spk = identity.export_spk_state();
        let spk = SignedPreKey::from_export(&current_spk);
        let mut mgr = PreKeyManager {
            next_id: current_spk.epoch.saturating_add(1),
            spk,
            current_spk: Some(current_spk),
            previous_spks: Vec::new(),
            opks: HashMap::new(),
            issued_opks: HashMap::new(),
            signing_key_bytes,
            storage: Some(store),
        };
        mgr.refill_opks();
        mgr.persist()?;
        Ok(mgr)
    }

    /// Persist the entire pre-key state (current SPK/PQ-SPK, grace-window SPKs, OPK pool)
    /// into encrypted `keys.db`.
    pub fn persist(&self) -> Result<()> {
        let Some(store) = &self.storage else {
            return Ok(());
        };
        let state = PersistedPreKeyState {
            next_id: self.next_id,
            current_spk: self.current_spk.clone(),
            previous_spks: self.previous_spks.clone(),
            opks: self.opks.values().cloned().collect(),
            issued_opks: self.issued_opks.iter().map(|(&id, &ts)| (id, ts)).collect(),
        };
        let bytes = Zeroizing::new(bincode::serialize(&state).map_err(ADAError::Serialization)?);
        store.kv().save_secret_blob(PREKEY_STATE_KV_KEY, &bytes)
    }

    /// Remove and zeroize any retired grace-window SPKs older than `SPK_GRACE_WINDOW_SECS`.
    pub fn prune_expired_grace_spks(&mut self, now: u64) -> bool {
        let before = self.previous_spks.len();
        self.previous_spks
            .retain(|rec| now.saturating_sub(rec.retired_at) < SPK_GRACE_WINDOW_SECS);
        self.previous_spks.len() != before
    }

    /// Generate a fresh SPK if the current one is expired (legacy standalone helper).
    pub fn rotate_spk_if_needed(&mut self) {
        if self.spk.is_expired() {
            let sk = SigningKey::from_bytes(&self.signing_key_bytes);
            let id = self.next_id;
            self.next_id = self.next_id.saturating_add(1);
            self.spk = SignedPreKey::generate(id, &sk);
            tracing::info!("Rotated signed pre-key (new ID: {})", id);
        }
    }

    /// Rotate both X25519 SPK and ML-KEM-768 PQ-SPK on `identity` (weekly or when
    /// `force == true`), move the retired pair into the 14-day grace window, purge
    /// any expired grace pairs (zeroized on drop), and persist to `keys.db`.
    pub fn rotate_spk_with_identity(&mut self, identity: &Identity, force: bool) -> Result<bool> {
        let now = now_secs();
        let pruned = self.prune_expired_grace_spks(now);
        let created_at = self
            .current_spk
            .as_ref()
            .map(|s| s.created_at)
            .unwrap_or(self.spk.created_at);

        if force || now.saturating_sub(created_at) >= SPK_ROTATION_SECS {
            let previous = identity.rotate_spk();
            self.previous_spks.push(GraceSpkRecord {
                state: previous,
                retired_at: now,
            });
            while self.previous_spks.len() > MAX_GRACE_SPKS {
                self.previous_spks.remove(0);
            }
            let updated = identity.export_spk_state();
            self.spk = SignedPreKey::from_export(&updated);
            self.next_id = updated.epoch.saturating_add(1);
            self.current_spk = Some(updated);
            self.persist()?;
            tracing::info!(
                "[prekeys] rotated live SPK/PQ-SPK to epoch {} (grace pool: {})",
                self.spk.id,
                self.previous_spks.len()
            );
            return Ok(true);
        }

        if pruned {
            self.persist()?;
        }
        Ok(false)
    }

    /// Return candidate SPK/PQ-SPK states for incoming X3DH decryption:
    /// the current live SPK/PQ-SPK first, followed by any non-expired grace-window SPKs
    /// (most recently retired first).
    pub fn spk_candidates(&self, identity: &Identity) -> Vec<SpkStateExport> {
        let now = now_secs();
        let mut out = Vec::with_capacity(1 + self.previous_spks.len());
        out.push(identity.export_spk_state());
        for rec in self.previous_spks.iter().rev() {
            if now.saturating_sub(rec.retired_at) < SPK_GRACE_WINDOW_SECS {
                out.push(rec.state.clone());
            }
        }
        out
    }

    /// Number of non-expired grace-window SPK pairs currently retained.
    pub fn grace_spk_count(&self) -> usize {
        let now = now_secs();
        self.previous_spks
            .iter()
            .filter(|rec| now.saturating_sub(rec.retired_at) < SPK_GRACE_WINDOW_SECS)
            .count()
    }

    /// Expire and purge all grace-window SPKs immediately (used in tests and explicit panic/rekey).
    pub fn purge_grace_spks(&mut self) -> Result<()> {
        self.previous_spks.clear();
        self.persist()
    }

    /// Ensure the OPK pool is at the target level and persist to `keys.db`.
    /// IDs are drawn from a CSPRNG to prevent observers from predicting which
    /// OPKs will be generated next, making selective-exhaustion attacks harder.
    pub fn refill_opks(&mut self) {
        let unissued_count = self
            .opks
            .keys()
            .filter(|id| !self.issued_opks.contains_key(id))
            .count();
        let target_unissued = OPK_POOL_TARGET as usize;
        if unissued_count >= target_unissued || self.opks.len() >= MAX_OPK_POOL_SIZE {
            return;
        }
        let needed = (target_unissued - unissued_count)
            .min(MAX_OPK_POOL_SIZE.saturating_sub(self.opks.len()));
        for _ in 0..needed {
            let id = loop {
                let mut buf = [0u8; 4];
                rand::RngCore::fill_bytes(&mut OsRng, &mut buf);
                let candidate = u32::from_le_bytes(buf);
                if !self.opks.contains_key(&candidate) {
                    break candidate;
                }
            };
            self.opks.insert(id, OneTimePreKey::generate(id));
        }
        if needed > 0 {
            if let Err(e) = self.persist() {
                tracing::warn!("[prekeys] failed to persist refilled OPK pool: {}", e);
            }
        }
    }

    /// Reserve a fresh, previously unissued OPK for inclusion in a contact card or
    /// public bundle so repeated calls do NOT hand out the exact same OPK to multiple
    /// peers. The OPK secret stays in `self.opks` until actually consumed by X3DH.
    pub fn reserve_opk(&mut self) -> Option<([u8; 32], u32)> {
        let unissued_id = self
            .opks
            .keys()
            .copied()
            .find(|id| !self.issued_opks.contains_key(id));

        let chosen_id = match unissued_id {
            Some(id) => id,
            None => {
                // All currently held OPKs have already been handed out — try refilling first.
                self.refill_opks();
                if let Some(fresh_id) = self
                    .opks
                    .keys()
                    .copied()
                    .find(|id| !self.issued_opks.contains_key(id))
                {
                    fresh_id
                } else {
                    // Pool hit MAX_OPK_POOL_SIZE with all keys issued: reuse least-recently-issued.
                    self.issued_opks
                        .iter()
                        .filter(|(id, _)| self.opks.contains_key(id))
                        .min_by_key(|(_, &ts)| ts)
                        .map(|(&id, _)| id)
                        .or_else(|| self.opks.keys().next().copied())?
                }
            }
        };

        let public = self.opks.get(&chosen_id)?.public;
        self.issued_opks.insert(chosen_id, now_secs());

        // Proactively keep unissued pool healthy.
        let remaining_unissued = self
            .opks
            .keys()
            .filter(|id| !self.issued_opks.contains_key(id))
            .count();
        if remaining_unissued < 10 && self.opks.len() < MAX_OPK_POOL_SIZE {
            self.refill_opks();
        } else if let Err(e) = self.persist() {
            tracing::warn!("[prekeys] failed to persist OPK reservation: {}", e);
        }

        Some((public, chosen_id))
    }

    /// Peek at a one-time pre-key secret by ID without removing it.
    /// Used during transactional X3DH decryption so an unauthenticated packet
    /// cannot exhaust OPKs before the inner message signature is verified.
    pub fn peek_opk_secret(&self, id: u32) -> Option<Zeroizing<[u8; 32]>> {
        self.opks.get(&id).map(|opk| Zeroizing::new(opk.secret))
    }

    /// Consume and return a one-time pre-key by ID (called when Bob commits an incoming X3DH).
    /// Immediately persists the removal to `keys.db` so restarts cannot allow OPK reuse.
    pub fn consume_opk(&mut self, id: u32) -> Option<OneTimePreKey> {
        self.issued_opks.remove(&id);
        let removed = self.opks.remove(&id);
        if removed.is_some() {
            if let Err(e) = self.persist() {
                tracing::warn!("[prekeys] failed to persist OPK consumption: {}", e);
            }
        }
        removed
    }

    /// Returns the current signed pre-key as a public X25519 key.
    pub fn spk_public(&self) -> [u8; 32] {
        self.spk.public
    }

    /// Returns the current signed pre-key secret for X3DH receive.
    pub fn spk_secret(&self) -> StaticSecret {
        StaticSecret::from(self.spk.secret)
    }

    /// Build a `PreKeyBundle` for publication to the DHT.
    /// If `include_opk` is true and the pool is non-empty, attach one OPK.
    pub fn build_bundle(&self, ik_public: [u8; 32], include_opk: bool) -> PreKeyBundle {
        let (opk_public, opk_id) = if include_opk {
            if let Some(opk) = self.opks.values().next() {
                (Some(opk.public), Some(opk.id))
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };

        PreKeyBundle {
            ik_public,
            spk_public: self.spk.public,
            spk_signature: self.spk.signature.clone(),
            opk_public,
            opk_id,
            pq_spk_public: None,
            pq_spk_signature: None,
        }
    }

    /// How many OPKs remain in the pool.
    pub fn opk_count(&self) -> usize {
        self.opks.len()
    }

    /// Peek at the first available OPK without consuming it.
    /// Returns `(public_bytes, id)` or `None` if the pool is empty.
    pub fn opks_peek_first(&self) -> Option<([u8; 32], u32)> {
        self.opks.values().next().map(|opk| (opk.public, opk.id))
    }

    /// Convenience: build a bundle using the identity's DH public key and
    /// identity-level SPK (deterministically derived from signing seed).
    /// Use this when the identity is available — it ensures `decrypt_from`
    /// on the remote side can use `identity.spk_secret` to verify.
    pub fn signed_prekey_bundle(&self, identity: &crate::identity::Identity) -> PreKeyBundle {
        let ik_public = x25519_dalek::PublicKey::from(&identity.dh_key).to_bytes();
        let (opk_public, opk_id) = if let Some(opk) = self.opks.values().next() {
            (Some(opk.public), Some(opk.id))
        } else {
            (None, None)
        };
        PreKeyBundle {
            ik_public,
            spk_public: identity.spk_public(),
            spk_signature: identity.spk_signature(),
            opk_public,
            opk_id,
            pq_spk_public: Some(identity.pq_spk_public().0),
            pq_spk_signature: Some(identity.pq_spk_signature()),
        }
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initial_pool_size() {
        let sk = SigningKey::generate(&mut OsRng);
        let mgr = PreKeyManager::new(&sk);
        assert_eq!(mgr.opk_count(), OPK_POOL_TARGET as usize);
    }

    #[test]
    fn consume_opk() {
        let sk = SigningKey::generate(&mut OsRng);
        let mut mgr = PreKeyManager::new(&sk);
        let id = *mgr.opks.keys().next().unwrap();
        let opk = mgr.consume_opk(id).unwrap();
        assert_eq!(opk.id, id);
        assert_eq!(mgr.opk_count(), (OPK_POOL_TARGET - 1) as usize);
        assert!(mgr.consume_opk(id).is_none());
    }
}
