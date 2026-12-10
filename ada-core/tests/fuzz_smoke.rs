//! Deterministic fuzz-stress regression suite for all 6 binary/protocol parsers in `ada-core`.
//!
//! Complements the libFuzzer targets under `ada-core/fuzz/fuzz_targets/` by running
//! tens of thousands of seeded random, boundary, and valid-corpus mutation inputs
//! on every `cargo test` invocation (including Windows and CI PR checks).

use ada_core::bridge::bridge::BridgeConfig;
use ada_core::bridge::mailbox::{BridgeEnvelope, BridgeFrame};
use ada_core::bridge::manifest::{BridgeManifestPayload, ManifestBridgeEntry, SignedBridgeManifest};
use ada_core::crypto::ratchet::{MessageHeader, RatchetMessage, RatchetState};
use ada_core::group::sender_keys::{SenderKeyDistribution, SenderKeyMessage};
use ada_core::identity::Identity;
use ada_core::messaging::session::WireEnvelope;
use ada_core::messaging::types::Message;
use ada_core::network::dpi::DpiMorpher;
use ada_core::network::gossip::{GossipEnvelope, GossipPayload, GroupCallSignal};
use ada_core::network::mesh_radio::{
    compute_short_id, CompactFrame, FrameType, MeshProcessResult, MeshRadioRouter,
    RadioTransportKind, BEACON_V2_PAYLOAD_LEN, COMPACT_HEADER_SIZE, MAX_MESH_TTL,
};
use bincode::Options;
use bytes::Bytes;
use ed25519_dalek::SigningKey;
use x25519_dalek::{PublicKey, StaticSecret};

/// Minimal deterministic SplitMix64 PRNG so every run is 100% reproducible.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, max_exclusive: usize) -> usize {
        if max_exclusive == 0 {
            return 0;
        }
        (self.next_u64() as usize) % max_exclusive
    }

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }

    fn mutate(&mut self, seed_corpus: &[u8]) -> Vec<u8> {
        let mut out = seed_corpus.to_vec();
        if out.is_empty() {
            let len = self.next_usize(64);
            out.resize(len, 0);
            self.fill_bytes(&mut out);
            return out;
        }
        let op = self.next_usize(5);
        match op {
            0 => {
                // Single or multi bit flip
                let flips = 1 + self.next_usize(4);
                for _ in 0..flips {
                    let idx = self.next_usize(out.len());
                    let bit = 1u8 << self.next_usize(8);
                    out[idx] ^= bit;
                }
            }
            1 => {
                // Truncation
                let new_len = self.next_usize(out.len());
                out.truncate(new_len);
            }
            2 => {
                // Append garbage bytes
                let extra = 1 + self.next_usize(48);
                let old = out.len();
                out.resize(old + extra, 0);
                self.fill_bytes(&mut out[old..]);
            }
            3 => {
                // Interesting boundary byte overwrite
                const INTERESTING: &[u8] = &[0x00, 0x01, 0x02, 0x17, 0x7F, 0x80, 0xFE, 0xFF];
                let idx = self.next_usize(out.len());
                out[idx] = INTERESTING[self.next_usize(INTERESTING.len())];
            }
            _ => {
                // Random splice / overwrite slice
                let idx = self.next_usize(out.len());
                let span = (1 + self.next_usize(16)).min(out.len() - idx);
                self.fill_bytes(&mut out[idx..idx + span]);
            }
        }
        out
    }
}

fn bounded_bincode() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .with_limit(256 * 1024)
}

#[test]
fn fuzz_smoke_wire_format_10k_inputs_no_panic() {
    let mut rng = Rng::new(0xADA0_0001);

    let mut buf = Vec::new();
    for i in 0..10_000 {
        let len = match i % 10 {
            0 => 0,
            1 => 1 + rng.next_usize(16),
            2 => 16 + rng.next_usize(64),
            _ => rng.next_usize(256),
        };
        buf.resize(len, 0);
        rng.fill_bytes(&mut buf);

        if let Ok(msg) = bounded_bincode().deserialize::<Message>(&buf) {
            let _ = msg.bytes_to_sign();
        }
        let _ = bounded_bincode().deserialize::<WireEnvelope>(&buf);
        let _ = bounded_bincode().deserialize::<BridgeFrame>(&buf);
        let _ = serde_json::from_slice::<BridgeFrame>(&buf);
        let _ = bounded_bincode().deserialize::<BridgeEnvelope>(&buf);
        let _ = bounded_bincode().deserialize::<SenderKeyDistribution>(&buf);
        let _ = bounded_bincode().deserialize::<SenderKeyMessage>(&buf);
    }
}

#[test]
fn fuzz_smoke_compact_frame_and_mesh_router_10k_inputs() {
    let mut rng = Rng::new(0xADA0_0002);
    let router = MeshRadioRouter::new([0x11u8; 32]);
    let known_peer = [0x22u8; 32];
    router.register_known_peer(known_peer);

    // Seed with valid DataConfirm frame + synthetic BeaconV2-shaped frame.
    let valid_data = CompactFrame {
        version: 1,
        frame_type: FrameType::DataConfirm,
        sender_short_id: compute_short_id(&known_peer),
        recipient_short_id: router.local_short_id(),
        msg_id: 7,
        frag_index: 0,
        frag_total: 1,
        ttl: MAX_MESH_TTL,
        payload: Bytes::from_static(b"hello-mesh"),
    }
    .encode();

    let forged_beacon = CompactFrame {
        version: 1,
        frame_type: FrameType::Beacon,
        sender_short_id: 0xDEAD_BEEF,
        recipient_short_id: 0xFFFF_FFFF,
        msg_id: 1,
        frag_index: 0,
        frag_total: 1,
        ttl: 1,
        payload: Bytes::from(vec![2u8; BEACON_V2_PAYLOAD_LEN]),
    }
    .encode();

    for i in 0..10_000 {
        let input = match i % 3 {
            0 => rng.mutate(&valid_data),
            1 => rng.mutate(&forged_beacon),
            _ => {
                let len = rng.next_usize(COMPACT_HEADER_SIZE + 160);
                let mut v = vec![0u8; len];
                rng.fill_bytes(&mut v);
                v
            }
        };
        let raw = Bytes::from(input);
        if let Ok(frame) = CompactFrame::decode(raw.clone()) {
            let round = CompactFrame::decode(frame.encode()).expect("roundtrip must decode");
            assert_eq!(frame, round);
        }
        if let Ok(res) = router.process_incoming_frame(
            raw,
            RadioTransportKind::BleCodedPhy,
            "fuzz-ble".to_string(),
            -70,
        ) {
            // No unauthenticated random/mutated beacon may ever pass BeaconV2 Ed25519 verification.
            assert!(
                !matches!(res, MeshProcessResult::BeaconDiscovered { .. }),
                "forged/mutated beacon unexpectedly passed BeaconV2 verification"
            );
        }
    }
}

#[test]
fn fuzz_smoke_dpi_morpher_10k_mutations_fail_closed() {
    let mut rng = Rng::new(0xADA0_0003);
    let morpher = DpiMorpher::from_key([0x5Au8; 32]);

    // Build a valid TLS 1.3 morphed record and verify mutations NEVER decrypt.
    let plaintext = b"classified-mesh-payload-stage6-fuzz-seed";
    let valid_wire = morpher.wrap_bytes(plaintext).expect("wrap must succeed");
    assert_eq!(
        morpher.unwrap_bytes(&valid_wire).expect("valid must unwrap"),
        plaintext
    );

    for i in 0..10_000 {
        let mutated = if i % 2 == 0 {
            let mut m = rng.mutate(&valid_wire);
            if m == valid_wire {
                m[0] ^= 0x01;
            }
            m
        } else {
            let len = rng.next_usize(600);
            let mut v = vec![0u8; len];
            rng.fill_bytes(&mut v);
            v
        };
        assert!(
            morpher.unwrap_bytes(&mutated).is_err(),
            "mutated or random TLS frame unexpectedly passed DpiMorpher AEAD"
        );
    }

    // Also verify all-zero key is always rejected.
    assert!(DpiMorpher::try_from_key([0u8; 32]).is_err());
}

#[test]
fn fuzz_smoke_gossip_envelope_10k_forged_inputs_never_verify() {
    let mut rng = Rng::new(0xADA0_0004);

    let id = Identity::generate("fuzz-gossip");
    let valid_env = GossipEnvelope::new_signed(
        &id,
        [0x99u8; 16],
        GossipPayload::Presence { status: 1 },
    )
    .expect("sign gossip");
    assert!(valid_env.verify());
    let valid_bytes = valid_env.to_bytes().expect("serialize gossip");

    for i in 0..10_000 {
        let candidate = if i % 2 == 0 {
            let mut m = rng.mutate(&valid_bytes);
            if m == valid_bytes {
                m[0] ^= 0x01;
            }
            m
        } else {
            let len = rng.next_usize(300);
            let mut v = vec![0u8; len];
            rng.fill_bytes(&mut v);
            v
        };

        if let Ok(env) = bounded_bincode().deserialize::<GossipEnvelope>(&candidate) {
            // Trailing bytes are ignored by the decoder, so compare the canonical re-encoding.
            if env.to_bytes().expect("re-encode") != valid_bytes {
                assert!(
                    !env.verify(),
                    "semantically mutated GossipEnvelope unexpectedly verified!"
                );
            }
        }
        let _ = bounded_bincode().deserialize::<GossipPayload>(&candidate);
        let _ = bounded_bincode().deserialize::<GroupCallSignal>(&candidate);
    }
}

#[test]
fn fuzz_smoke_bridge_manifest_and_lines_10k_inputs() {
    let mut rng = Rng::new(0xADA0_0005);
    let signing_key = SigningKey::from_bytes(&[0x31u8; 32]);
    let anchor = signing_key.verifying_key().to_bytes();

    let payload = BridgeManifestPayload {
        version: 1,
        issued_at_ms: 1_750_000_000_000,
        ttl_secs: 3600,
        max_attachment_bytes: Some(16 * 1024 * 1024),
        supports_realtime_calls: true,
        bridges: vec![ManifestBridgeEntry {
            id: "community-br-1".into(),
            address: "bridge.example.org".into(),
            port: 443,
            protocol: "websocket".into(),
            hostname: Some("bridge.example.org".into()),
            insecure: false,
            fingerprint_hex: "aa".repeat(32),
            shared_secret_hex: Some("bb".repeat(32)),
            priority: 100,
            is_active: true,
            front_domain: None,
            front_url: None,
            wire_format: Some("json".into()),
        }],
    };
    let signed = payload.to_signed(&signing_key).expect("sign manifest");
    assert!(signed.verify(&[anchor]).is_ok());
    let valid_json = serde_json::to_vec(&signed).expect("serialize manifest");

    let valid_line = format!(
        "obfs4 203.0.113.10:443 fingerprint={} secret={}",
        "11".repeat(32),
        "22".repeat(32)
    );
    assert!(BridgeConfig::from_bridge_line(&valid_line).is_ok());

    for i in 0..10_000 {
        let mutated_json = rng.mutate(&valid_json);
        if let Ok(m) = serde_json::from_slice::<SignedBridgeManifest>(&mutated_json) {
            // Compare decoded signature bytes: hex case / surrounding whitespace is a
            // semantically identical encoding of the same genuine signature.
            let orig_sig = hex::decode(signed.signature_hex.trim()).unwrap();
            let same_sig = hex::decode(m.signature_hex.trim()).ok().as_deref() == Some(orig_sig.as_slice());
            if m.payload_json != signed.payload_json || !same_sig {
                assert!(
                    m.verify(&[anchor]).is_err(),
                    "tampered manifest passed Ed25519 verification: payload_same={} sig_hex={:?} sigs={} threshold={:?}",
                    m.payload_json == signed.payload_json,
                    m.signature_hex,
                    m.signatures.len(),
                    m.threshold
                );
            }
            if let Ok(p) = m.parse_payload() {
                let _ = p.validate();
                let _ = p.validate_strict_production();
                let _ = p.check_ttl(1_750_000_001_000);
            }
        }

        let mutated_line = rng.mutate(valid_line.as_bytes());
        if let Ok(s) = std::str::from_utf8(&mutated_line) {
            let _ = BridgeConfig::from_bridge_line(s);
        }

        // Periodic adversarial control-character / CRLF injection probe.
        if i % 500 == 0 {
            let injected = format!(
                "obfs4 evil\u{1}host.example.org:443 fingerprint={}",
                "aa".repeat(32)
            );
            assert!(BridgeConfig::from_bridge_line(&injected).is_err());
        }
    }
}

#[test]
fn fuzz_smoke_double_ratchet_10k_adversarial_packets_preserve_state() {
    let mut rng = Rng::new(0xADA0_0006);

    let shared_secret = [0x44u8; 32];
    let bob_secret_bytes = [0x55u8; 32];
    let bob_pub = PublicKey::from(&StaticSecret::from(bob_secret_bytes)).to_bytes();

    let mut alice = RatchetState::init_sender(shared_secret, bob_pub);
    let mut bob = RatchetState::init_receiver(shared_secret, bob_secret_bytes);
    let ad = b"ADA-DR-AD-v1:alice-bob";

    let valid_msg = alice.encrypt_with_ad(b"first-valid-message", ad).unwrap();
    let valid_bytes = bincode::serialize(&valid_msg).unwrap();

    // Snapshot Bob's initial state before feeding 10,000 mutated/forged packets.
    let initial_root = bob.root_key;
    let initial_recv_count = bob.recv_count;
    let initial_skipped_len = bob.skipped_keys.len();

    for i in 0..10_000 {
        let candidate = if i % 2 == 0 {
            let mut m = rng.mutate(&valid_bytes);
            if m == valid_bytes {
                let last = m.len() - 1;
                m[last] ^= 0x80;
            }
            m
        } else {
            let len = rng.next_usize(320);
            let mut v = vec![0u8; len];
            rng.fill_bytes(&mut v);
            v
        };

        let _ = bounded_bincode().deserialize::<MessageHeader>(&candidate);
        if let Ok(mut forged_msg) = bounded_bincode().deserialize::<RatchetMessage>(&candidate) {
            // Also inject extreme counter skips to verify MAX_SKIP anti-DoS cap never panics.
            if i % 100 == 0 {
                forged_msg.header.message_number = u32::MAX;
                forged_msg.header.prev_chain_len = u32::MAX;
            }
            let canonical = bincode::serialize(&forged_msg).expect("re-encode");
            if canonical != valid_bytes {
                assert!(
                    bob.decrypt_with_ad(&forged_msg, ad).is_err(),
                    "forged/mutated RatchetMessage unexpectedly decrypted"
                );
                assert_eq!(bob.root_key, initial_root);
                assert_eq!(bob.recv_count, initial_recv_count);
                assert_eq!(bob.skipped_keys.len(), initial_skipped_len);
            }
        }
    }

    // After 10,000 adversarial packets, the genuine message MUST still decrypt cleanly!
    let recovered = bob
        .decrypt_with_ad(&valid_msg, ad)
        .expect("genuine message must still decrypt after 10k adversarial packets");
    assert_eq!(recovered, b"first-valid-message");
}
