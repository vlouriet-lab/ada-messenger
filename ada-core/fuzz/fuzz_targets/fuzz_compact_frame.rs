#![no_main]

use ada_core::network::mesh_radio::{
    compute_beacon_tag, CompactFrame, FrameType, MeshRadioRouter, RadioTransportKind,
};
use bytes::Bytes;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let raw = Bytes::copy_from_slice(data);

    // 1. Direct CompactFrame binary parser + roundtrip consistency.
    if let Ok(frame) = CompactFrame::decode(raw.clone()) {
        let reencoded = frame.encode();
        let decoded_again = CompactFrame::decode(reencoded)
            .expect("valid decoded CompactFrame must always re-encode/decode cleanly");
        assert_eq!(frame.version, decoded_again.version);
        assert_eq!(frame.frame_type, decoded_again.frame_type);
        assert_eq!(frame.sender_short_id, decoded_again.sender_short_id);
        assert_eq!(frame.recipient_short_id, decoded_again.recipient_short_id);
        assert_eq!(frame.msg_id, decoded_again.msg_id);
        assert_eq!(frame.frag_index, decoded_again.frag_index);
        assert_eq!(frame.frag_total, decoded_again.frag_total);
        assert_eq!(frame.ttl, decoded_again.ttl);
        assert_eq!(frame.payload, decoded_again.payload);
    }

    // 2. Full MeshRadioRouter incoming frame state machine (BeaconV2 verification,
    //    anti-DoS fragment reassembly caps, ACK handling, multi-hop relay).
    let router = MeshRadioRouter::new([0x11u8; 32]);
    router.register_known_peer([0x22u8; 32]);
    let _ = router.process_incoming_frame(
        raw.clone(),
        RadioTransportKind::BleCodedPhy,
        "fuzz-ble-peer".to_string(),
        -72,
    );

    // 3. Fragmentation edge cases (arbitrary MTU, TTL, payload lengths).
    if data.len() >= 4 {
        let mtu = usize::from(u16::from_be_bytes([data[0], data[1]]));
        let ttl = data[2];
        let payload = Bytes::copy_from_slice(&data[3..]);
        let _ = CompactFrame::fragment_payload(
            FrameType::DataConfirm,
            0x0102_0304,
            0x0506_0708,
            42,
            payload,
            mtu,
            ttl,
        );
    }

    // 4. Beacon tag KDF on arbitrary inputs.
    if data.len() >= 48 {
        let mut peer_id = [0u8; 32];
        peer_id.copy_from_slice(&data[..32]);
        let epoch = u64::from_be_bytes(data[32..40].try_into().unwrap());
        let nonce: [u8; 8] = data[40..48].try_into().unwrap();
        let _ = compute_beacon_tag(&peer_id, epoch, &nonce);
    }
});
