//! Sender Keys protocol for group messaging
//!
//! Each group member has a "sender key" — a symmetric ratchet chain key.
//! Messages are encrypted once with the sender key and broadcast.
//! New members receive the current sender key via pairwise E2E channels.
//! When a member leaves, all remaining members rotate their keys.

use crate::crypto::symmetric::{
    decrypt, encrypt, generate_key, hkdf_derive_32, EncryptedData,
};
use crate::error::{ADAError, Result};
use crate::identity::PeerId;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

#[allow(dead_code)]
const SENDER_KEY_INFO: &[u8] = b"ADA-SenderKey-v1";
/// Domain tag for `SenderKeyMessage` Ed25519 signature (binds group_id + sender + iteration + ciphertext).
const SKM_SIGN_PREFIX: &[u8] = b"ADA-SKM-v2:";
/// Maximum forward lookahead steps per single group message.
const MAX_GROUP_LOOKAHEAD: u32 = 1000;
/// Hard global cap on buffered out-of-order message keys per sender in a group.
const MAX_BUFFERED_GROUP_KEYS: usize = 1024;

/// Build the canonical Ed25519 signing payload for a [`SenderKeyMessage`].
fn skm_sign_payload(
    group_id: &[u8; 16],
    sender: &[u8; 32],
    iteration: u32,
    ciphertext: &EncryptedData,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(
        SKM_SIGN_PREFIX.len() + 16 + 32 + 4 + ciphertext.nonce.len() + ciphertext.ciphertext.len(),
    );
    buf.extend_from_slice(SKM_SIGN_PREFIX);
    buf.extend_from_slice(group_id);
    buf.extend_from_slice(sender);
    buf.extend_from_slice(&iteration.to_le_bytes());
    buf.extend_from_slice(&ciphertext.nonce);
    buf.extend_from_slice(&ciphertext.ciphertext);
    buf
}

/// A sender's key state for a specific group
#[derive(Serialize, Deserialize, ZeroizeOnDrop)]
pub struct SenderKey {
    /// Group ID
    #[zeroize(skip)]
    pub group_id: [u8; 16],
    /// Owner of this sender key
    #[zeroize(skip)]
    pub sender: PeerId,
    /// Current chain key
    pub chain_key: [u8; 32],
    /// Current chain iteration (for ordering)
    pub iteration: u32,
    /// Signature key for sender authentication
    pub signing_key: [u8; 32],
    #[zeroize(skip)]
    pub signing_public: [u8; 32],
    /// Monotonically increasing key-rotation epoch (anti-rollback).
    #[serde(default)]
    #[zeroize(skip)]
    pub epoch: u64,
}

impl SenderKey {
    /// Generate a new sender key at epoch 1.
    pub fn generate(group_id: [u8; 16], sender: PeerId) -> Self {
        Self::generate_with_epoch(group_id, sender, 1)
    }

    /// Generate a new sender key with an explicit rotation epoch.
    pub fn generate_with_epoch(group_id: [u8; 16], sender: PeerId, epoch: u64) -> Self {
        use ed25519_dalek::SigningKey;
        let chain_key = generate_key();
        let signing = SigningKey::generate(&mut OsRng);
        SenderKey {
            group_id,
            sender,
            chain_key,
            iteration: 0,
            signing_key: signing.to_bytes(),
            signing_public: *signing.verifying_key().as_bytes(),
            epoch: epoch.max(1),
        }
    }

    /// Advance the ratchet and return message key
    pub fn advance(&mut self) -> Result<Zeroizing<[u8; 32]>> {
        let next_iter = self
            .iteration
            .checked_add(1)
            .ok_or_else(|| ADAError::Crypto("SenderKey iteration overflow — rotation required".into()))?;
        let message_key = Zeroizing::new(hkdf_derive_32(&self.chain_key, None, b"ada-sender-msg"));
        let new_chain_key =
            Zeroizing::new(hkdf_derive_32(&self.chain_key, None, b"ada-sender-chain"));

        self.chain_key.zeroize();
        self.chain_key = *new_chain_key;
        self.iteration = next_iter;
        Ok(message_key)
    }

    /// Encrypt a group message
    pub fn encrypt_message(&mut self, plaintext: &[u8], aad: &[u8]) -> Result<SenderKeyMessage> {
        let iteration = self.iteration;
        let mk = self.advance()?;
        let ciphertext = encrypt(mk.as_slice(), plaintext, Some(aad))?;

        use ed25519_dalek::{Signer, SigningKey};
        let sk = SigningKey::from_bytes(&self.signing_key);
        let to_sign = skm_sign_payload(&self.group_id, &self.sender.0, iteration, &ciphertext);
        let sig = sk.sign(&to_sign).to_bytes().to_vec();

        Ok(SenderKeyMessage {
            sender: self.sender.clone(),
            group_id: self.group_id,
            iteration,
            ciphertext,
            signing_public: self.signing_public,
            signature: sig,
        })
    }
}

/// Encrypted group message using sender keys
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SenderKeyMessage {
    pub sender: PeerId,
    pub group_id: [u8; 16],
    pub iteration: u32,
    pub ciphertext: EncryptedData,
    pub signing_public: [u8; 32],
    pub signature: Vec<u8>,
}

impl SenderKeyMessage {
    /// Verify sender authenticity (binds group_id, sender, iteration, nonce, ciphertext).
    pub fn verify(&self) -> Result<()> {
        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
        let vk = VerifyingKey::from_bytes(&self.signing_public)
            .map_err(|e| ADAError::Crypto(e.to_string()))?;
        let sig_bytes: [u8; 64] = self
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| ADAError::InvalidSignature)?;
        let sig = Signature::from_bytes(&sig_bytes);
        let to_verify =
            skm_sign_payload(&self.group_id, &self.sender.0, self.iteration, &self.ciphertext);
        vk.verify(&to_verify, &sig)
            .map_err(|_| ADAError::InvalidSignature)
    }
}

/// Serializable form of a sender key for distribution to group members
#[derive(Clone, Debug, Serialize, Deserialize, ZeroizeOnDrop)]
pub struct SenderKeyDistribution {
    pub group_id: [u8; 16],
    #[zeroize(skip)]
    pub sender: PeerId,
    pub chain_key: [u8; 32],
    pub iteration: u32,
    pub signing_public: [u8; 32],
    #[serde(default)]
    #[zeroize(skip)]
    pub epoch: u64,
}

/// A session holding sender keys for all group members
#[derive(Serialize, Deserialize)]
pub struct SenderKeySession {
    group_id: [u8; 16],
    /// Our own sender key for this group
    our_key: Option<SenderKey>,
    /// Received sender keys from other members
    received_keys: HashMap<PeerId, SenderKeyState>,
}

#[derive(Serialize, Deserialize)]
struct SenderKeyState {
    chain_key: [u8; 32],
    iteration: u32,
    signing_public: [u8; 32],
    #[serde(default)]
    epoch: u64,
    /// Buffered future message keys (capped at `MAX_BUFFERED_GROUP_KEYS`)
    buffered: HashMap<u32, [u8; 32]>,
}

impl Drop for SenderKeyState {
    fn drop(&mut self) {
        self.chain_key.zeroize();
        for (_, mut key) in self.buffered.drain() {
            key.zeroize();
        }
    }
}

impl SenderKeySession {
    pub fn new(group_id: [u8; 16]) -> Self {
        SenderKeySession {
            group_id,
            our_key: None,
            received_keys: HashMap::new(),
        }
    }

    /// Initialize our own sender key (preserving monotonic epoch if rotating).
    pub fn init_sender_key(&mut self, our_peer_id: PeerId) -> SenderKeyDistribution {
        let next_epoch = self
            .our_key
            .as_ref()
            .map(|k| k.epoch.saturating_add(1))
            .unwrap_or(1);
        let sk = SenderKey::generate_with_epoch(self.group_id, our_peer_id.clone(), next_epoch);
        let dist = SenderKeyDistribution {
            group_id: self.group_id,
            sender: our_peer_id,
            chain_key: sk.chain_key,
            iteration: sk.iteration,
            signing_public: sk.signing_public,
            epoch: sk.epoch,
        };
        self.our_key = Some(sk);
        dist
    }

    /// Install a received sender key distribution with group_id & anti-rollback enforcement.
    pub fn install_sender_key(&mut self, dist: SenderKeyDistribution) -> Result<()> {
        if dist.group_id != self.group_id {
            return Err(ADAError::Group(
                "SenderKeyDistribution group_id mismatch".into(),
            ));
        }
        let incoming_epoch = dist.epoch.max(1);
        if let Some(existing) = self.received_keys.get(&dist.sender) {
            let existing_epoch = existing.epoch.max(1);
            if incoming_epoch < existing_epoch {
                return Err(ADAError::Crypto(
                    "SenderKey rollback rejected: older epoch".into(),
                ));
            }
            if incoming_epoch == existing_epoch {
                if dist.signing_public == existing.signing_public
                    && dist.iteration == existing.iteration
                    && dist.chain_key == existing.chain_key
                {
                    // Idempotent re-install of the identical distribution.
                    return Ok(());
                }
                if dist.signing_public == existing.signing_public
                    && dist.iteration < existing.iteration
                {
                    return Err(ADAError::Crypto(
                        "SenderKey rollback rejected: older iteration in same epoch".into(),
                    ));
                }
            }
        }
        self.received_keys.insert(
            dist.sender.clone(),
            SenderKeyState {
                chain_key: dist.chain_key,
                iteration: dist.iteration,
                signing_public: dist.signing_public,
                epoch: incoming_epoch,
                buffered: HashMap::new(),
            },
        );
        Ok(())
    }

    /// Remove and zeroize a departed member's sender key state.
    pub fn remove_peer_key(&mut self, peer: &PeerId) {
        self.received_keys.remove(peer);
    }

    /// Encrypt a message to the group
    pub fn encrypt(&mut self, plaintext: &[u8], aad: &[u8]) -> Result<SenderKeyMessage> {
        let key = self
            .our_key
            .as_mut()
            .ok_or(ADAError::Crypto("No sender key initialized".into()))?;
        key.encrypt_message(plaintext, aad)
    }

    /// Decrypt a message from another group member
    pub fn decrypt(&mut self, msg: &SenderKeyMessage, aad: &[u8]) -> Result<Vec<u8>> {
        if msg.group_id != self.group_id {
            return Err(ADAError::Group("SenderKeyMessage group_id mismatch".into()));
        }
        let state = self
            .received_keys
            .get_mut(&msg.sender)
            .ok_or(ADAError::Crypto("No sender key for this peer".into()))?;

        // Enforce that message's signing public key matches the installed public key for this sender
        if msg.signing_public != state.signing_public {
            return Err(ADAError::Crypto(
                "Sender key signing public mismatch: untrusted signing key".into(),
            ));
        }

        msg.verify()?;

        // Check if we have a buffered key for this iteration
        if let Some(mk) = state.buffered.get(&msg.iteration) {
            let plaintext = decrypt(mk, &msg.ciphertext, Some(aad))?;
            if let Some(mut used) = state.buffered.remove(&msg.iteration) {
                used.zeroize();
            }
            return Ok(plaintext);
        }

        // Advance chain to reach the needed iteration
        if msg.iteration < state.iteration {
            return Err(ADAError::Crypto("Message iteration in the past".into()));
        }

        if msg.iteration > state.iteration.saturating_add(MAX_GROUP_LOOKAHEAD) {
            return Err(ADAError::Crypto("Too many skipped group messages".into()));
        }

        // Advance and buffer intermediate keys without mutating state yet
        let mut temp_buffered: Vec<(u32, Zeroizing<[u8; 32]>)> = Vec::new();
        let mut cur_ck = Zeroizing::new(state.chain_key);
        let mut cur_iter = state.iteration;

        while cur_iter < msg.iteration {
            let mk = Zeroizing::new(hkdf_derive_32(cur_ck.as_slice(), None, b"ada-sender-msg"));
            let new_ck =
                Zeroizing::new(hkdf_derive_32(cur_ck.as_slice(), None, b"ada-sender-chain"));
            temp_buffered.push((cur_iter, mk));
            cur_ck = new_ck;
            cur_iter = cur_iter
                .checked_add(1)
                .ok_or_else(|| ADAError::Crypto("Group message iteration overflow".into()))?;
        }

        // Target iteration: derive message key and next chain key
        let mk = Zeroizing::new(hkdf_derive_32(cur_ck.as_slice(), None, b"ada-sender-msg"));
        let next_ck = Zeroizing::new(hkdf_derive_32(cur_ck.as_slice(), None, b"ada-sender-chain"));
        let next_iter = cur_iter
            .checked_add(1)
            .ok_or_else(|| ADAError::Crypto("Group message iteration overflow".into()))?;

        // Attempt decryption FIRST before committing state mutations
        // (on Err, `temp_buffered`, `mk`, `cur_ck`, `next_ck` all auto-zeroize on drop).
        let plaintext = decrypt(mk.as_slice(), &msg.ciphertext, Some(aad))?;

        // Decryption succeeded: atomically advance state and store bounded buffered keys
        state.chain_key.zeroize();
        state.chain_key = *next_ck;
        state.iteration = next_iter;
        for (iter, key) in temp_buffered {
            state.buffered.insert(iter, *key);
        }
        // Enforce strict global cap on buffered keys by evicting oldest iterations first.
        while state.buffered.len() > MAX_BUFFERED_GROUP_KEYS {
            if let Some(min_iter) = state.buffered.keys().min().copied() {
                if let Some(mut evicted) = state.buffered.remove(&min_iter) {
                    evicted.zeroize();
                }
            } else {
                break;
            }
        }

        Ok(plaintext)
    }

    /// Get our current sender key distribution (for new members)
    pub fn our_distribution(&self) -> Option<SenderKeyDistribution> {
        let key = self.our_key.as_ref()?;
        Some(SenderKeyDistribution {
            group_id: self.group_id,
            sender: key.sender.clone(),
            chain_key: key.chain_key,
            iteration: key.iteration,
            signing_public: key.signing_public,
            epoch: key.epoch,
        })
    }

    /// Rotate our sender key (called when a member leaves)
    pub fn rotate_sender_key(&mut self, our_peer_id: PeerId) -> SenderKeyDistribution {
        self.init_sender_key(our_peer_id)
    }

    pub fn has_key_for(&self, peer: &PeerId) -> bool {
        self.received_keys.contains_key(peer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::Identity;

    #[test]
    fn test_sender_key_group_chat() {
        let alice_id = Identity::generate("Alice");
        let bob_id = Identity::generate("Bob");
        let group_id = [1u8; 16];

        let mut alice_session = SenderKeySession::new(group_id);
        let mut bob_session = SenderKeySession::new(group_id);

        // Alice initializes her sender key and shares with Bob
        let alice_dist = alice_session.init_sender_key(alice_id.peer_id.clone());
        bob_session.install_sender_key(alice_dist).unwrap();

        // Bob initializes his sender key and shares with Alice
        let bob_dist = bob_session.init_sender_key(bob_id.peer_id.clone());
        alice_session.install_sender_key(bob_dist).unwrap();

        // Alice sends a message
        let plaintext = b"Hello group!";
        let aad = b"group-aad";
        let msg = alice_session.encrypt(plaintext, aad).unwrap();

        // Bob decrypts it
        let decrypted = bob_session.decrypt(&msg, aad).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn test_sender_key_impersonation_prevented() {
        use ed25519_dalek::{Signer, SigningKey};

        let alice_id = Identity::generate("Alice");
        let _bob_id = Identity::generate("Bob");
        let group_id = [2u8; 16];

        let mut alice_session = SenderKeySession::new(group_id);
        let mut bob_session = SenderKeySession::new(group_id);

        let alice_dist = alice_session.init_sender_key(alice_id.peer_id.clone());
        bob_session.install_sender_key(alice_dist).unwrap();

        // Alice produces a valid message
        let plaintext = b"Genuine message from Alice";
        let aad = b"group-aad";
        let mut forged_msg = alice_session.encrypt(plaintext, aad).unwrap();

        // Mallory generates her own Ed25519 key and tries to sign on behalf of Alice
        let mallory_sk = SigningKey::generate(&mut OsRng);
        let mallory_pk = mallory_sk.verifying_key().to_bytes();

        let to_sign = skm_sign_payload(
            &forged_msg.group_id,
            &forged_msg.sender.0,
            forged_msg.iteration,
            &forged_msg.ciphertext,
        );
        let mallory_sig = mallory_sk.sign(&to_sign).to_bytes().to_vec();

        forged_msg.signing_public = mallory_pk;
        forged_msg.signature = mallory_sig;

        // Bob must reject the message because signing_public doesn't match Alice's installed key
        let res = bob_session.decrypt(&forged_msg, aad);
        assert!(res.is_err());

        // Cross-group relabeling must also fail signature verification
        let mut relabeled = alice_session.encrypt(plaintext, aad).unwrap();
        relabeled.group_id = [99u8; 16];
        assert!(relabeled.verify().is_err());
    }

    #[test]
    fn test_sender_key_epoch_rollback_and_buffer_cap() {
        let alice_id = Identity::generate("Alice");
        let group_id = [4u8; 16];

        let mut alice_session = SenderKeySession::new(group_id);
        let mut bob_session = SenderKeySession::new(group_id);

        let dist1 = alice_session.init_sender_key(alice_id.peer_id.clone());
        assert_eq!(dist1.epoch, 1);
        bob_session.install_sender_key(dist1.clone()).unwrap();

        let dist2 = alice_session.rotate_sender_key(alice_id.peer_id.clone());
        assert_eq!(dist2.epoch, 2);
        bob_session.install_sender_key(dist2).unwrap();

        // Installing older epoch 1 must be rejected as rollback
        assert!(bob_session.install_sender_key(dist1).is_err());

        // Advancing 1500 messages in two batches must cap buffered keys at MAX_BUFFERED_GROUP_KEYS
        for _ in 0..700 {
            let _ = alice_session.encrypt(b"skip", b"aad").unwrap();
        }
        let m700 = alice_session.encrypt(b"m700", b"aad").unwrap();
        assert_eq!(bob_session.decrypt(&m700, b"aad").unwrap(), b"m700");

        for _ in 0..700 {
            let _ = alice_session.encrypt(b"skip2", b"aad").unwrap();
        }
        let m1401 = alice_session.encrypt(b"m1401", b"aad").unwrap();
        assert_eq!(bob_session.decrypt(&m1401, b"aad").unwrap(), b"m1401");

        let state = bob_session.received_keys.get(&alice_id.peer_id).unwrap();
        assert!(
            state.buffered.len() <= MAX_BUFFERED_GROUP_KEYS,
            "buffered keys {} exceeded cap {}",
            state.buffered.len(),
            MAX_BUFFERED_GROUP_KEYS
        );
    }

    #[test]
    fn test_sender_key_corruption_preserves_state() {
        let alice_id = Identity::generate("Alice");
        let _bob_id = Identity::generate("Bob");
        let group_id = [3u8; 16];

        let mut alice_session = SenderKeySession::new(group_id);
        let mut bob_session = SenderKeySession::new(group_id);

        let alice_dist = alice_session.init_sender_key(alice_id.peer_id.clone());
        bob_session.install_sender_key(alice_dist).unwrap();

        // Alice sends message 0
        let msg0 = alice_session.encrypt(b"Message 0", b"aad").unwrap();

        // Alice sends message 1
        let msg1 = alice_session.encrypt(b"Message 1", b"aad").unwrap();

        // Tamper with msg0 ciphertext tag so AEAD fails
        let mut corrupted_msg0 = msg0.clone();
        if let Some(byte) = corrupted_msg0.ciphertext.ciphertext.first_mut() {
            *byte ^= 0xFF;
        }
        let res0 = bob_session.decrypt(&corrupted_msg0, b"aad");
        assert!(res0.is_err());

        // Now Bob receives valid msg1 (lookahead skip)
        let res1 = bob_session.decrypt(&msg1, b"aad");
        assert!(res1.is_ok());
        assert_eq!(res1.unwrap(), b"Message 1");
    }
}
