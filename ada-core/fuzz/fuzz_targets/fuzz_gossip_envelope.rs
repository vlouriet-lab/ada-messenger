#![no_main]

use ada_core::network::gossip::{GossipEnvelope, GossipPayload, GroupCallSignal};
use bincode::Options;
use libfuzzer_sys::fuzz_target;

const MAX_GOSSIP_FUZZ_BYTES: u64 = 256 * 1024;

fn bounded_bincode() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .with_limit(MAX_GOSSIP_FUZZ_BYTES)
}

fuzz_target!(|data: &[u8]| {

    // 1. Fuzz full GossipEnvelope binary wire decoding & Ed25519 signature verification.
    if let Ok(envelope) = bounded_bincode().deserialize::<GossipEnvelope>(data) {
        let _ = envelope.verify();
        let _ = envelope.to_bytes();
    }

    // 2. Fuzz inner GossipPayload and GroupCallSignal enums directly.
    let _ = bounded_bincode().deserialize::<GossipPayload>(data);
    let _ = bounded_bincode().deserialize::<GroupCallSignal>(data);
});
