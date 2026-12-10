#![no_main]

use ada_core::bridge::mailbox::{BridgeEnvelope, BridgeFrame};
use ada_core::group::sender_keys::{SenderKeyDistribution, SenderKeyMessage};
use ada_core::messaging::session::WireEnvelope;
use ada_core::messaging::types::{Message, MessageKind};
use bincode::Options;
use libfuzzer_sys::fuzz_target;

const MAX_FUZZ_BINCODE_BYTES: u64 = 256 * 1024;

fn bounded_bincode() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .allow_trailing_bytes()
        .with_limit(MAX_FUZZ_BINCODE_BYTES)
}

fuzz_target!(|data: &[u8]| {

    // 1. Fuzz inner Message deserialization & signing transcript.
    if let Ok(msg) = bounded_bincode().deserialize::<Message>(data) {
        let _ = msg.bytes_to_sign();
        match &msg.kind {
            MessageKind::Text(txt) => {
                let _ = txt.len();
            }
            MessageKind::File {
                name, mime_type, ..
            } => {
                let _ = name.len();
                let _ = mime_type.len();
            }
            MessageKind::BlobRef {
                name, mime_type, ..
            } => {
                let _ = name.len();
                let _ = mime_type.len();
            }
            MessageKind::Reaction { emoji, .. } => {
                let _ = emoji.len();
            }
            _ => {}
        }
    }

    // 2. Fuzz outermost Iroh WireEnvelope (DM / Group / WebRtcProxy).
    if let Ok(envelope) = bounded_bincode().deserialize::<WireEnvelope>(data) {
        match envelope {
            WireEnvelope::Dm(enc_wire) => {
                let _ = enc_wire.ratchet_message.len();
                let _ = enc_wire.x3dh_ephemeral;
                let _ = enc_wire.pq_ciphertext.as_ref().map(|c| c.len());
            }
            WireEnvelope::Group(skm) => {
                let _ = skm.ciphertext.ciphertext.len();
                let _ = skm.signature.len();
            }
            WireEnvelope::WebRtcProxy(proxy_bytes) => {
                let _ = proxy_bytes.len();
            }
        }
    }

    // 3. Fuzz Bridge transport frames & envelopes (both Bincode and JSON wire modes).
    let _ = bounded_bincode().deserialize::<BridgeFrame>(data);
    let _ = serde_json::from_slice::<BridgeFrame>(data);
    let _ = bounded_bincode().deserialize::<BridgeEnvelope>(data);
    let _ = serde_json::from_slice::<BridgeEnvelope>(data);

    // 4. Fuzz Group SenderKey wire types.
    let _ = bounded_bincode().deserialize::<SenderKeyDistribution>(data);
    let _ = bounded_bincode().deserialize::<SenderKeyMessage>(data);
});
