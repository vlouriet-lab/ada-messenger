//! Relay node support for offline message delivery
//!
//! When a recipient peer is offline, the sender deposits a sealed (encrypted)
//! message envelope at a relay node. The relay holds it until the recipient
//! comes online and retrieves it. This provides asynchronous delivery without
//! any relay node being able to read the message content.

use crate::error::{ADAError, Result};
use crate::storage::KeyValueStore;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const OFFLINE_QUEUE_KV_KEY: &str = "ada/offline_queue.v1";

/// Offline message TTL shared by the sender queue and the receiver's acceptance window.
pub const OFFLINE_MESSAGE_TTL_SECS: u64 = 48 * 3600;
/// Maximum messages queued per recipient
const MAX_QUEUE_PER_PEER: usize = 500;

pub fn next_offline_expiry_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_add(OFFLINE_MESSAGE_TTL_SECS)
}

/// A sealed (fully encrypted) message stored by a relay node.
/// The relay cannot read the message — it only knows the recipient's PeerId.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SealedMessage {
    /// Opaque 16-byte message ID (set by sender)
    pub message_id: [u8; 16],
    /// Intended recipient
    pub recipient_id: [u8; 32],
    /// Encrypted WireEnvelope bytes (opaque to relay)
    pub payload: Vec<u8>,
    /// Unix timestamp after which the relay MAY discard this message
    pub expires_at: u64,
    /// Number of relay hops traversed so far (anti-loop)
    pub hops: u32,
}

impl SealedMessage {
    /// Create a new SealedMessage with the default TTL
    pub fn new(recipient_id: [u8; 32], payload: Vec<u8>) -> Self {
        let mut message_id = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut message_id);
        let expires_at = next_offline_expiry_ts();
        SealedMessage {
            message_id,
            recipient_id,
            payload,
            expires_at,
            hops: 0,
        }
    }

    /// Whether this message has exceeded its TTL
    pub fn is_expired(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        now >= self.expires_at
    }
}

/// In-process relay manager (used both by relay nodes and as a local offline-message
/// buffer before network transmission is re-established).
pub struct RelayManager {
    /// Random delivery token -> queued offline messages.
    /// The token is exchanged in-band (via X3DH initial handshake) so the
    /// relay cannot link a token to a recipient's public identity.
    token_queues: RwLock<HashMap<[u8; 32], Vec<SealedMessage>>>,
    /// Encrypted SQLCipher KV store (preferred — replaces plaintext `offline_queue.bin`).
    kv_store: Option<Arc<KeyValueStore>>,
    /// Legacy plaintext file path (only used by standalone tests / one-time migration).
    storage_path: Option<std::path::PathBuf>,
    /// Set to `true` when the queue has been modified since the last `save_to_disk`.
    dirty: std::sync::atomic::AtomicBool,
}

fn secure_wipe_file(path: &std::path::Path) {
    if let Ok(meta) = std::fs::metadata(path) {
        let len = meta.len() as usize;
        if len > 0 {
            if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
                use std::io::Write;
                let zeros = vec![0u8; len.min(64 * 1024)];
                let mut remaining = len;
                while remaining > 0 {
                    let n = remaining.min(zeros.len());
                    if f.write_all(&zeros[..n]).is_err() {
                        break;
                    }
                    remaining -= n;
                }
                let _ = f.sync_all();
            }
        }
    }
    let _ = std::fs::remove_file(path);
}

impl RelayManager {
    pub fn new() -> Self {
        RelayManager {
            token_queues: RwLock::new(HashMap::new()),
            kv_store: None,
            storage_path: None,
            dirty: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Create backed by encrypted SQLCipher `KeyValueStore` (`keys.db`).
    /// Migrates and securely wipes any legacy plaintext `offline_queue.bin` if present.
    pub fn with_kv(kv: Arc<KeyValueStore>, legacy_file_path: Option<std::path::PathBuf>) -> Self {
        let mut mgr = RelayManager {
            token_queues: RwLock::new(HashMap::new()),
            kv_store: Some(kv),
            storage_path: None,
            dirty: std::sync::atomic::AtomicBool::new(false),
        };
        mgr.load_from_kv(legacy_file_path.as_deref());
        mgr
    }

    /// Create with file persistence (tests / standalone relay).
    pub fn with_storage(path: std::path::PathBuf) -> Self {
        let mut mgr = RelayManager {
            token_queues: RwLock::new(HashMap::new()),
            kv_store: None,
            storage_path: Some(path.clone()),
            dirty: std::sync::atomic::AtomicBool::new(false),
        };
        mgr.load_from_disk();
        mgr
    }

    fn save_to_disk(&self) {
        match bincode::serialize(&*self.token_queues.read()) {
            Ok(bytes) => {
                if let Some(kv) = &self.kv_store {
                    if let Err(e) = kv.set(OFFLINE_QUEUE_KV_KEY, bytes) {
                        tracing::error!("relay: failed to persist offline queue to SQLCipher KV: {}", e);
                    }
                    return;
                }
                if let Some(path) = &self.storage_path {
                    if let Err(e) = std::fs::write(path, bytes) {
                        tracing::error!("relay: failed to persist offline queue: {}", e);
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Failed to serialize relay queues: {}", e);
            }
        }
    }

    pub fn flush_if_dirty(&self) {
        if self.dirty.swap(false, std::sync::atomic::Ordering::AcqRel) {
            self.save_to_disk();
        }
    }

    fn load_from_kv(&mut self, legacy_file_path: Option<&std::path::Path>) {
        if let Some(kv) = &self.kv_store {
            if let Some(bytes) = kv.get(OFFLINE_QUEUE_KV_KEY) {
                if let Ok(queues) =
                    bincode::deserialize::<HashMap<[u8; 32], Vec<SealedMessage>>>(&bytes)
                {
                    *self.token_queues.get_mut() = queues;
                    tracing::info!("Loaded offline message queues from encrypted SQLCipher KV");
                }
            }
            // One-time migration from legacy plaintext offline_queue.bin -> keys.db + secure wipe
            if let Some(legacy_path) = legacy_file_path {
                if legacy_path.is_file() {
                    if let Ok(bytes) = std::fs::read(legacy_path) {
                        if let Ok(legacy_queues) =
                            bincode::deserialize::<HashMap<[u8; 32], Vec<SealedMessage>>>(&bytes)
                        {
                            let mut merged = self.token_queues.write();
                            for (tok, msgs) in legacy_queues {
                                merged.entry(tok).or_default().extend(msgs);
                            }
                            drop(merged);
                            self.save_to_disk();
                            tracing::info!("Migrated legacy offline_queue.bin into SQLCipher KV");
                        }
                    }
                    secure_wipe_file(legacy_path);
                }
            }
        }
    }

    fn load_from_disk(&mut self) {
        if let Some(path) = &self.storage_path {
            if let Ok(bytes) = std::fs::read(path) {
                match bincode::deserialize::<HashMap<[u8; 32], Vec<SealedMessage>>>(&bytes) {
                    Ok(queues) => {
                        *self.token_queues.get_mut() = queues;
                        tracing::info!("Loaded offline message queues from disk");
                    }
                    Err(e) => tracing::warn!("Failed to deserialize relay queues: {}", e),
                }
            }
        }
    }

    /// Evict all expired messages across all queues
    pub fn evict_expired(&self) {
        let mut tq = self.token_queues.write();
        let old_len = tq.values().map(|q| q.len()).sum::<usize>();
        for queue in tq.values_mut() {
            queue.retain(|m| !m.is_expired());
        }
        tq.retain(|_, q| !q.is_empty());
        let new_len = tq.values().map(|q| q.len()).sum::<usize>();
        drop(tq);

        if old_len != new_len {
            self.save_to_disk();
        }
    }

    // ── Token-based offline delivery (privacy-preserving) ─────────────────

    /// Deposit a message under a per-contact delivery token.
    ///
    /// The token is a random 32-byte value exchanged in-band during the first
    /// X3DH handshake.  The relay stores the blob without knowing the
    /// recipient's identity — only the token is visible in the index.
    ///
    /// This method only marks the queue as dirty instead of writing to disk
    /// immediately.  The periodic maintenance loop calls `flush_if_dirty()` to
    /// batch multiple enqueues into a single disk write.
    pub fn enqueue_offline(&self, token: [u8; 32], msg: SealedMessage) -> Result<()> {
        let mut tq = self.token_queues.write();
        let queue = tq.entry(token).or_default();
        if queue.len() >= MAX_QUEUE_PER_PEER {
            return Err(ADAError::Network("Relay token queue full".into()));
        }
        queue.push(msg);
        drop(tq);
        self.dirty.store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// Retrieve and remove all messages stored under a delivery token.
    /// Called by the recipient when they come online or on app resume.
    pub fn drain_offline(&self, token: &[u8; 32]) -> Vec<SealedMessage> {
        let drained = self.token_queues.write().remove(token).unwrap_or_default();
        if !drained.is_empty() {
            self.save_to_disk();
        }
        drained
    }

    /// Number of offline messages queued under a token.
    pub fn offline_count(&self, token: &[u8; 32]) -> usize {
        self.token_queues
            .read()
            .get(token)
            .map(|q| q.len())
            .unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enqueue_and_drain_offline() {
        let relay = RelayManager::new();
        let token = [1u8; 32];
        let msg = SealedMessage::new([2u8; 32], b"encrypted data".to_vec());

        relay.enqueue_offline(token, msg).unwrap();
        assert_eq!(relay.offline_count(&token), 1);

        let drained = relay.drain_offline(&token);
        assert_eq!(drained.len(), 1);
        assert_eq!(relay.offline_count(&token), 0);
    }
}
