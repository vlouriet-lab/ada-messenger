//! Authenticated obfuscated stream transport (`ada-obfs-v2`)
//!
//! Backed directly by `DpiMorpherStream` (`network::dpi`):
//! - Ephemeral X25519 Forward-Secret handshake authenticated with per-bridge PSK
//! - ChaCha20-Poly1305 AEAD with monotonic 64-bit sequence numbers in nonce & AAD
//! - 4-byte logical length framing (up to 4 MiB, removes the legacy 64 KiB `u16` bug)
//! - RFC 8446 §5.1 `<= 16_384` B TLS 1.3 record framing with discrete bucket padding
//! - 60s handshake timestamp freshness + bounded replay cache (anti-active-probing)
//! - Strictly forbids all-zero `[0u8; 32]` shared secrets

use crate::error::{ADAError, Result};
use crate::network::dpi::{DpiMorpherStream, HandshakeReplayCache, TimingProfile};
use std::sync::OnceLock;
use tokio::net::TcpStream;
use tokio::time::{timeout, Duration};

/// TCP connect timeout.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

fn global_server_replay_cache() -> &'static HandshakeReplayCache {
    static CACHE: OnceLock<HandshakeReplayCache> = OnceLock::new();
    CACHE.get_or_init(HandshakeReplayCache::default)
}

/// An authenticated, forward-secret obfuscated TCP stream (`ada-obfs-v2`).
pub struct ObfsStream {
    inner: DpiMorpherStream<TcpStream>,
}

impl ObfsStream {
    /// Connect to a server and perform the authenticated X25519 FS handshake as client.
    pub async fn connect_client(addr: &str, port: u16, shared_secret: &[u8; 32]) -> Result<Self> {
        Self::connect_client_with_profile(addr, port, shared_secret, TimingProfile::BurstSafe).await
    }

    pub async fn connect_client_with_profile(
        addr: &str,
        port: u16,
        shared_secret: &[u8; 32],
        timing: TimingProfile,
    ) -> Result<Self> {
        if shared_secret.iter().all(|&b| b == 0) {
            return Err(ADAError::Crypto(
                "ada-obfs-v2 refuses all-zero shared_secret".into(),
            ));
        }
        let stream = timeout(
            CONNECT_TIMEOUT,
            TcpStream::connect(format!("{}:{}", addr, port)),
        )
        .await
        .map_err(|_| ADAError::Network("ada-obfs-v2 connect timeout".into()))?
        .map_err(|e| ADAError::Network(format!("ada-obfs-v2 connect: {}", e)))?;

        let morphed = DpiMorpherStream::connect_client(stream, shared_secret, timing).await?;
        Ok(Self { inner: morphed })
    }

    /// Accept an inbound obfuscated stream (server side) using the global replay cache.
    pub async fn accept_server(stream: TcpStream, shared_secret: &[u8; 32]) -> Result<Self> {
        Self::accept_server_with_replay_cache(
            stream,
            shared_secret,
            global_server_replay_cache(),
            TimingProfile::BurstSafe,
        )
        .await
    }

    pub async fn accept_server_with_replay_cache(
        stream: TcpStream,
        shared_secret: &[u8; 32],
        replay_cache: &HandshakeReplayCache,
        timing: TimingProfile,
    ) -> Result<Self> {
        if shared_secret.iter().all(|&b| b == 0) {
            return Err(ADAError::Crypto(
                "ada-obfs-v2 server refuses all-zero shared_secret".into(),
            ));
        }
        let morphed =
            DpiMorpherStream::accept_server(stream, shared_secret, replay_cache, timing).await?;
        Ok(Self { inner: morphed })
    }

    /// Send an authenticated, bucket-padded, auto-fragmented payload (up to 4 MiB).
    pub async fn send(&mut self, plaintext: &[u8]) -> Result<()> {
        self.inner.send(plaintext).await
    }

    /// Receive, verify AEAD tag, and reassemble a logical payload.
    pub async fn recv(&mut self) -> Result<Vec<u8>> {
        self.inner.recv().await
    }
}

/// Probe whether an `ada-obfs-v2` handshake to `addr:port` can be completed.
pub async fn probe(addr: &str, port: u16, shared_secret: &[u8; 32]) -> bool {
    ObfsStream::connect_client(addr, port, shared_secret)
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn rejects_all_zero_secret() {
        let err = ObfsStream::connect_client("127.0.0.1", 1, &[0u8; 32])
            .await
            .err()
            .expect("zero secret must be rejected");
        assert!(err.to_string().contains("all-zero"));
    }

    #[tokio::test]
    async fn client_and_server_roundtrip_small_and_over_64k_payloads() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let secret = [0x42u8; 32];
        let cache = HandshakeReplayCache::default();

        let server_secret = secret;
        let server_cache = cache.clone();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut srv = ObfsStream::accept_server_with_replay_cache(
                stream,
                &server_secret,
                &server_cache,
                TimingProfile::BurstSafe,
            )
            .await
            .expect("server handshake");

            let small = srv.recv().await.expect("recv small");
            assert_eq!(small, b"hello ada-obfs-v2");
            srv.send(b"ack-v2").await.expect("send small");

            // > 64 KiB payload (previously silently truncated by u16 length!)
            let big = srv.recv().await.expect("recv >64KiB");
            assert_eq!(big.len(), 80_000);
            srv.send(&big).await.expect("echo >64KiB");
        });

        let mut client = ObfsStream::connect_client("127.0.0.1", port, &secret)
            .await
            .expect("client handshake");
        client.send(b"hello ada-obfs-v2").await.expect("send small");
        assert_eq!(client.recv().await.expect("recv ack"), b"ack-v2");

        let large_payload = vec![0x7Eu8; 80_000];
        client.send(&large_payload).await.expect("send >64KiB");
        let echoed = client.recv().await.expect("recv echoed >64KiB");
        assert_eq!(echoed, large_payload);

        server.await.expect("server join");
    }

    #[tokio::test]
    async fn server_rejects_wrong_secret_probe() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server_secret = [0x11u8; 32];
        let wrong_secret = [0x22u8; 32];
        let cache = HandshakeReplayCache::default();

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            ObfsStream::accept_server_with_replay_cache(
                stream,
                &server_secret,
                &cache,
                TimingProfile::BurstSafe,
            )
            .await
        });

        let client_res = ObfsStream::connect_client("127.0.0.1", port, &wrong_secret).await;
        assert!(client_res.is_err());
        assert!(server.await.unwrap().is_err());
    }
}
