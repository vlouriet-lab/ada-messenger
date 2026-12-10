# ADA Messenger — Formal Cryptographic & Wire Protocol Specification

> **Document Version:** 1.0 (Codebase baseline: `ada-core` 0.5.0, post-Remediation Stages 0–6)  
> **Date:** December 2026  
> **Intended Audience:** Independent third-party security auditors and developers of interoperable third-party/community clients.  
> **External Audit Status:** **Not yet conducted (Ready for independent review).**

---

## 1. Scope, Notation & Cryptographic Primitives

This document formally specifies every cryptographic construction, domain-separation string, wire byte layout, state machine transition, and replay/DoS bound implemented in `ada-core` and `cf-workers/serverless-bridge-worker`.

### 1.1 Notation
* `A || B` — byte concatenation of `A` and `B`.
* `u16_be(x)`, `u32_be(x)`, `u64_be(x)` — big-endian unsigned integer encoding.
* `u32_le(x)`, `u64_le(x)` — little-endian unsigned integer encoding.
* `bincode(X)` — `bincode` 1.3 default encoding (little-endian fixed-width integers, 8-byte little-endian length prefix for slices/vecs/strings, 4-byte little-endian enum variant discriminant).
* `OsRng` — operating system CSPRNG (`getrandom` / `BCryptGenRandom` / `/dev/urandom`).
* `[c; N]` — byte array of length `N` filled with constant byte `c`.
* `ZERO_32` — `[0x00; 32]`.

### 1.2 Primitive Registry

| Primitive | Algorithm / Standard | Rust Implementation | Key / Output Size |
| :--- | :--- | :--- | :--- |
| **Digital Signature** | Ed25519 (RFC 8032) | `ed25519-dalek = "2.0"` (`@noble/ed25519` in workers) | 32 B seed / 32 B VK / 64 B sig |
| **Classical Key Exchange** | X25519 (RFC 7748) | `x25519-dalek = "2.0"` | 32 B SK / 32 B PK / 32 B DH |
| **Post-Quantum KEM** | ML-KEM-768 (NIST FIPS 203) | `fips203 = "0.4"` | 1184 B EK / 2400 B DK / 1088 B CT / 32 B SS |
| **Symmetric AEAD (Messages / Vault)** | AES-256-GCM (NIST SP 800-38D) | `aes-gcm = "0.10"` | 32 B key / 12 B nonce / 16 B tag |
| **Symmetric AEAD (DPI / Transport)** | ChaCha20-Poly1305 (RFC 8439) | `chacha20poly1305 = "0.10"` | 32 B key / 12 B nonce / 16 B tag |
| **Symmetric AEAD (Ratchet-at-Rest)** | XChaCha20-Poly1305 | `chacha20poly1305 = "0.10"` | 32 B key / 24 B nonce / 16 B tag |
| **Key Derivation (KDF)** | HKDF-SHA256 (RFC 5869) | `hkdf = "0.12"` + `sha2 = "0.10"` | 32–64 B OKM |
| **Password Hashing** | Argon2id v0x13 (RFC 9106) | `argon2 = "0.5"` | 32 B output |
| **Cryptographic Hashing** | BLAKE3 / SHA-512 | `blake3 = "1.5"` / `sha2 = "0.10"` | 32 B / 64 B |
| **Database Encryption** | SQLCipher 4.x (AES-256-CBC) | `rusqlite = "0.31"` (`bundled-sqlcipher-vendored-openssl`) | 32 B raw hex key |
| **Memory Scrubbing** | Volatile zeroization | `zeroize = "1.7"` (`Zeroizing`, `ZeroizeOnDrop`) | Applied to all key types & `ada_string_free` |

---

## 2. Authoritative Domain Separation Registry

Every signature, KDF, hash, and AEAD AAD in ADA uses a unique ASCII domain-separation label to prevent cross-protocol replay and key-confusion attacks:

| Domain Tag (exact ASCII bytes) | Primitive | Purpose | Source File |
| :--- | :--- | :--- | :--- |
| `ada/signing-key/v1` | HKDF-SHA256 | Master seed → Ed25519 signing seed | `src/pattern_auth.rs` |
| `ada/dh-key/v2` | HKDF-SHA256 | Master seed → X25519 identity secret (`IK`) | `src/pattern_auth.rs` |
| `ada/db-enc-key/v1` | HKDF-SHA256 | Master seed → SQLCipher 32 B DB key | `src/pattern_auth.rs` |
| `ada/ratchet-enc/v1` | HKDF-SHA256 | DB key → XChaCha20-Poly1305 ratchet-at-rest key | `src/storage/storage.rs` |
| `ada/pin-vault-protocol/v1` | HKDF-SHA256 | Legacy ADPV v1 vault key | `src/crypto/pin_vault.rs` |
| `ada/pin-vault-protocol/v2` | HKDF-SHA256 | ADPV v2 / ADP3 vault key | `src/crypto/pin_vault.rs` |
| `ADA-IK-v1:` | Ed25519 | Bind X25519 `ik_public` to Ed25519 `PeerId` | `src/crypto/verification.rs` |
| `ADA-SPK-v1:` | Ed25519 | Sign X25519 `spk_public` | `src/crypto/x3dh.rs` |
| `ADA-PQSPK-v1:` | Ed25519 | Sign ML-KEM-768 `pq_spk_public` | `src/crypto/x3dh.rs` |
| `ADA-CARD-BUNDLE-v4:` | Ed25519 | Canonical signature over Contact Card v4 bundle | `src/crypto/x3dh.rs` |
| `ada/safety-number/v1` | SHA-512 (×5200) | Fallback Safety Number (`PeerId` pair only) | `src/crypto/verification.rs` |
| `ada/safety-number/v2` | SHA-512 (×5200) | Primary Safety Number (`(PeerId, IK)` pair) | `src/crypto/verification.rs` |
| `ADA-X3DH-salt-v1` / `ADA-X3DH-v1` | HKDF-SHA256 | Classical X3DH root secret | `src/crypto/x3dh.rs` |
| `ADA-PQXDH-salt-v1` / `ADA-PQXDH-v1` | HKDF-SHA256 | Hybrid PQXDH root secret | `src/crypto/x3dh.rs` |
| `ADA-X3DH-AD-v1:` | AES-GCM AAD | Initial X3DH/PQXDH ciphertext peer+IK binding | `src/messaging/session.rs` |
| `ADA-DR-AD-v1:` | AES-GCM AAD | Post-handshake Double Ratchet peer binding | `src/messaging/session.rs` |
| `ADA-RootKDF-v1` | HKDF-SHA256 | Classical DH ratchet root/chain step | `src/crypto/ratchet.rs` |
| `ADA-PQ-RootKDF-v1` | HKDF-SHA256 | Hybrid SPQR ratchet root/chain step | `src/crypto/ratchet.rs` |
| `ADA-ChainKDF-v1` / `ADA-MessageKDF-v1` | HKDF-SHA256 | Symmetric chain advancement & message key | `src/crypto/ratchet.rs` |
| `ADA-SKM-v2:` | Ed25519 | Group `SenderKeyMessage` signature | `src/group/sender_keys.rs` |
| `ada-gossip-topic-v1` | BLAKE3 | Blind `iroh-gossip` TopicId derivation | `src/network/gossip.rs` |
| `ada-gossip-envelope-v1` | BLAKE3 + Ed25519 | Signed `GossipEnvelope` transcript | `src/network/gossip.rs` |
| `ada/dpi-morpher-v2/record-aead` | HKDF-SHA256 | Stateless `DpiMorpher` record AEAD key+nonce | `src/network/dpi.rs` |
| `ada/dpi-morpher-v2/hs-c2s` / `hs-s2c` | HKDF-SHA256 | `DpiMorpherStream` handshake AEAD keys | `src/network/dpi.rs` |
| `ada/dpi-morpher-v2/c2s` / `s2c` | HKDF-SHA256 | `DpiMorpherStream` directional FS session keys | `src/network/dpi.rs` |
| `ada/bridge-secret/v1` | HKDF-SHA256 | Passphrase bridge secret → 32 B PSK | `src/bridge/bridge.rs` |
| `ada/bridge-register/v1` | Ed25519 | Bridge WebSocket `Register` challenge | `src/bridge/mailbox.rs` |
| `ada/bridge-http-push/v1` | Ed25519 | Bridge HTTP Mailbox `Push` challenge | `src/bridge/mailbox.rs` |
| `ada/bridge-http-pull/v1` | Ed25519 | Bridge HTTP Mailbox `Pull` challenge | `src/bridge/mailbox.rs` |
| `ada/bridge-http-ack/v1` | Ed25519 | Bridge HTTP Mailbox `Ack` challenge | `src/bridge/mailbox.rs` |
| `ada/bridge-identity-proof/v1` | Ed25519 | Bridge-to-client mutual identity proof | `src/bridge/mailbox.rs` + `protocol.js` |
| `ada-manifest-quorum-v1` | BLAKE3 | Canonical M-of-N manifest publisher identity | `src/bridge/manifest.rs` |
| `ADA-MESH-BEACON-TAG-v2:` | BLAKE3 | Rotating ephemeral off-grid beacon tag (16 B) | `src/network/mesh_radio.rs` |
| `ADA-MESH-BEACON-SIG-v2:` | Ed25519 | Rotating off-grid `BeaconV2` signature | `src/network/mesh_radio.rs` |

---

## 3. Identity, Visual Pattern Key Derivation & Pre-Key Lifecycle

### 3.1 Canonical Pattern Encoding (`PatternKey`)
* Grid: $8 \times 8$ (`BOARD_CELLS = 64`, cell indices $0..63$).
* Placement: `PATTERN_CUBES = 16` distinct cells, each assigned a color index $c \in \{0, 1, 2, 3, 4\}$ (`PATTERN_COLORS = 5`).
* Registration validation (`PatternKey::validate_registration`):
  * All 16 cell indices must be unique and in $0..63$.
  * At least `MIN_REGISTRATION_DISTINCT_COLORS = 3` distinct colors must appear.
* Canonical password bytes (`PATTERN_KEY_BYTES = 32`):
  Sort pairs `(cell_idx, color_idx)` ascending by `cell_idx` and emit:
  $$\text{pw} = [\text{idx}_0, \text{col}_0, \text{idx}_1, \text{col}_1, \dots, \text{idx}_{15}, \text{col}_{15}]$$

### 3.2 Master Seed & Component Key Derivation
1. Load 32-byte random `salt` from `<data_dir>/ada_identity.salt` (or generate via `OsRng` on first registration).
2. Stretch via Argon2id v0x13:
   $$\text{master\_seed} = \text{Argon2id}(\text{pw}, \text{salt}, m = 65536\text{ KiB}, t = 3, p = 1, \text{len} = 32)$$
3. Derive component keys via `HKDF-SHA256(salt = None, IKM = master_seed, info)`:
   * `signing_seed = HKDF(..., "ada/signing-key/v1")` → `Ed25519 SigningKey`; `PeerId = VerifyingKey(32 B)`.
   * `dh_secret = HKDF(..., "ada/dh-key/v2")` → `X25519 StaticSecret` (`IK_priv`), `IK_pub = X25519Base(IK_priv)`.
   * `db_key = HKDF(..., "ada/db-enc-key/v1")` → 32-byte SQLCipher key.

### 3.3 Independent Signed Pre-Keys (Forward-Secret SPK / PQ-SPK)
Unlike `IK`, pre-keys are **never** derived from `master_seed`:
* `spk_secret ← OsRng` (X25519 `StaticSecret`), `spk_public = X25519Base(spk_secret)`.
* `spk_signature = Ed25519.Sign(signing_key, "ADA-SPK-v1:" || spk_public)`.
* `(pq_spk_public, pq_spk_secret) ← ML-KEM-768.KeyGen(OsRng)`.
* `pq_spk_signature = Ed25519.Sign(signing_key, "ADA-PQSPK-v1:" || pq_spk_public)`.
* `SpkStateExport` is persisted inside encrypted `keys.db`; upon rotation (`epoch += 1`), previous SPK epochs are retained for a bounded grace window so in-flight X3DH/PQXDH messages succeed, then deleted and zeroized.
* One-time pre-keys (`OPK`): pool of 100 random X25519 keypairs (`u32` ID), deleted immediately on first consumption.

---

## 4. Local Storage Encryption, `ADPV v2`, `ADP3` & OS Anchors

### 4.1 Layered Storage Encryption
1. **Layer 1 (Production `--features mobile`):** Every SQLite file (`kv_store.db`, `messages.db`, `keys.db`, including WAL/SHM) is opened with SQLCipher 4.x `PRAGMA key = "x'<hex(db_key)>'"` before any query executes. Desktop release builds fail closed if `--features mobile-dev` is requested (`desktopApp/build.gradle.kts`).
2. **Layer 2 (Always active):** Each `RatchetState` in `ratchet_enc` is encrypted with `XChaCha20-Poly1305` using a fresh 24-byte `OsRng` nonce and key `HKDF-SHA256(salt = None, IKM = db_key, info = "ada/ratchet-enc/v1")`.

### 4.2 `ADPV v2` PIN Vault Wire Format (`ada-core/src/crypto/pin_vault.rs`)
* **PIN Strength (`validate_pin_strength`):** default requires 6–12 digits OR 6–64 printable alphanumeric characters; rejects blocklisted/trivial/all-identical/monotonic/short-repeating values. 4–5 digit PINs require explicit legacy opt-in and emit `weak_length_warning`.
* **Adaptive Argon2id bounds:** calibrated to 500–800 ms on device (mobile `64–128 MiB`, `t = 3..6`; desktop `128–256 MiB`, `t = 4..6`). Unseal enforces `mem_kib ∈ [16384, 524288]`, `iters ∈ [2, 16]`, `parallel ∈ [1, 4]`.
* **Envelope layout (45-byte header + `N + 16`-byte AES-256-GCM ciphertext):**
  ```
  Offset  Len   Field
  0       4     MAGIC = "ADPV" (0x41 0x44 0x50 0x56)
  4       1     VERSION = 0x02
  5       4     mem_kib   (u32_be)
  9       4     iters     (u32_be)
  13      4     parallel  (u32_be)
  17      16    salt      (OsRng)
  33      12    nonce     (OsRng)
  45      N+16  AES-256-GCM(key = vault_key, nonce = nonce, plaintext, aad = header[0..33])
  ```
* **Key schedule:**
  ```
  pin_stretched = Argon2id(PIN, salt, mem_kib, iters, parallel, 32)
  IKM           = protocol_anchor[32] || pin_stretched[32]
  vault_key     = HKDF-SHA256(salt = salt, IKM = IKM, info = "ada/pin-vault-protocol/v2")
  ```
* Note: `aad = header[0..33]` covers `MAGIC || VERSION || mem_kib || iters || parallel || salt`, preventing KDF parameter downgrade attacks.

### 4.3 `ADP3` 3-Slot Plausible Deniability Bundle
* **Bundle wire layout:**
  ```
  Offset  Len          Field
  0       4            MAGIC = "ADP3"
  4       1            VERSION = 0x02
  5       2            slot_len (u16_be) — identical for all 3 slots
  7       3 * slot_len 3 shuffled ADPV v2 envelopes (each encrypting 33 B: [role_tag: u8 || payload: 32 B])
  ```
* `role_tag`: `0x01` = Real, `0x02` = Clean/Decoy, `0x03` = Kill, `0xFF` = Dummy (sealed under a throwaway random password).
* **Constant-slot evaluation:** `unseal_bundle` ALWAYS executes Argon2id + AES-GCM verification on ALL 3 slots regardless of whether slot 0 or slot 1 matched, preventing timing side-channels from leaking slot indices or whether Clean/Kill PINs are configured.
* **Platform protection of `protocol_anchor`:**
  * Android: `EncryptedSharedPreferences` backed by Android Keystore (TEE / StrongBox).
  * Windows Desktop: Win32 DPAPI `CryptProtectData` / `CryptUnprotectData` (`CRYPTPROTECT_UI_FORBIDDEN`, `src/crypto/dpapi.rs`).

---

## 5. Contact Card v4, Key Binding & Safety Numbers v2

### 5.1 Contact Card v4 Canonical Bundle Signature (`ADA-CARD-BUNDLE-v4:`)
To prevent MitM attackers from stripping `pq_spk_public`, swapping `ik_public`, or downgrading the card version:
```
payload = "ADA-CARD-BUNDLE-v4:"
       || version (1 B)
       || peer_id (32 B)
       || active_ik (32 B)
       || spk_public (32 B)
       || u32_le(len(pq_spk_public))
       || pq_spk_public (0 or 1184 B)
       || (0x01 || opk_public[32] || u32_le(opk_id)   if OPK present
           else 0x00)
bundle_sig = Ed25519.Sign(signing_key, payload)
```
Additionally, `ik_sig = Ed25519.Sign(signing_key, "ADA-IK-v1:" || ik_public)` binds the X25519 identity key for backward compatibility.

### 5.2 Safety Numbers v2 (60-Digit Out-of-Band Fingerprint)
Given local `(P_A, IK_A)` and remote `(P_B, IK_B)`:
1. Order lexicographically so `((P_1, IK_1), (P_2, IK_2))` is symmetric on both devices.
2. Compute 5200 chained SHA-512 rounds (`SAFETY_NUMBER_ITERATIONS = 5200`):
   $$D_0 = \text{SHA-512}(\text{"ada/safety-number/v2"} \parallel 0\text{x02} \parallel P_1 \parallel IK_1 \parallel P_2 \parallel IK_2)$$
   $$D_i = \text{SHA-512}(D_{i-1} \parallel P_1 \parallel IK_1 \parallel P_2 \parallel IK_2) \quad \text{for } i = 1..5199$$
3. Partition the first 60 bytes of $D_{5199}$ into 12 chunks of 5 bytes each. For each chunk $c_k$, compute big-endian 40-bit integer $v_k \bmod 100\,000$ formatted as 5 zero-padded decimal digits → 12 groups × 5 digits = **60 decimal digits**.
4. QR URI prefix: `ada://safety/v2/<60-digits>`.

---

## 6. Session Establishment: PQXDH / X3DH

### 6.1 Initiator (Alice) & Responder (Bob) Key Agreement (`src/crypto/x3dh.rs`)
1. Alice MUST verify `spk_signature` (`ADA-SPK-v1:`), `pq_spk_signature` (`ADA-PQSPK-v1:`, if present), `ik_sig` (`ADA-IK-v1:`), and `bundle_sig` (`ADA-CARD-BUNDLE-v4:`) against Bob's `PeerId`.
2. Alice generates ephemeral X25519 keypair `EK_A ← OsRng` and computes:
   * `DH1 = X25519(IK_A, SPK_B)`
   * `DH2 = X25519(EK_A, IK_B)`
   * `DH3 = X25519(EK_A, SPK_B)`
   * `DH4 = X25519(EK_A, OPK_B)` (optional, if OPK present)
   * If `pq_spk_public` is present: `(CT_PQ, SS_PQ) = ML-KEM-768.Encaps(pq_spk_public)`.
3. Shared secret derivation:
   * **Hybrid PQXDH:**
     $$\text{IKM} = [0\text{xFF}; 32] \parallel \text{DH}_1 \parallel \text{DH}_2 \parallel \text{DH}_3 \parallel [\text{DH}_4] \parallel \text{SS}_{\text{PQ}}$$
     $$\text{SK} = \text{HKDF-SHA256}(\text{salt}=\text{"ADA-PQXDH-salt-v1"}, \text{IKM}, \text{info}=\text{"ADA-PQXDH-v1"})$$
   * **Classical X3DH fallback** (only when contact has no pinned PQ capability):
     $$\text{SK} = \text{HKDF-SHA256}(\text{salt}=\text{"ADA-X3DH-salt-v1"}, [0\text{xFF}; 32] \parallel \text{DH}_1 \parallel \text{DH}_2 \parallel \text{DH}_3 \parallel [\text{DH}_4], \text{info}=\text{"ADA-X3DH-v1"})$$

### 6.2 Associated Data Binding, Replay & Downgrade Protection (`src/messaging/session.rs`)
* **Initial X3DH AD:**
  $$\text{AD}_{\text{X3DH}} = \text{"ADA-X3DH-AD-v1:"} \parallel P_A \parallel P_B \parallel IK_A \parallel IK_B$$
  Bound into AES-256-GCM AAD of the initial `RatchetMessage`, defeating Unknown Key-Share (UKS) and identity relabeling attacks.
* **Post-Handshake Ratchet AD:**
  $$\text{AD}_{\text{DR}} = \text{"ADA-DR-AD-v1:"} \parallel P_{\text{sender}} \parallel P_{\text{recipient}}$$
* **X3DH Anti-Replay & Rate Limiting:**
  * Every accepted `x3dh_ephemeral` (`EK_A`) is recorded in a persisted KV replay cache (`x3dh_seen.<hex>`, bounded at `MAX_SEEN_X3DH_ENTRIES = 2048`); replayed initial handshakes are rejected.
  * Per-peer X3DH rate limiter: max `MAX_X3DH_PER_WINDOW = 10` handshakes per `300 s` window (`MAX_X3DH_RATE_ENTRIES = 2048` peers).
* **PQ Downgrade & IK Pinning Enforcement (`DecryptPolicy`):**
  * If `expected_sender_ik` is pinned for the contact, `wire.x3dh_ik_public` MUST match it.
  * If `require_pq == true` (contact previously advertised ML-KEM-768), incoming handshakes lacking `pq_ciphertext` are rejected.

---

## 7. Hybrid Double Ratchet (SPQR) (`src/crypto/ratchet.rs`)

### 7.1 KDF Chains
* **Root KDF (Hybrid):**
  * When `pq_ss` is present: `HKDF-SHA256(salt = RK, IKM = dh_out || pq_ss, info = "ADA-PQ-RootKDF-v1") → (RK'[32], CK'[32])`.
  * When classical: `HKDF-SHA256(salt = RK, IKM = dh_out, info = "ADA-RootKDF-v1") → (RK'[32], CK'[32])`.
* **Symmetric Chain KDF:**
  * `new_ck = HKDF-SHA256(salt = CK, IKM = [], info = "ADA-ChainKDF-v1")`
  * `mk = HKDF-SHA256(salt = CK, IKM = [], info = "ADA-MessageKDF-v1")`
* **AEAD Encryption:** `AES-256-GCM(key = mk, nonce ← OsRng[12], plaintext, aad = bincode(MessageHeader) || external_ad)`.

### 7.2 Security Invariants
1. **PQ Ratchet Continuity:** once `pq_enabled == true`, any DH ratchet step omitting `pq_ratchet_ciphertext` or `pq_ratchet_public` is rejected (anti-downgrade inside an active session).
2. **Transactional Decryption:** `decrypt_with_ad` clones `RatchetState` into `working_state`, performs DH/PQ ratchet advance and decryption, and commits `working_state` ONLY if AEAD authentication succeeds. Invalid or forged packets never mutate `root_key`, `recv_count`, or `skipped_keys`.
3. **Bounded Out-of-Order DoS Protection:**
   * Max skipped keys per single message gap: `MAX_SKIP = 256`.
   * Max total skipped keys per session: `MAX_SKIPPED_KEYS_TOTAL = 1024` (FIFO eviction via `skipped_key_order` with explicit `zeroize()` of evicted keys).
   * Maximum serialized ratchet payload: `512 KiB`; maximum DM plaintext: `MAX_MESSAGE_SIZE = 4 MiB`.
4. **Drop Zeroization:** manual `Drop` on `RatchetState` zeroizes `dh_self_secret`, `root_key`, `sending_chain_key`, `receiving_chain_key`, and every value inside `skipped_keys`.

---

## 8. Group Messaging: `SenderKeys v2` & `iroh-gossip`

### 8.1 `SenderKeys v2` (`src/group/sender_keys.rs`)
* Each member maintains a per-group symmetric chain `(chain_key[32], iteration: u32, epoch: u64)` plus signing keypair.
* Symmetric ratchet advances per message; payload is encrypted with AES-256-GCM (`EncryptedData { nonce[12], ciphertext }`).
* **Signature (`ADA-SKM-v2:`):**
  $$\text{sig\_input} = \text{"ADA-SKM-v2:"} \parallel \text{group\_id}[16] \parallel \text{sender}[32] \parallel \text{u32\_le}(\text{iteration}) \parallel \text{nonce}[12] \parallel \text{ciphertext}$$
  Signed with sender's Ed25519 key. Verified BEFORE advancing chain state.
* **Bounds:** `MAX_GROUP_LOOKAHEAD = 1000` per message; `MAX_BUFFERED_GROUP_KEYS = 1024` per sender.
* **Epoch Rollback Protection (`src/group/manager.rs`):** when a member is removed, remaining members increment `epoch`, rotate `SenderKey`, and distribute the new `SenderKeyDistribution` pairwise over 1:1 Double Ratchet sessions. Any incoming `SenderKeyDistribution` with `epoch < stored_epoch` is rejected.

### 8.2 `iroh-gossip` Overlay (`src/network/gossip.rs`)
* **Blind TopicId:** `TopicId = BLAKE3(group_id[16] || "ada-gossip-topic-v1")` — cleartext `group_id` never appears in gossip overlay headers.
* **Signed `GossipEnvelope`:**
  $$\text{digest} = \text{BLAKE3}(\text{"ada-gossip-envelope-v1"} \parallel \text{group\_id}[16] \parallel \text{sender}[32] \parallel \text{u64\_le}(\text{timestamp\_ms}) \parallel \text{bincode}(\text{payload}))$$
  Signed with sender's Ed25519 identity key.
* **Validation & Anti-DoS Bounds:**
  * Max wire envelope size: `GOSSIP_MAX_ENVELOPE_BYTES = 256 KiB`.
  * Freshness window: `|now_ms - timestamp| <= 300_000 ms` (5 minutes).
  * Per-topic replay deduplication cache: `GOSSIP_REPLAY_CACHE_MAX = 4096`.
  * Group membership authorization via `MembershipValidator(group_id, sender_peer_id)`.
  * **Gap-Repair:** bounded history of last `64` encrypted envelopes per group; max `GOSSIP_GAP_REPAIR_MAX_BATCH = 16` envelopes per response.
  * **Media Isolation:** real-time call audio/video NEVER traverses gossip; direct/relayed WebRTC mesh is capped at `MAX_GROUP_CALL_PARTICIPANTS = 6`.

---

## 9. Anti-Censorship Transport: `DpiMorpher v2` & `ada-obfs-v2`

Specified in `src/network/dpi.rs` and `src/bridge/obfs4.rs`:

### 9.1 RFC 8446 §5.1 TLS 1.3 Record Framing & Bucket Padding
* Wire record header (5 bytes): `0x17 0x03 0x03 || u16_be(record_body_len)`.
* Strict invariant: `record_body_len <= MAX_TLS13_RECORD_BODY (16_384)`.
* Discrete length buckets: `{512, 1024, 2048, 3072, ..., 16384}` bytes (padded with `OsRng` noise).
* Logical payloads up to `MAX_MORPHED_PAYLOAD_BYTES = 4 MiB` are fragmented across sequential TLS 1.3 records.
* Per-record AAD (13 bytes): `tls_header[5] || u64_be(seq)`.
* Nonce (12 bytes): `[0x00; 4] || u64_be(seq)` (stateful stream) or HKDF-derived 12 B nonce from fresh 16 B `OsRng` salt (stateless).
* Inner decrypted record header (11 bytes): `flags: u8 (bit 0 = FLAG_MORE_FRAGMENTS) || frag_seq: u32_be || total_len: u32_be || chunk_len: u16_be || chunk_bytes || random_pad`.

### 9.2 Forward-Secret Authenticated Stream Handshake (`DpiMorpherStream` / `ada-obfs-v2`)
All-zero `shared_secret = ZERO_32` is unconditionally rejected.
1. **ClientHello (517 bytes = 5 B TLS header `len=512` + 16 B `client_salt` + 496 B AEAD CT):**
   * Plaintext (480 B): `"ADA2" || client_x25519_pk[32] || u64_be(unix_secs) || OsRng_pad[436]`.
   * `(k_c2s, n_c2s) = HKDF-SHA256(client_salt, PSK, "ada/dpi-morpher-v2/hs-c2s")[0..44]`.
   * Encrypted with `ChaCha20-Poly1305(k_c2s, n_c2s, pt, aad = tls_header[5])`.
2. **Server verification (before writing any bytes):**
   * Decrypt and verify `"ADA2"` magic.
   * Check `|server_now_secs - client_secs| <= HANDSHAKE_MAX_SKEW_SECS (60)`.
   * Reject if `client_salt` already exists in bounded `HandshakeReplayCache` (`4096` entries).
3. **ServerHello (517 bytes = 5 B TLS header `len=512` + 16 B `server_salt` + 496 B AEAD CT):**
   * Plaintext (480 B): `"ADA2" || server_x25519_pk[32] || OsRng_pad[444]`.
   * `both_salts = client_salt[16] || server_salt[16]`.
   * `server_aad = tls_header[5] || client_x25519_pk[32]`.
   * `(k_s2c, n_s2c) = HKDF-SHA256(both_salts, PSK, "ada/dpi-morpher-v2/hs-s2c")[0..44]`.
4. **Directional Forward-Secret Session Keys:**
   * `dh = X25519(sk_ephem, pk_peer)` — MUST NOT equal `ZERO_32` (rejects small-order non-contributory points).
   * `ikm = PSK[32] || dh[32]`.
   * `c2s_key = HKDF-SHA256(both_salts, ikm, "ada/dpi-morpher-v2/c2s")`.
   * `s2c_key = HKDF-SHA256(both_salts, ikm, "ada/dpi-morpher-v2/s2c")`.

---

## 10. Bridge Mailbox Auth, Mutual Bridge Proof & M-of-N Manifests

### 10.1 Bridge Authentication (`src/bridge/mailbox.rs` & `cf-workers/serverless-bridge-worker/protocol.js`)
Every mutating bridge request carries `BridgeAuth { nonce: [u8; 16], timestamp_ms: u64 }` and an Ed25519 signature over `CONTEXT_TAG || bincode(fields)`:
* WebSocket Register: `"ada/bridge-register/v1" || bincode((peer_id, auth))`
* HTTP Push: `"ada/bridge-http-push/v1" || bincode((envelope, auth))`
* HTTP Pull: `"ada/bridge-http-pull/v1" || bincode((peer_id, auth))`
* HTTP Ack: `"ada/bridge-http-ack/v1" || bincode((peer_id, message_ids, auth))`
* **Server checks (fail-closed):**
  * `|now_ms - auth.timestamp_ms| <= BRIDGE_AUTH_MAX_SKEW_MS (300_000 ms)`.
  * `(peer_id, auth.nonce)` MUST NOT exist in replay cache; nonces expire after the skew window.
  * Token-bucket per-peer rate limiting; envelope `expires_at` clamped to `now + MAX_TTL`.
* **Mutual Bridge Identity Proof (Client verifies Server):**
  * Server signs `"ada/bridge-identity-proof/v1" || bincode((bridge_fingerprint[32], client_auth))` with its Ed25519 bridge key and returns `(bridge_fingerprint, bridge_signature)`.
  * Client runs constant-time `verify_bridge_fingerprint` (rejects `ZERO_32`) AND verifies `bridge_signature` against `expected_fingerprint` — preventing compromised relays/CDNs from impersonating a pinned bridge.

### 10.2 M-of-N Threshold Signed Bridge Manifests (`src/bridge/manifest.rs`)
* `SignedBridgeManifest { payload_json, signature_hex, signatures: Vec<{ public_key_hex, signature_hex }>, threshold: Option<u8> }`.
* Verification collects all **distinct** trusted anchor keys from the caller's anchor set that validly sign `payload_json.as_bytes()`.
* Effective quorum: `required = max(manifest.threshold.unwrap_or(1), caller_min_quorum, 1)`. Verification fails closed if `distinct_valid_signers < required`.
* Canonical quorum publisher ID: sole signer key for 1-of-1, or `BLAKE3("ada-manifest-quorum-v1" || sorted_signer_keys...)` for M-of-N.
* Freshness (`check_ttl`): rejects `now_ms > issued_at_ms + ttl_secs * 1000` and `issued_at_ms > now_ms + 300_000 ms`.
* Strict production lint (`validate_strict_production`, enforced by `sign_manifest` by default): rejects `insecure: true`, `http://` URLs, and cleartext `tcp`/`tcp_direct`.

---

## 11. Off-Grid Radio Mesh: `CompactFrame`, `BeaconV2` & DTN

Specified in `src/network/mesh_radio.rs`:

### 11.1 `CompactFrame` Wire Header (14 Bytes)
```
Byte(s)  Field               Constraints
[0]      ver(4b) | type(4b)  ver == 1; type ∈ {1=Beacon, 2=Handshake, 3=DataConfirm, 4=DataNonConf, 5=Ack}
[1..5]   sender_short_id     u32_be; Blake3(PeerId)[0..4] (or rotating tag[0..4] for BeaconV2)
[5..9]   recipient_short_id  u32_be; 0xFFFFFFFF for broadcast
[9..11]  msg_id              u16_be
[11]     frag_index          u8; must satisfy frag_index < frag_total
[12]     frag_total          u8; must be >= 1
[13]     ttl                 u8; strictly 1..=MAX_MESH_TTL (5)
[14..]   payload             <= MAX_FRAGMENT_PAYLOAD_BYTES (4096 B)
```

### 11.2 Rotating Signed `BeaconV2` (97-Byte Payload — Zero Cleartext `PeerId` Leakage)
```
Byte(s)  Field
[0]      beacon_version = 0x02
[1..9]   epoch = u64_be(unix_secs / 900)           (15-minute rotating epochs; ±1 epoch skew accepted)
[9..17]  nonce[8]                                  (fresh OsRng per broadcast)
[17..33] tag[16] = BLAKE3("ADA-MESH-BEACON-TAG-v2:" || PeerId[32] || epoch[8] || nonce[8])[0..16]
[33..97] sig[64] = Ed25519.Sign(signing_key, "ADA-MESH-BEACON-SIG-v2:" || epoch || nonce || tag || sender_short_id)
```
* `CompactFrame.sender_short_id` MUST equal `u32_be(tag[0..4])` (no static sender ID in beacon headers).
* Legacy unsigned 32-byte cleartext beacons are unconditionally rejected.
* Receivers match `tag` only against locally known contacts, then verify `sig` with Ed25519 and record `(tag[0..8], nonce)` in `seen_beacons`.

### 11.3 Anti-DoS Bounds & Durable DTN
* `MAX_SEEN_CACHE_ENTRIES = 2048` (`SEEN_CACHE_EXPIRY_SECS = 120`) for both frame dedup and beacon replay.
* `MAX_REASSEMBLY_ENTRIES = 64`, `MAX_REASSEMBLY_TOTAL_BYTES = 2 MiB`, `FRAGMENT_EXPIRY_SECS = 60`.
* `MAX_DTN_BUNDLES_PER_PEER = 64`, `MAX_DTN_TOTAL_BUNDLES = 512`, `DTN_RESEND_COOLDOWN_SECS = 10`.
* DTN bundles persisted in SQLCipher (`dtn_bundles` table) are deleted ONLY upon receipt of link-layer `FrameType::Ack` matching `msg_id` (or TTL expiry).

---

## 12. Network Privacy Boundaries (Anti-Deanon IP Shield)

1. **Relay-Only by Default:** `direct_p2p_allowed = false` and WebRTC `forceRelay = true` for all unverified peers. Inbound direct QUIC streams from untrusted peers are rejected with `b"direct-p2p-requires-trusted-contact"`.
2. **Two-Step Opt-In Direct P2P:** Direct IP-to-IP connections require BOTH (a) explicit user opt-in to global Direct P2P policy AND (b) per-contact verification (Safety Numbers v2) + per-contact Direct P2P toggle. Revocation immediately closes direct links with `b"direct-p2p-revoked"`.
3. **Metadata Boundary:** Relays (custom DERP/TURN or public n0) and ISPs observe the client's transport IP and timing/volume metadata, but NEVER plaintext content. Hiding client IP from relays/ISPs requires an external tunnel (VPN / Tor / Cloudflare WARP).

---

## 13. Known Limitations & External Audit Focus Checklist

Auditors reviewing `ada-core` should pay particular attention to:
1. **Bincode Deserialization Surface:** wire messages use `bincode 1.3`; although transport limits (`MAX_MSG_BYTES`, `GOSSIP_MAX_ENVELOPE_BYTES`, `MAX_RATCHET_MSG_BYTES`) bound input byte length before deserialization, audit all call sites for memory-amplification edge cases (6 libFuzzer targets in `ada-core/fuzz/`).
2. **TLS ClientHello Fingerprint (`rustls`):** `BrowserTlsProfile` configures ALPN/UA on `rustls`, not full uTLS/GREASE JA3/JA4 spoofing.
3. **PIN vs Pattern Forensic Trade-off:** `ADPV v2` / `ADP3` strengthens PIN unlocking, but if an attacker extracts `protocol_anchor` (compromised TEE or same-user unlocked Windows DPAPI session), brute-force resistance reduces to the chosen PIN entropy × Argon2id cost.
4. **Flash Wear-Leveling:** `secureDelete()` overwrites temp media files before `unlink`, but NAND/UFS/SSD wear-leveling means physical erasure still relies on Android FBE / Windows BitLocker + SQLCipher.
5. **Post-Quantum Authenticity:** Identity signatures remain classical Ed25519 (providing PQ confidentiality against HNDL today; PQ signatures such as ML-DSA are a future protocol v2 consideration once standardized sizes fit BLE/QR budgets).
6. **FFI / JNI Memory Lifecycle:** Audit all `unsafe extern "C"` functions in `src/ffi.rs` and `src/jni.rs` (`catch_unwind` + `panic = "unwind"` + `ada_string_free` zeroize).
