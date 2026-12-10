//! Double Ratchet Algorithm
//!
//! Implements the Signal Double Ratchet as described in:
//! https://signal.org/docs/specifications/doubleratchet/
//!
//! Each session between two peers has:
//! - A symmetric-key ratchet (sending chain + receiving chain)
//! - A Diffie-Hellman ratchet (rotates chain keys when new DH keys appear)
//!
//! Properties provided:
//! - Forward secrecy: compromising current keys doesn't expose past messages
//! - Break-in recovery: new DH ratchet steps restore security after compromise
//! - Out-of-order message tolerance: skipped message keys are stored up to MAX_SKIP

use crate::crypto::symmetric::{decrypt, encrypt, EncryptedData};
use crate::error::{ADAError, Result};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::{Zeroize, Zeroizing};

/// Maximum number of skipped message keys to store per ratchet state.
/// Prevents unbounded memory growth from very out-of-order or maliciously
/// gapped messages.  Lower than the original 1000 to limit memory use on
/// mobile (each slot = 32 B key + map overhead).
const MAX_SKIP: u32 = 256;

/// Global cap on the total number of skipped keys stored across all ratchet
/// steps in a single session.  When the map exceeds this size, the oldest
/// quarter of entries are evicted (LRU-approximated by insertion order via
/// iteration — good enough for mobile where this path is rarely hit).
const MAX_SKIPPED_KEYS_TOTAL: usize = 1024;

/// Root KDF constant (classical)
const ROOT_KDF_INFO: &[u8] = b"ADA-RootKDF-v1";
/// Root KDF constant (hybrid post-quantum)
const PQ_ROOT_KDF_INFO: &[u8] = b"ADA-PQ-RootKDF-v1";
/// Chain KDF constant
const CHAIN_KDF_INFO: &[u8] = b"ADA-ChainKDF-v1";
/// Message KDF constant
const MSG_KDF_INFO: &[u8] = b"ADA-MessageKDF-v1";

/// A header prepended to every ratchet-encrypted message.
/// The receiver uses it to advance the ratchet and derive the message key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MessageHeader {
    /// Sender's current DH ratchet public key
    pub dh_public: [u8; 32],
    /// Number of messages sent in the *previous* sending chain (for gap detection)
    pub prev_chain_len: u32,
    /// Message number within the current sending chain (0-indexed)
    pub message_number: u32,
    /// Optional PQ encapsulation public key (ML-KEM-768, 1184 bytes) advertised by sender
    /// on asymmetric ratchet steps.
    #[serde(default)]
    pub pq_ratchet_public: Option<Vec<u8>>,
    /// Optional PQ ciphertext (ML-KEM-768, 1088 bytes) encapsulated against recipient's
    /// previously advertised PQ ratchet key.
    #[serde(default)]
    pub pq_ratchet_ciphertext: Option<Vec<u8>>,
}

/// A complete ratchet-encrypted message (header + ciphertext).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RatchetMessage {
    pub header: MessageHeader,
    pub ciphertext: EncryptedData,
}

/// Persistent ratchet session state between two peers.
/// Must be stored encrypted at rest.
///
/// # Memory safety
/// A manual `Drop` impl zeroizes all sensitive key material, including the
/// `skipped_keys` HashMap values, which `ZeroizeOnDrop` cannot handle
/// automatically (HashMap<K,V> does not implement `Zeroize`).
#[derive(Serialize, Deserialize)]
pub struct RatchetState {
    // --- DH ratchet ---
    /// Our current DH ratchet secret key
    pub dh_self_secret: [u8; 32],
    /// Our current DH ratchet public key (derived from dh_self_secret)
    pub dh_self_public: [u8; 32],
    /// Remote peer's current DH ratchet public key
    pub dh_remote_public: [u8; 32],

    // --- Root key ---
    pub root_key: [u8; 32],

    // --- Sending chain ---
    pub sending_chain_key: [u8; 32],
    /// Index of the next message to send
    pub send_count: u32,

    // --- Receiving chain ---
    pub receiving_chain_key: [u8; 32],
    /// Index of the next expected incoming message
    pub recv_count: u32,

    // --- Previous sending chain length (for gap detection on receiver) ---
    pub prev_send_count: u32,

    // --- Skipped message keys: (dh_public_hex, message_number) -> message_key ---
    // Values are sensitive key material; zeroized in our Drop impl.
    pub skipped_keys: HashMap<(String, u32), [u8; 32]>,

    /// Insertion-order FIFO queue for deterministic oldest-first eviction of `skipped_keys`.
    /// Marked `serde(skip)` to preserve existing bincode serialization layout.
    #[serde(skip)]
    skipped_key_order: VecDeque<(String, u32)>,

    // --- Whether we have performed the initial DH step ---
    pub initialised: bool,

    // --- Hybrid PQ Ratchet extensions (SPQR) ---
    #[serde(default)]
    pub pq_enabled: bool,
    #[serde(default)]
    pub pq_self_secret: Option<crate::crypto::pq::MlKem768SecretKey>,
    #[serde(default)]
    pub pq_self_public: Option<crate::crypto::pq::MlKem768PublicKey>,
    #[serde(default)]
    pub pq_remote_public: Option<crate::crypto::pq::MlKem768PublicKey>,
    /// Current PQ ciphertext to include on outgoing messages of this ratchet generation
    #[serde(default)]
    pub current_pq_ciphertext: Option<Vec<u8>>,
    /// Current PQ public key to include on outgoing messages of this ratchet generation
    #[serde(default)]
    pub current_pq_public: Option<Vec<u8>>,
}

/// Manual `Drop` that explicitly zeroizes all sensitive key bytes including
/// the values stored inside `skipped_keys`.
impl Drop for RatchetState {
    fn drop(&mut self) {
        self.dh_self_secret.zeroize();
        self.root_key.zeroize();
        self.sending_chain_key.zeroize();
        self.receiving_chain_key.zeroize();
        for v in self.skipped_keys.values_mut() {
            v.zeroize();
        }
        self.skipped_keys.clear();
        if let Some(mut sec) = self.pq_self_secret.take() {
            sec.zeroize();
        }
    }
}

/// Manual `Clone` implementation for RatchetState.
impl Clone for RatchetState {
    fn clone(&self) -> Self {
        RatchetState {
            dh_self_secret:        self.dh_self_secret,
            dh_self_public:        self.dh_self_public,
            dh_remote_public:      self.dh_remote_public,
            root_key:              self.root_key,
            sending_chain_key:     self.sending_chain_key,
            send_count:            self.send_count,
            receiving_chain_key:   self.receiving_chain_key,
            recv_count:            self.recv_count,
            prev_send_count:       self.prev_send_count,
            skipped_keys:          self.skipped_keys.clone(),
            skipped_key_order:     self.skipped_key_order.clone(),
            initialised:           self.initialised,
            pq_enabled:            self.pq_enabled,
            pq_self_secret:        self.pq_self_secret.clone(),
            pq_self_public:        self.pq_self_public.clone(),
            pq_remote_public:      self.pq_remote_public.clone(),
            current_pq_ciphertext: self.current_pq_ciphertext.clone(),
            current_pq_public:     self.current_pq_public.clone(),
        }
    }
}

impl RatchetState {
    /// Initialise ratchet as the session *initiator* (Alice) in classical mode.
    pub fn init_sender(shared_secret: [u8; 32], their_ratchet_public: [u8; 32]) -> Self {
        Self::init_sender_pq(shared_secret, their_ratchet_public, None)
            .expect("classical init_sender without PQ cannot fail")
    }

    /// Initialise ratchet as the session *initiator* (Alice) with optional hybrid PQ ratchet (SPQR).
    pub fn init_sender_pq(
        shared_secret: [u8; 32],
        their_ratchet_public: [u8; 32],
        their_pq_ratchet_public: Option<crate::crypto::pq::MlKem768PublicKey>,
    ) -> Result<Self> {
        // Generate our first DH ratchet key pair
        let dh_self_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let dh_self_public = PublicKey::from(&dh_self_secret).to_bytes();

        // Perform the first DH step
        let dh_out = dh_self_secret.diffie_hellman(&PublicKey::from(their_ratchet_public));

        // If remote peer supports PQ, encapsulate and prepare sender's PQ keys
        let (pq_enabled, pq_self_sec, pq_self_pub, pending_pq_pub, pending_pq_ct, pq_ss) =
            if let Some(ref remote_pq) = their_pq_ratchet_public {
                let (alice_pq_pub, alice_pq_sec) = crate::crypto::pq::MlKem768::keygen()?;
                let (ct, ss) = crate::crypto::pq::MlKem768::encapsulate(remote_pq)?;
                (
                    true,
                    Some(alice_pq_sec),
                    Some(alice_pq_pub.clone()),
                    Some(alice_pq_pub.0),
                    Some(ct.0),
                    Some(Zeroizing::new(ss.0)),
                )
            } else {
                (false, None, None, None, None, None)
            };

        // Derive root key and sending chain key from the shared secret + DH output (+ optional PQ secret)
        let (root_key, sending_ck) = kdf_rk_hybrid(
            &shared_secret,
            dh_out.as_bytes(),
            pq_ss.as_ref().map(|s| s.as_slice()),
        );

        Ok(RatchetState {
            dh_self_secret: dh_self_secret.to_bytes(),
            dh_self_public,
            dh_remote_public: their_ratchet_public,
            root_key,
            sending_chain_key: sending_ck,
            send_count: 0,
            receiving_chain_key: [0u8; 32],
            recv_count: 0,
            prev_send_count: 0,
            skipped_keys: HashMap::new(),
            skipped_key_order: VecDeque::new(),
            initialised: true,
            pq_enabled,
            pq_self_secret: pq_self_sec,
            pq_self_public: pq_self_pub,
            pq_remote_public: their_pq_ratchet_public,
            current_pq_ciphertext: pending_pq_ct,
            current_pq_public: pending_pq_pub,
        })
    }

    /// Initialise ratchet as the session *responder* (Bob) in classical mode.
    pub fn init_receiver(shared_secret: [u8; 32], our_ratchet_secret: [u8; 32]) -> Self {
        Self::init_receiver_pq(shared_secret, our_ratchet_secret, None, None)
    }

    /// Initialise ratchet as the session *responder* (Bob) with optional hybrid PQ ratchet (SPQR).
    pub fn init_receiver_pq(
        shared_secret: [u8; 32],
        our_ratchet_secret: [u8; 32],
        our_pq_secret: Option<crate::crypto::pq::MlKem768SecretKey>,
        our_pq_public: Option<crate::crypto::pq::MlKem768PublicKey>,
    ) -> Self {
        let our_public = PublicKey::from(&StaticSecret::from(our_ratchet_secret)).to_bytes();
        let pq_enabled = our_pq_secret.is_some();
        RatchetState {
            dh_self_secret: our_ratchet_secret,
            dh_self_public: our_public,
            dh_remote_public: [0u8; 32],
            root_key: shared_secret,
            sending_chain_key: [0u8; 32],
            send_count: 0,
            receiving_chain_key: [0u8; 32],
            recv_count: 0,
            prev_send_count: 0,
            skipped_keys: HashMap::new(),
            skipped_key_order: VecDeque::new(),
            initialised: false,
            pq_enabled,
            pq_self_secret: our_pq_secret,
            pq_self_public: our_pq_public,
            pq_remote_public: None,
            current_pq_ciphertext: None,
            current_pq_public: None,
        }
    }

    /// Encrypt `plaintext` and advance the sending chain.
    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<RatchetMessage> {
        self.encrypt_with_ad(plaintext, &[])
    }

    /// Encrypt `plaintext` binding optional external associated data `ad` (e.g. X3DH `IK_A || IK_B`).
    pub fn encrypt_with_ad(&mut self, plaintext: &[u8], ad: &[u8]) -> Result<RatchetMessage> {
        let next_send_count = self
            .send_count
            .checked_add(1)
            .ok_or_else(|| ADAError::Crypto("Double Ratchet send_count overflow".into()))?;

        // Advance sending chain → get message key
        let (new_ck, mut mk) = kdf_ck(&self.sending_chain_key);
        let header = MessageHeader {
            dh_public: self.dh_self_public,
            prev_chain_len: self.prev_send_count,
            message_number: self.send_count,
            pq_ratchet_public: self.current_pq_public.clone(),
            pq_ratchet_ciphertext: self.current_pq_ciphertext.clone(),
        };

        // Use the header bytes + optional external AD as AAD for authenticated encryption.
        let aad = header_aad_with_ad(&header, ad);
        let result = encrypt(&mk, plaintext, Some(&aad));
        mk.zeroize(); // zero regardless of success/failure
        let ciphertext = result?;

        // Commit state mutations only after encryption succeeds.
        self.sending_chain_key.zeroize();
        self.sending_chain_key = new_ck;
        self.send_count = next_send_count;

        Ok(RatchetMessage { header, ciphertext })
    }

    /// Decrypt a received `RatchetMessage` and advance the receiving ratchet.
    pub fn decrypt(&mut self, msg: &RatchetMessage) -> Result<Vec<u8>> {
        self.decrypt_with_ad(msg, &[])
    }

    /// Decrypt a received `RatchetMessage` binding optional external associated data `ad`.
    pub fn decrypt_with_ad(&mut self, msg: &RatchetMessage, ad: &[u8]) -> Result<Vec<u8>> {
        let header = &msg.header;

        // --- Check skipped keys first ---
        let key_id = (hex::encode(header.dh_public), header.message_number);
        if let Some(mk) = self.skipped_keys.get(&key_id) {
            let aad = header_aad_with_ad(header, ad);
            let result = decrypt(mk, &msg.ciphertext, Some(&aad));
            if result.is_ok() {
                if let Some(mut removed) = self.skipped_keys.remove(&key_id) {
                    removed.zeroize();
                }
                self.skipped_key_order.retain(|k| k != &key_id);
            }
            return result;
        }

        // Take a working snapshot of the state before attempting ratchet advance and decryption.
        // This ensures a corrupted, spoofed or out-of-order packet does not destroy our ratchet state.
        let mut working_state = self.clone();

        // --- If DH ratchet key has changed, perform a DH ratchet step ---
        if header.dh_public != working_state.dh_remote_public {
            // Skip messages in the current receiving chain (if any)
            working_state.skip_message_keys(header.prev_chain_len)?;

            // Perform DH (+ optional PQ) ratchet
            working_state.dh_ratchet_step(
                header.dh_public,
                header.pq_ratchet_public.as_deref(),
                header.pq_ratchet_ciphertext.as_deref(),
            )?;
        }

        // Skip any messages in the current receiving chain before this one
        working_state.skip_message_keys(header.message_number)?;

        // Advance the receiving chain to get the message key
        let next_recv_count = working_state
            .recv_count
            .checked_add(1)
            .ok_or_else(|| ADAError::Crypto("Double Ratchet recv_count overflow".into()))?;
        let (new_ck, mut mk) = kdf_ck(&working_state.receiving_chain_key);
        working_state.receiving_chain_key.zeroize();
        working_state.receiving_chain_key = new_ck;
        working_state.recv_count = next_recv_count;

        let aad = header_aad_with_ad(header, ad);
        let result = decrypt(&mk, &msg.ciphertext, Some(&aad));
        mk.zeroize();

        // Only commit the state mutations if decryption succeeded
        if result.is_ok() {
            *self = working_state;
        }

        result
    }

    // ──────────────────────────────────────────────────────────────────────────
    // Private helpers
    // ──────────────────────────────────────────────────────────────────────────

    /// Advance the receiving chain, storing skipped message keys until we reach `until`.
    fn skip_message_keys(&mut self, until: u32) -> Result<()> {
        if self.recv_count.saturating_add(MAX_SKIP) < until {
            return Err(ADAError::Crypto("Too many skipped messages".into()));
        }
        if self.receiving_chain_key == [0u8; 32] {
            return Ok(());
        }
        while self.recv_count < until {
            let (new_ck, mk) = kdf_ck(&self.receiving_chain_key);
            self.receiving_chain_key.zeroize();
            self.receiving_chain_key = new_ck;
            let k = (hex::encode(self.dh_remote_public), self.recv_count);
            if self.skipped_keys.insert(k.clone(), mk).is_none() {
                self.skipped_key_order.push_back(k);
            }
            self.recv_count = self.recv_count.saturating_add(1);
        }
        // Evict oldest entries deterministically (FIFO) if we've exceeded the global cap.
        if self.skipped_keys.len() > MAX_SKIPPED_KEYS_TOTAL {
            let evict_count = (self.skipped_keys.len() - MAX_SKIPPED_KEYS_TOTAL)
                .max(MAX_SKIPPED_KEYS_TOTAL / 4);
            let mut evicted = 0usize;
            while evicted < evict_count {
                if let Some(oldest_key) = self.skipped_key_order.pop_front() {
                    if let Some(mut v) = self.skipped_keys.remove(&oldest_key) {
                        v.zeroize();
                        evicted += 1;
                    }
                } else {
                    break;
                }
            }
            // Fallback for states deserialized from disk where `skipped_key_order` started empty:
            // sort deterministically by (message_number, dh_public_hex) so lower counters evict first.
            if evicted < evict_count && !self.skipped_keys.is_empty() {
                let mut remaining: Vec<(String, u32)> = self.skipped_keys.keys().cloned().collect();
                remaining.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
                for k in remaining.into_iter().take(evict_count - evicted) {
                    if let Some(mut v) = self.skipped_keys.remove(&k) {
                        v.zeroize();
                    }
                }
            }
        }
        Ok(())
    }

    /// Perform one DH (+ optional hybrid PQ) ratchet step upon receiving a new remote ratchet key.
    fn dh_ratchet_step(
        &mut self,
        their_new_public: [u8; 32],
        their_new_pq_public: Option<&[u8]>,
        pq_ciphertext: Option<&[u8]>,
    ) -> Result<()> {
        self.prev_send_count = self.send_count;
        self.send_count = 0;
        self.recv_count = 0;
        self.dh_remote_public = their_new_public;

        // Enforce PQ ratchet continuity: once a session is PQ-enabled, reject any attempt
        // to silently strip `pq_ratchet_ciphertext` or `pq_ratchet_public` (downgrade attack).
        let pq_recv_ss = match (pq_ciphertext, &self.pq_self_secret) {
            (Some(ct_bytes), Some(dk)) => {
                let ct = crate::crypto::pq::MlKem768Ciphertext(ct_bytes.to_vec());
                let ss = crate::crypto::pq::MlKem768::decapsulate(dk, &ct)?;
                Some(Zeroizing::new(ss.0))
            }
            (None, Some(_)) if self.pq_enabled => {
                return Err(ADAError::Crypto(
                    "PQ ratchet downgrade rejected: missing pq_ratchet_ciphertext".into(),
                ));
            }
            (Some(_), None) => {
                return Err(ADAError::Crypto(
                    "Unexpected pq_ratchet_ciphertext in non-PQ session".into(),
                ));
            }
            _ => None,
        };

        if self.pq_enabled && their_new_pq_public.is_none() {
            return Err(ADAError::Crypto(
                "PQ ratchet downgrade rejected: missing pq_ratchet_public".into(),
            ));
        }

        // Receiving chain: DH(our current secret, their new public) [+ PQ decaps secret]
        let dh_recv = StaticSecret::from(self.dh_self_secret)
            .diffie_hellman(&PublicKey::from(their_new_public));
        let (rk2_raw, recv_ck) = kdf_rk_hybrid(
            &self.root_key,
            dh_recv.as_bytes(),
            pq_recv_ss.as_ref().map(|s| s.as_slice()),
        );
        let rk2 = Zeroizing::new(rk2_raw);

        // Update remote PQ public key if they advertised one
        if let Some(pq_bytes) = their_new_pq_public {
            self.pq_remote_public = Some(crate::crypto::pq::MlKem768PublicKey(pq_bytes.to_vec()));
            self.pq_enabled = true;
        }

        // Generate new DH ratchet key for sending
        let new_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let new_public = PublicKey::from(&new_secret).to_bytes();

        // If PQ is enabled and we have remote PQ key, encapsulate and generate new PQ keypair
        let (pending_ct, pending_pub, pq_send_ss) = if self.pq_enabled {
            if let Some(ref remote_pq) = self.pq_remote_public {
                let (ct, ss) = crate::crypto::pq::MlKem768::encapsulate(remote_pq)?;
                let (new_pq_pub, new_pq_sec) = crate::crypto::pq::MlKem768::keygen()?;
                self.pq_self_secret = Some(new_pq_sec);
                self.pq_self_public = Some(new_pq_pub.clone());
                (Some(ct.0), Some(new_pq_pub.0), Some(Zeroizing::new(ss.0)))
            } else {
                (None, None, None)
            }
        } else {
            (None, None, None)
        };

        self.current_pq_ciphertext = pending_ct;
        self.current_pq_public = pending_pub;

        // Sending chain: DH(new secret, their new public) [+ PQ encaps secret]
        let dh_send = new_secret.diffie_hellman(&PublicKey::from(their_new_public));
        let (rk3, send_ck) = kdf_rk_hybrid(
            &rk2,
            dh_send.as_bytes(),
            pq_send_ss.as_ref().map(|s| s.as_slice()),
        );

        self.root_key.zeroize();
        self.root_key = rk3;
        self.receiving_chain_key.zeroize();
        self.receiving_chain_key = recv_ck;
        self.sending_chain_key.zeroize();
        self.sending_chain_key = send_ck;
        self.dh_self_secret.zeroize();
        self.dh_self_secret = new_secret.to_bytes();
        self.dh_self_public = new_public;

        Ok(())
    }

    /// Returns the number of entries in the skipped-key cache.
    pub fn skipped_key_count(&self) -> usize {
        self.skipped_keys.len()
    }
}

// ────────────────────────────────────────────────────────────────────────────
// KDF helpers
// ────────────────────────────────────────────────────────────────────────────

/// Root KDF: given root key and DH output (+ optional PQ shared secret), produce (new_root_key, chain_key).
fn kdf_rk_hybrid(
    root_key: &[u8; 32],
    dh_output: &[u8],
    pq_shared_secret: Option<&[u8]>,
) -> ([u8; 32], [u8; 32]) {
    if let Some(pq_ss) = pq_shared_secret {
        let mut ikm = Zeroizing::new(Vec::with_capacity(dh_output.len() + pq_ss.len()));
        ikm.extend_from_slice(dh_output);
        ikm.extend_from_slice(pq_ss);
        let mut out = Zeroizing::new([0u8; 64]);
        hkdf_derive_64(root_key, Some(&ikm), PQ_ROOT_KDF_INFO, &mut out);
        let mut rk = [0u8; 32];
        let mut ck = [0u8; 32];
        rk.copy_from_slice(&out[..32]);
        ck.copy_from_slice(&out[32..]);
        (rk, ck)
    } else {
        kdf_rk(root_key, dh_output)
    }
}

/// Root KDF (classical): given root key and DH output, produce (new_root_key, chain_key).
fn kdf_rk(root_key: &[u8; 32], dh_output: &[u8]) -> ([u8; 32], [u8; 32]) {
    let mut out = Zeroizing::new([0u8; 64]);
    hkdf_derive_64(root_key, Some(dh_output), ROOT_KDF_INFO, &mut out);
    let mut rk = [0u8; 32];
    let mut ck = [0u8; 32];
    rk.copy_from_slice(&out[..32]);
    ck.copy_from_slice(&out[32..]);
    (rk, ck)
}

/// Chain KDF: given chain key, produce (new_chain_key, message_key).
fn kdf_ck(chain_key: &[u8; 32]) -> ([u8; 32], [u8; 32]) {
    use crate::crypto::symmetric::hkdf_derive_32;
    let new_ck = hkdf_derive_32(&[], Some(chain_key.as_slice()), CHAIN_KDF_INFO);
    let mk = hkdf_derive_32(&[], Some(chain_key.as_slice()), MSG_KDF_INFO);
    (new_ck, mk)
}

fn hkdf_derive_64(salt: &[u8], ikm: Option<&[u8]>, info: &[u8], out: &mut [u8; 64]) {
    use hkdf::Hkdf;
    use sha2::Sha256;
    let h = Hkdf::<Sha256>::new(Some(salt), ikm.unwrap_or(&[]));
    let _ = h.expand(info, out.as_mut_slice());
}

/// Serialise a `MessageHeader` + optional external AD into length-prefixed bytes for AEAD AAD.
fn header_aad_with_ad(h: &MessageHeader, ad: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity(32 + 8 + 64 + ad.len());
    b.extend_from_slice(&h.dh_public);
    b.extend_from_slice(&h.prev_chain_len.to_le_bytes());
    b.extend_from_slice(&h.message_number.to_le_bytes());
    if let Some(pq_pub) = &h.pq_ratchet_public {
        b.extend_from_slice(b"PQ-PUB:");
        b.extend_from_slice(&(pq_pub.len() as u32).to_le_bytes());
        b.extend_from_slice(pq_pub);
    }
    if let Some(pq_ct) = &h.pq_ratchet_ciphertext {
        b.extend_from_slice(b"PQ-CT:");
        b.extend_from_slice(&(pq_ct.len() as u32).to_le_bytes());
        b.extend_from_slice(pq_ct);
    }
    if !ad.is_empty() {
        b.extend_from_slice(b"AD:");
        b.extend_from_slice(&(ad.len() as u32).to_le_bytes());
        b.extend_from_slice(ad);
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_shared_secret() -> [u8; 32] {
        [42u8; 32]
    }

    #[test]
    fn encrypt_decrypt_basic() {
        let ss = make_shared_secret();
        let bob_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let bob_public = PublicKey::from(&bob_secret).to_bytes();

        let mut alice = RatchetState::init_sender(ss, bob_public);
        let mut bob = RatchetState::init_receiver(ss, bob_secret.to_bytes());

        // Alice sends message 0
        let plaintext = b"Hello Bob!";
        let msg = alice.encrypt(plaintext).unwrap();

        // Bob triggers his DH ratchet upon receiving Alice's DH key
        let decrypted = bob.decrypt(&msg).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn multiple_messages_in_order() {
        let ss = make_shared_secret();
        let bob_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let bob_public = PublicKey::from(&bob_secret).to_bytes();

        let mut alice = RatchetState::init_sender(ss, bob_public);
        let mut bob = RatchetState::init_receiver(ss, bob_secret.to_bytes());

        for i in 0u8..10 {
            let pt = vec![i; 16];
            let msg = alice.encrypt(&pt).unwrap();
            let dec = bob.decrypt(&msg).unwrap();
            assert_eq!(dec, pt);
        }
    }

    #[test]
    fn bidirectional() {
        let ss = make_shared_secret();
        let bob_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let bob_public = PublicKey::from(&bob_secret).to_bytes();

        let mut alice = RatchetState::init_sender(ss, bob_public);
        let mut bob = RatchetState::init_receiver(ss, bob_secret.to_bytes());

        // Alice → Bob
        let enc1 = alice.encrypt(b"Hello Bob!").unwrap();
        assert_eq!(bob.decrypt(&enc1).unwrap(), b"Hello Bob!");

        // Bob → Alice (DH ratchet step)
        let enc2 = bob.encrypt(b"Hello Alice!").unwrap();
        assert_eq!(alice.decrypt(&enc2).unwrap(), b"Hello Alice!");

        // Alice → Bob (another DH ratchet step)
        let enc3 = alice.encrypt(b"How are you?").unwrap();
        assert_eq!(bob.decrypt(&enc3).unwrap(), b"How are you?");
    }

    #[test]
    fn hybrid_pq_bidirectional() {
        use crate::crypto::pq::MlKem768;

        let ss = make_shared_secret();
        let bob_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let bob_public = PublicKey::from(&bob_secret).to_bytes();

        let (bob_pq_pub, bob_pq_sec) = MlKem768::keygen().unwrap();

        let mut alice = RatchetState::init_sender_pq(ss, bob_public, Some(bob_pq_pub.clone())).unwrap();
        let mut bob = RatchetState::init_receiver_pq(ss, bob_secret.to_bytes(), Some(bob_pq_sec), Some(bob_pq_pub));

        // Alice -> Bob: first message contains PQ public and PQ ciphertext
        let enc1 = alice.encrypt(b"Hello Bob from Quantum Future!").unwrap();
        assert!(enc1.header.pq_ratchet_public.is_some());
        assert!(enc1.header.pq_ratchet_ciphertext.is_some());
        assert_eq!(bob.decrypt(&enc1).unwrap(), b"Hello Bob from Quantum Future!");

        // Alice -> Bob: consecutive message from same sender carries same ratchet keys for out-of-order delivery
        let enc1_2 = alice.encrypt(b"Second message in same burst").unwrap();
        assert_eq!(enc1_2.header.dh_public, enc1.header.dh_public);
        assert_eq!(enc1_2.header.pq_ratchet_public, enc1.header.pq_ratchet_public);
        assert_eq!(enc1_2.header.pq_ratchet_ciphertext, enc1.header.pq_ratchet_ciphertext);
        assert_eq!(bob.decrypt(&enc1_2).unwrap(), b"Second message in same burst");

        // Bob -> Alice: turn in conversation rotates both DH and ML-KEM
        let enc2 = bob.encrypt(b"Hello Alice! Hybrid PQ Ratchet working!").unwrap();
        assert!(enc2.header.pq_ratchet_public.is_some());
        assert!(enc2.header.pq_ratchet_ciphertext.is_some());
        assert_eq!(alice.decrypt(&enc2).unwrap(), b"Hello Alice! Hybrid PQ Ratchet working!");

        // Alice -> Bob: another turn
        let enc3 = alice.encrypt(b"Post-quantum forward secrecy confirmed!").unwrap();
        assert!(enc3.header.pq_ratchet_public.is_some());
        assert!(enc3.header.pq_ratchet_ciphertext.is_some());
        assert_eq!(bob.decrypt(&enc3).unwrap(), b"Post-quantum forward secrecy confirmed!");
    }

    #[test]
    fn pq_ratchet_rejects_downgrade_to_classical() {
        use crate::crypto::pq::MlKem768;

        let ss = make_shared_secret();
        let bob_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let bob_public = PublicKey::from(&bob_secret).to_bytes();
        let (bob_pq_pub, bob_pq_sec) = MlKem768::keygen().unwrap();

        let mut alice = RatchetState::init_sender_pq(ss, bob_public, Some(bob_pq_pub.clone())).unwrap();
        let mut bob = RatchetState::init_receiver_pq(ss, bob_secret.to_bytes(), Some(bob_pq_sec), Some(bob_pq_pub));

        // Establish PQ turn
        let enc1 = alice.encrypt(b"turn 1").unwrap();
        assert_eq!(bob.decrypt(&enc1).unwrap(), b"turn 1");

        // Attacker strips PQ ciphertext from Bob's next ratchet turn
        let mut downgraded = bob.encrypt(b"turn 2").unwrap();
        downgraded.header.pq_ratchet_ciphertext = None;
        assert!(
            alice.decrypt(&downgraded).is_err(),
            "stripping pq_ratchet_ciphertext in a PQ session must be rejected"
        );

        // Attacker strips PQ public key from Bob's next ratchet turn
        let mut downgraded_pub = bob.encrypt(b"turn 3").unwrap();
        downgraded_pub.header.pq_ratchet_public = None;
        assert!(
            alice.decrypt(&downgraded_pub).is_err(),
            "stripping pq_ratchet_public in a PQ session must be rejected"
        );
    }

    #[test]
    fn init_sender_pq_rejects_malformed_ek_without_panic() {
        let ss = make_shared_secret();
        let bob_secret = StaticSecret::random_from_rng(rand::rngs::OsRng);
        let bob_public = PublicKey::from(&bob_secret).to_bytes();
        let bogus_pq = crate::crypto::pq::MlKem768PublicKey(vec![0u8; 16]);
        assert!(RatchetState::init_sender_pq(ss, bob_public, Some(bogus_pq)).is_err());
    }
}
