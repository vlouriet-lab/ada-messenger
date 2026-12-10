#![no_main]

use ada_core::crypto::ratchet::{MessageHeader, RatchetMessage, RatchetState};
use bincode::Options;
use libfuzzer_sys::fuzz_target;

const MAX_RATCHET_FUZZ_BYTES: u64 = 512 * 1024;

fn bounded_bincode() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .with_limit(MAX_RATCHET_FUZZ_BYTES)
}

fuzz_target!(|data: &[u8]| {

    // 1. Fuzz standalone MessageHeader deserialization.
    let _ = bounded_bincode().deserialize::<MessageHeader>(data);

    // 2. Fuzz RatchetMessage deserialization and adversarial decryption against
    //    an initialised receiver state (must never panic or corrupt state on forged packets).
    if let Ok(msg) = bounded_bincode().deserialize::<RatchetMessage>(data) {
        let shared_secret = [0x33u8; 32];
        let bob_dh_secret = [0x77u8; 32];
        let mut bob = RatchetState::init_receiver(shared_secret, bob_dh_secret);
        let root_before = bob.root_key;
        let recv_before = bob.recv_count;

        let res = bob.decrypt_with_ad(&msg, b"ADA-DR-AD-v1:fuzz");
        if res.is_err() {
            // Transactional rollback invariant: failed decryption must never mutate ratchet state.
            assert_eq!(bob.root_key, root_before);
            assert_eq!(bob.recv_count, recv_before);
        }
    }
});
