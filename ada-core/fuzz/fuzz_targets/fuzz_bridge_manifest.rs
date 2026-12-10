#![no_main]

use ada_core::bridge::bridge::BridgeConfig;
use ada_core::bridge::manifest::{BridgeManifestPayload, SignedBridgeManifest};
use libfuzzer_sys::fuzz_target;

const FUZZ_ANCHOR: [u8; 32] = [0x42u8; 32];

fuzz_target!(|data: &[u8]| {
    // 1. Fuzz SignedBridgeManifest JSON parser, single & M-of-N quorum signature verification,
    //    and strict payload/TTL validation.
    if let Ok(manifest) = serde_json::from_slice::<SignedBridgeManifest>(data) {
        let _ = manifest.verify(&[FUZZ_ANCHOR]);
        let _ = manifest.verify_with_quorum(&[FUZZ_ANCHOR], 2);
        if let Ok(payload) = manifest.parse_payload() {
            let _ = payload.validate();
            let _ = payload.validate_strict_production();
            let _ = payload.check_ttl(1_750_000_000_000);
        }
    }

    // 2. Fuzz BridgeManifestPayload directly.
    if let Ok(payload) = serde_json::from_slice::<BridgeManifestPayload>(data) {
        let _ = payload.validate();
        let _ = payload.validate_strict_production();
        let _ = payload.check_ttl(1_750_000_000_000);
    }

    // 3. Fuzz manual Tor-style bridge line parser (`obfs4 host:port fingerprint=... secret=...`).
    if let Ok(line) = std::str::from_utf8(data) {
        let _ = BridgeConfig::from_bridge_line(line);
    }
});
