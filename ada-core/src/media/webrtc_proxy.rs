use crate::identity::PeerId;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

/// Maximum WebRTC UDP datagram accepted by the local loopback proxy (MTU + headroom).
const MAX_WEBRTC_UDP_BYTES: usize = 1600;
/// Per-second outbound packet cap to prevent localhost flood DoS.
const MAX_PACKETS_PER_SEC: u32 = 2500;
/// Explicit control prefix for authenticated client port rebinding: `b"ADAPROXY" || token(16)`.
pub const PROXY_AUTH_MAGIC: &[u8; 8] = b"ADAPROXY";
/// RFC 5389 STUN magic cookie (`0x2112A442`).
const STUN_MAGIC_COOKIE: [u8; 4] = [0x21, 0x12, 0xA4, 0x42];

/// ICE credentials parsed from E2EE SDP Offer/Answer used to cryptographically
/// authenticate the local libwebrtc socket before pinning or rebinding `client_addr`.
#[derive(Clone, Debug, Default)]
pub struct IceCredentials {
    pub local_ufrag: String,
    pub remote_ufrag: String,
    pub remote_pwd: String,
}

/// Extract `(ice-ufrag, ice-pwd)` from an SDP offer/answer string.
pub fn extract_sdp_ice_credentials(sdp: &str) -> Option<(String, String)> {
    let mut ufrag: Option<String> = None;
    let mut pwd: Option<String> = None;
    for raw_line in sdp.lines() {
        let line = raw_line.trim();
        if let Some(val) = line.strip_prefix("a=ice-ufrag:") {
            if !val.trim().is_empty() && ufrag.is_none() {
                ufrag = Some(val.trim().to_string());
            }
        } else if let Some(val) = line.strip_prefix("a=ice-pwd:") {
            if !val.trim().is_empty() && pwd.is_none() {
                pwd = Some(val.trim().to_string());
            }
        }
        if ufrag.is_some() && pwd.is_some() {
            break;
        }
    }
    match (ufrag, pwd) {
        (Some(u), Some(p)) => Some((u, p)),
        _ => None,
    }
}

/// RFC 7983 multiplex byte check: STUN (`0..=3`), DTLS (`20..=63`), RTP/RTCP (`128..=191`).
#[inline]
fn is_valid_webrtc_packet(pkt: &[u8]) -> bool {
    let Some(&b0) = pkt.first() else {
        return false;
    };
    matches!(b0, 0..=3 | 20..=63 | 128..=191)
}

#[inline]
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Minimal FIPS 180-4 SHA-1 used ONLY for RFC 5389 STUN `MESSAGE-INTEGRITY` (HMAC-SHA1).
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 80];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32),
                _ => (b ^ c ^ d, 0xCA62C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut out = [0u8; 20];
    out[0..4].copy_from_slice(&h0.to_be_bytes());
    out[4..8].copy_from_slice(&h1.to_be_bytes());
    out[8..12].copy_from_slice(&h2.to_be_bytes());
    out[12..16].copy_from_slice(&h3.to_be_bytes());
    out[16..20].copy_from_slice(&h4.to_be_bytes());
    out
}

fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = sha1(key);
        key_block[..20].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner = Vec::with_capacity(64 + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = sha1(&inner);

    let mut outer = [0u8; 84];
    outer[..64].copy_from_slice(&opad);
    outer[64..84].copy_from_slice(&inner_hash);
    sha1(&outer)
}

/// Verify an RFC 5389 STUN Binding Request carrying `USERNAME = <remote_ufrag>:<local_ufrag>`
/// and a valid `MESSAGE-INTEGRITY` HMAC-SHA1 computed with `remote_pwd`.
pub fn verify_stun_binding_auth(pkt: &[u8], creds: &IceCredentials) -> bool {
    if pkt.len() < 20 || pkt[4..8] != STUN_MAGIC_COOKIE {
        return false;
    }
    // RFC 5389: top two bits must be 00, message length multiple of 4.
    if (pkt[0] & 0xC0) != 0 {
        return false;
    }
    let msg_len = u16::from_be_bytes([pkt[2], pkt[3]]) as usize;
    if msg_len % 4 != 0 || 20 + msg_len > pkt.len() {
        return false;
    }

    let expected_username = format!("{}:{}", creds.remote_ufrag, creds.local_ufrag);
    let mut saw_valid_username = false;
    let mut offset = 20usize;
    let end = 20 + msg_len;

    while offset + 4 <= end {
        let attr_type = u16::from_be_bytes([pkt[offset], pkt[offset + 1]]);
        let attr_len = u16::from_be_bytes([pkt[offset + 2], pkt[offset + 3]]) as usize;
        let val_start = offset + 4;
        let val_end = val_start + attr_len;
        if val_end > end {
            return false;
        }
        match attr_type {
            // USERNAME (0x0006)
            0x0006 => {
                if let Ok(u) = std::str::from_utf8(&pkt[val_start..val_end]) {
                    if u == expected_username {
                        saw_valid_username = true;
                    }
                }
            }
            // MESSAGE-INTEGRITY (0x0008): 20-byte HMAC-SHA1 over header+preceding attrs
            // with STUN header length adjusted to include MESSAGE-INTEGRITY (offset + 24 - 20).
            0x0008 => {
                if attr_len != 20 || !saw_valid_username || creds.remote_pwd.is_empty() {
                    return false;
                }
                let adjusted_len = (offset + 24 - 20) as u16;
                let mut to_mac = Vec::with_capacity(offset);
                to_mac.extend_from_slice(&pkt[..2]);
                to_mac.extend_from_slice(&adjusted_len.to_be_bytes());
                to_mac.extend_from_slice(&pkt[4..offset]);
                let expected_mac = hmac_sha1(creds.remote_pwd.as_bytes(), &to_mac);
                return constant_time_eq(&expected_mac, &pkt[val_start..val_end]);
            }
            _ => {}
        }
        let padded = (attr_len + 3) & !3;
        offset = val_start + padded;
    }
    false
}

/// Authenticated Local UDP Media Proxy for WebRTC.
///
/// Binds strictly to `127.0.0.1:0` and proxies datagrams to/from the given peer
/// via the overarching ADA-core transport (Circuit A Relay / Bridge / Circuit B Direct).
///
/// Security hardening:
/// - Rejects any non-loopback datagram or packet exceeding `MAX_WEBRTC_UDP_BYTES`.
/// - Enforces RFC 7983 WebRTC packet framing and per-second rate caps.
/// - Prevents localhost `client_addr` hijacking by other processes via immutable port
///   pinning + cryptographic STUN `MESSAGE-INTEGRITY` (`remote_ice_pwd`) / per-session
///   16-byte `ADAPROXY` auth token verification.
pub struct WebRtcProxy {
    _peer_id: PeerId,
    local_addr: SocketAddr,
    auth_token: [u8; 16],
    ice_creds: Arc<parking_lot::RwLock<Option<IceCredentials>>>,
    inbound_tx: mpsc::Sender<Vec<u8>>,
    task: Option<JoinHandle<()>>,
}

impl WebRtcProxy {
    /// Starts the local media proxy.
    /// `outbound_tx` forwards authenticated local UDP traffic into ada-core's policy router.
    pub async fn start(
        peer_id: PeerId,
        outbound_tx: mpsc::Sender<Vec<u8>>,
    ) -> crate::error::Result<Self> {
        let socket = UdpSocket::bind("127.0.0.1:0").await.map_err(|e| {
            crate::error::ADAError::Network(format!("Failed to bind media proxy socket: {}", e))
        })?;

        let local_addr = socket.local_addr().map_err(|e| {
            crate::error::ADAError::Network(format!(
                "Failed to get local addr for media proxy: {}",
                e
            ))
        })?;

        let mut auth_token = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut auth_token);
        let ice_creds: Arc<parking_lot::RwLock<Option<IceCredentials>>> =
            Arc::new(parking_lot::RwLock::new(None));

        tracing::info!(
            "Started authenticated WebRTC proxy for peer {} on {}",
            hex::encode(&peer_id.0),
            local_addr
        );

        let socket = Arc::new(socket);
        let rx_socket = socket.clone();
        let ice_creds_task = ice_creds.clone();

        let (inbound_tx, mut inbound_rx) = mpsc::channel::<Vec<u8>>(1024);
        let mut buf = vec![0u8; MAX_WEBRTC_UDP_BYTES + 64];

        let task = tokio::spawn(async move {
            let mut client_addr: Option<SocketAddr> = None;
            let mut window_start = Instant::now();
            let mut window_packets: u32 = 0;

            loop {
                tokio::select! {
                    recv_res = rx_socket.recv_from(&mut buf) => {
                        match recv_res {
                            Ok((size, addr)) => {
                                // 1. Strict loopback check.
                                if !addr.ip().is_loopback() {
                                    continue;
                                }
                                // 2. Size cap.
                                if size == 0 || size > MAX_WEBRTC_UDP_BYTES {
                                    continue;
                                }
                                // 3. Rate cap.
                                let now = Instant::now();
                                if now.duration_since(window_start).as_secs() >= 1 {
                                    window_start = now;
                                    window_packets = 0;
                                }
                                window_packets = window_packets.saturating_add(1);
                                if window_packets > MAX_PACKETS_PER_SEC {
                                    continue;
                                }

                                let pkt = &buf[..size];

                                // 4. Explicit authenticated rebind handshake: b"ADAPROXY" || token(16).
                                if size == 24 && pkt.starts_with(PROXY_AUTH_MAGIC) {
                                    if constant_time_eq(&pkt[8..24], &auth_token) {
                                        client_addr = Some(addr);
                                    } else {
                                        tracing::warn!(
                                            "webrtc_proxy: rejected invalid auth handshake from {}",
                                            addr
                                        );
                                    }
                                    continue;
                                }

                                // 5. Must look like a valid RFC 7983 WebRTC packet (STUN/DTLS/RTP/RTCP).
                                if !is_valid_webrtc_packet(pkt) {
                                    continue;
                                }

                                // 6. Authenticated client-port pinning (prevents localhost UDP hijack).
                                if client_addr != Some(addr) {
                                    let creds_opt = ice_creds_task.read().clone();
                                    let authorized_bind = match creds_opt {
                                        Some(ref creds)
                                            if !creds.local_ufrag.is_empty()
                                                && !creds.remote_ufrag.is_empty()
                                                && !creds.remote_pwd.is_empty() =>
                                        {
                                            // Full ICE credentials known: require valid STUN
                                            // USERNAME + HMAC-SHA1 MESSAGE-INTEGRITY to pin or re-pin.
                                            verify_stun_binding_auth(pkt, creds)
                                        }
                                        _ => {
                                            // Pre-SDP fallback: only pin the first valid loopback
                                            // sender; never allow another local port to hijack it.
                                            client_addr.is_none()
                                        }
                                    };
                                    if !authorized_bind {
                                        tracing::debug!(
                                            "webrtc_proxy: dropped unauthenticated packet from {} (pinned={:?})",
                                            addr,
                                            client_addr
                                        );
                                        continue;
                                    }
                                    client_addr = Some(addr);
                                }

                                let _ = outbound_tx.try_send(pkt.to_vec());
                            }
                            Err(e) => {
                                tracing::debug!("Local WebRtc proxy read error: {}", e);
                                break;
                            }
                        }
                    }
                    inbound_msg = inbound_rx.recv() => {
                        match inbound_msg {
                            Some(payload) => {
                                if payload.len() <= MAX_WEBRTC_UDP_BYTES {
                                    if let Some(addr) = client_addr {
                                        let _ = rx_socket.send_to(&payload, addr).await;
                                    }
                                }
                            }
                            None => break,
                        }
                    }
                }
            }
        });

        Ok(Self {
            _peer_id: peer_id,
            local_addr,
            auth_token,
            ice_creds,
            inbound_tx,
            task: Some(task),
        })
    }

    pub fn local_port(&self) -> u16 {
        self.local_addr.port()
    }

    /// Per-session 16-byte proxy token for authenticated rebind handshakes.
    pub fn auth_token(&self) -> [u8; 16] {
        self.auth_token
    }

    /// Update local ICE ufrag extracted from our outbound Offer/Answer SDP.
    pub fn set_local_ice_ufrag(&self, local_ufrag: String) {
        let mut guard = self.ice_creds.write();
        let entry = guard.get_or_insert_with(IceCredentials::default);
        entry.local_ufrag = local_ufrag;
    }

    /// Update remote ICE credentials extracted from the peer's E2EE Offer/Answer SDP.
    pub fn set_remote_ice_credentials(&self, remote_ufrag: String, remote_pwd: String) {
        let mut guard = self.ice_creds.write();
        let entry = guard.get_or_insert_with(IceCredentials::default);
        entry.remote_ufrag = remote_ufrag;
        entry.remote_pwd = remote_pwd;
    }

    /// Push an incoming packet from the ADA network to the pinned local WebRTC stack.
    pub fn deliver_inbound(&self, payload: Vec<u8>) {
        if payload.len() <= MAX_WEBRTC_UDP_BYTES {
            let _ = self.inbound_tx.try_send(payload);
        }
    }
}

impl Drop for WebRtcProxy {
    fn drop(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_signed_stun_request(username: &str, pwd: &str) -> Vec<u8> {
        let mut pkt = Vec::new();
        // Binding Request (0x0001), placeholder length, magic cookie, 12B txn id
        pkt.extend_from_slice(&0x0001u16.to_be_bytes());
        pkt.extend_from_slice(&0u16.to_be_bytes());
        pkt.extend_from_slice(&STUN_MAGIC_COOKIE);
        pkt.extend_from_slice(&[0x42u8; 12]);

        // USERNAME attr (0x0006)
        let u_bytes = username.as_bytes();
        pkt.extend_from_slice(&0x0006u16.to_be_bytes());
        pkt.extend_from_slice(&(u_bytes.len() as u16).to_be_bytes());
        pkt.extend_from_slice(u_bytes);
        while (pkt.len() % 4) != 0 {
            pkt.push(0);
        }

        // Compute MESSAGE-INTEGRITY with adjusted length = (pkt.len() - 20 + 24)
        let mi_len = (pkt.len() - 20 + 24) as u16;
        pkt[2..4].copy_from_slice(&mi_len.to_be_bytes());
        let mac = hmac_sha1(pwd.as_bytes(), &pkt);

        pkt.extend_from_slice(&0x0008u16.to_be_bytes());
        pkt.extend_from_slice(&20u16.to_be_bytes());
        pkt.extend_from_slice(&mac);
        pkt
    }

    #[test]
    fn stun_binding_auth_verifies_hmac_and_rejects_forgery() {
        let creds = IceCredentials {
            local_ufrag: "locU".into(),
            remote_ufrag: "remU".into(),
            remote_pwd: "superSecretIcePassword1234".into(),
        };
        let valid = build_signed_stun_request("remU:locU", &creds.remote_pwd);
        assert!(verify_stun_binding_auth(&valid, &creds));

        let wrong_pwd = build_signed_stun_request("remU:locU", "attackerPassword");
        assert!(!verify_stun_binding_auth(&wrong_pwd, &creds));

        let wrong_user = build_signed_stun_request("other:locU", &creds.remote_pwd);
        assert!(!verify_stun_binding_auth(&wrong_user, &creds));
    }

    #[tokio::test]
    async fn proxy_blocks_unauthenticated_hijack_and_accepts_authenticated_rebind() {
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(16);
        let proxy = WebRtcProxy::start(PeerId([7u8; 32]), tx)
            .await
            .expect("proxy start");
        let port = proxy.local_port();
        proxy.set_local_ice_ufrag("loc1".into());
        proxy.set_remote_ice_credentials("rem1".into(), "secretIcePwd99999999".into());

        let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let legit = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        // Attacker sends forged STUN / raw RTP without ICE pwd -> MUST be dropped!
        let forged = build_signed_stun_request("rem1:loc1", "wrong");
        attacker.send_to(&forged, ("127.0.0.1", port)).await.unwrap();
        attacker
            .send_to(&[0x80, 0x6f, 0x00, 0x01, 0xaa, 0xbb], ("127.0.0.1", port))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(80), rx.recv())
                .await
                .is_err(),
            "unauthenticated localhost process must not inject packets"
        );

        // Legit WebRTC sends signed STUN binding request -> pins legit socket and forwards!
        let valid_stun = build_signed_stun_request("rem1:loc1", "secretIcePwd99999999");
        legit
            .send_to(&valid_stun, ("127.0.0.1", port))
            .await
            .unwrap();
        let received = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .expect("timed out")
            .expect("closed");
        assert_eq!(received, valid_stun);

        // Once pinned, legit RTP flows; attacker still cannot hijack!
        let rtp = vec![0x80, 0x6f, 0x00, 0x02, 1, 2, 3, 4];
        legit.send_to(&rtp, ("127.0.0.1", port)).await.unwrap();
        let rtp_rx = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(rtp_rx, rtp);

        // Attacker tries to hijack pinned port -> dropped!
        attacker.send_to(&rtp, ("127.0.0.1", port)).await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(80), rx.recv())
                .await
                .is_err()
        );
    }
}
