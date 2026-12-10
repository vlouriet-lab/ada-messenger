#![no_main]

use ada_core::network::dpi::DpiMorpher;
use libfuzzer_sys::fuzz_target;

const FUZZ_KEY: [u8; 32] = [0xA5u8; 32];

fuzz_target!(|data: &[u8]| {
    let morpher = DpiMorpher::from_key(FUZZ_KEY);

    // 1. Fuzz untrusted TLS 1.3 record framing, length bounds, AAD, Poly1305 AEAD,
    //    and multi-record fragmentation reassembly.
    let _ = morpher.unwrap_bytes(data);

    // 2. Fuzz dynamic key derivation from arbitrary key bytes (must reject all-zero).
    if data.len() >= 32 {
        let mut key = [0u8; 32];
        key.copy_from_slice(&data[..32]);
        if let Ok(dyn_morpher) = DpiMorpher::try_from_key(key) {
            let _ = dyn_morpher.unwrap_bytes(&data[32..]);
        }
    }

    // 3. Fuzz wrap -> unwrap roundtrip on bounded payloads (up to 64 KiB for fuzz speed).
    if data.len() <= 65_536 {
        let wrapped = morpher
            .wrap_bytes(data)
            .expect("DpiMorpher::wrap_bytes must succeed for valid key and <= 64 KiB payload");
        let unwrapped = morpher
            .unwrap_bytes(&wrapped)
            .expect("DpiMorpher::unwrap_bytes must recover freshly wrapped bytes");
        assert_eq!(unwrapped.as_slice(), data);
    }

    // 4. Fuzz passphrase KDF path on arbitrary UTF-8 input.
    if let Ok(pass) = std::str::from_utf8(data) {
        if pass.len() <= 256 {
            let p_morpher = DpiMorpher::from_passphrase(pass);
            let _ = p_morpher.unwrap_bytes(data);
        }
    }
});
