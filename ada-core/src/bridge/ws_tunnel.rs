//! WebSocket TLS tunnel transport
//!
//! Wraps all traffic in WebSocket frames over TLS so it looks like
//! harmless HTTPS WebSocket traffic to DPI systems.
//!
//! The tunnel is a bidirectional byte-stream:
//!   connect() → tokio::io::{AsyncRead, AsyncWrite} handle
//!
//! Uses `tokio-tungstenite` (already in Cargo.toml).

use crate::error::{ADAError, Result};
use futures::{SinkExt, StreamExt};
use std::time::{Duration, Instant};
use tokio_tungstenite::{
    connect_async_tls_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::{HeaderValue, Uri},
        Message as WsMessage,
    },
};

/// Maximum duration to wait for TCP+TLS+WebSocket upgrade handshake before failing over.
pub const WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Maximum duration to flush an outgoing WebSocket frame before declaring the link stalled.
pub const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Interval between proactive WebSocket Ping keepalives when the link is idle.
pub const WS_PING_INTERVAL: Duration = Duration::from_secs(25);
/// Maximum wait for a Pong (or any frame) after sending a Ping before tearing down a half-open socket.
pub const WS_PONG_TIMEOUT: Duration = Duration::from_secs(15);

/// A bidirectional byte-channel multiplexed over a single WebSocket connection.
/// Incoming binary frames are delivered via an internal channel and properly
/// awaited — `recv()` blocks until data arrives or the tunnel is closed.
pub struct WsTunnel {
    /// Receiver for incoming binary messages from the background task
    read_rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    /// Leftover bytes from a partially consumed message
    partial: Vec<u8>,
    /// Outgoing frame sender half
    write_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    /// Background task handle (aborted on drop)
    _task: tokio::task::JoinHandle<()>,
}

impl WsTunnel {
    pub fn has_buffered_bytes(&self) -> bool {
        !self.partial.is_empty()
    }

    /// Connect to `wss://hostname:port/path` using the given SNI hostname.
    pub async fn connect(address: &str, port: u16, hostname: &str) -> Result<Self> {
        Self::connect_with_options(address, port, hostname, false).await
    }

    pub async fn connect_with_options(
        address: &str,
        port: u16,
        hostname: &str,
        insecure: bool,
    ) -> Result<Self> {
        Self::connect_with_auth(address, port, hostname, insecure, None, None).await
    }

    /// Connect to a WebSocket bridge with optional `Authorization: Bearer <token>`
    /// (for BYO `ws-bridge-worker` authentication) and optional `X-Ada-Peer` hex
    /// shard routing header (for sharded `serverless-bridge-worker` DOs).
    pub async fn connect_with_auth(
        address: &str,
        port: u16,
        hostname: &str,
        insecure: bool,
        bearer_token: Option<&str>,
        peer_id_hex: Option<&str>,
    ) -> Result<Self> {
        if hostname.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
            return Err(ADAError::Network("WS hostname contains invalid control chars".into()));
        }
        let scheme = if insecure { "ws" } else { "wss" };
        let url = format!("{}://{}:{}/ada", scheme, address, port);
        let _uri = url
            .parse::<Uri>()
            .map_err(|e| ADAError::Network(format!("Invalid WS URL: {}", e)))?;

        let mut request = url
            .into_client_request()
            .map_err(|e| ADAError::Network(format!("WS request build: {}", e)))?;
        let host_header = if (insecure && port != 80) || (!insecure && port != 443) {
            format!("{}:{}", hostname, port)
        } else {
            hostname.to_string()
        };
        let host_header = HeaderValue::from_str(&host_header)
            .map_err(|e| ADAError::Network(format!("WS host header: {}", e)))?;
        request.headers_mut().insert("Host", host_header);
        request.headers_mut().insert(
            "User-Agent",
            HeaderValue::from_static("Mozilla/5.0 (compatible)"),
        );
        if let Some(token) = bearer_token.map(str::trim).filter(|t| !t.is_empty()) {
            if token.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
                return Err(ADAError::Network("WS bearer token contains invalid control chars".into()));
            }
            let auth_value = HeaderValue::from_str(&format!("Bearer {}", token))
                .map_err(|e| ADAError::Network(format!("WS Authorization header: {}", e)))?;
            request.headers_mut().insert("Authorization", auth_value);
        }
        if let Some(peer_hex) = peer_id_hex.map(str::trim).filter(|p| !p.is_empty()) {
            if peer_hex.len() == 64 && peer_hex.chars().all(|c| c.is_ascii_hexdigit()) {
                let peer_value = HeaderValue::from_str(&peer_hex.to_ascii_lowercase())
                    .map_err(|e| ADAError::Network(format!("WS X-Ada-Peer header: {}", e)))?;
                request.headers_mut().insert("X-Ada-Peer", peer_value);
            }
        }

        let connector = if insecure {
            None
        } else {
            let mut tls_cfg = crate::network::dpi::BrowserTlsProfile::Chrome131.build_rustls_client_config();
            // WebSocket upgrade requires HTTP/1.1 ALPN
            tls_cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
            Some(tokio_tungstenite::Connector::Rustls(std::sync::Arc::new(tls_cfg)))
        };

        let (ws_stream, _response) = tokio::time::timeout(
            WS_CONNECT_TIMEOUT,
            connect_async_tls_with_config(request, None, false, connector),
        )
        .await
        .map_err(|_| {
            ADAError::Network(format!(
                "WS connect timed out after {}s",
                WS_CONNECT_TIMEOUT.as_secs()
            ))
        })?
        .map_err(|e| ADAError::Network(format!("WS connect failed: {}", e)))?;

        let (read_tx, read_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let (write_tx, mut write_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);

        let task = tokio::spawn(async move {
            let (mut sink, mut stream) = ws_stream.split();
            let mut keepalive = tokio::time::interval(WS_PING_INTERVAL);
            keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate first tick at t=0
            keepalive.tick().await;
            let mut last_rx = Instant::now();
            let mut awaiting_pong_since: Option<Instant> = None;

            loop {
                tokio::select! {
                    // Incoming WebSocket frame → update liveness & forward binary frames
                    Some(msg) = stream.next() => {
                        match msg {
                            Ok(WsMessage::Binary(data)) => {
                                last_rx = Instant::now();
                                awaiting_pong_since = None;
                                if read_tx.send(data.to_vec()).await.is_err() {
                                    break; // receiver dropped
                                }
                            }
                            Ok(WsMessage::Pong(_)) => {
                                last_rx = Instant::now();
                                awaiting_pong_since = None;
                            }
                            Ok(WsMessage::Ping(payload)) => {
                                last_rx = Instant::now();
                                awaiting_pong_since = None;
                                let _ = tokio::time::timeout(
                                    WS_WRITE_TIMEOUT,
                                    sink.send(WsMessage::Pong(payload)),
                                )
                                .await;
                            }
                            Ok(WsMessage::Close(_)) | Err(_) => break,
                            Ok(_) => {
                                last_rx = Instant::now();
                                awaiting_pong_since = None;
                            }
                        }
                    }
                    // Outgoing bytes → wrap in binary frame with bounded write timeout
                    Some(data) = write_rx.recv() => {
                        match tokio::time::timeout(
                            WS_WRITE_TIMEOUT,
                            sink.send(WsMessage::Binary(data.into())),
                        )
                        .await
                        {
                            Ok(Ok(())) => {}
                            _ => {
                                tracing::warn!("WS tunnel write timed out or closed");
                                break;
                            }
                        }
                    }
                    // Half-open TCP/NAT silent-drop detector
                    _ = keepalive.tick() => {
                        if let Some(ping_sent_at) = awaiting_pong_since {
                            if ping_sent_at.elapsed() >= WS_PONG_TIMEOUT {
                                tracing::warn!(
                                    "WS tunnel half-open detected (no Pong for {}s) — closing",
                                    ping_sent_at.elapsed().as_secs()
                                );
                                break;
                            }
                        } else if last_rx.elapsed() >= WS_PING_INTERVAL {
                            match tokio::time::timeout(
                                WS_WRITE_TIMEOUT,
                                sink.send(WsMessage::Ping(bytes::Bytes::new())),
                            )
                            .await
                            {
                                Ok(Ok(())) => {
                                    awaiting_pong_since = Some(Instant::now());
                                }
                                _ => {
                                    tracing::warn!("WS tunnel keepalive Ping write failed — closing");
                                    break;
                                }
                            }
                        }
                    }
                    else => break,
                }
            }
        });

        Ok(WsTunnel {
            read_rx,
            partial: Vec::new(),
            write_tx,
            _task: task,
        })
    }

    /// Send raw bytes through the tunnel.
    pub async fn send(&self, data: &[u8]) -> Result<()> {
        self.write_tx
            .send(data.to_vec())
            .await
            .map_err(|_| ADAError::Network("WS tunnel closed".into()))
    }

    /// Read up to `buf.len()` bytes. Awaits data if none is available.
    /// Returns 0 only when the tunnel is closed.
    pub async fn recv(&mut self, buf: &mut [u8]) -> usize {
        // Serve leftover partial data first
        if !self.partial.is_empty() {
            let n = buf.len().min(self.partial.len());
            buf[..n].copy_from_slice(&self.partial[..n]);
            self.partial.drain(..n);
            return n;
        }
        // Await next message from the background task
        match self.read_rx.recv().await {
            Some(data) => {
                let n = buf.len().min(data.len());
                buf[..n].copy_from_slice(&data[..n]);
                if data.len() > n {
                    self.partial.extend_from_slice(&data[n..]);
                }
                n
            }
            None => 0, // channel closed = tunnel closed
        }
    }
}

/// Probe whether a WebSocket TLS connection to the given endpoint is possible.
/// Returns Ok(true) if the connection handshake succeeded.
pub async fn probe(address: &str, port: u16, hostname: &str) -> bool {
    WsTunnel::connect(address, port, hostname).await.is_ok()
}

pub async fn probe_with_options(address: &str, port: u16, hostname: &str, insecure: bool) -> bool {
    WsTunnel::connect_with_options(address, port, hostname, insecure)
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::{SinkExt, StreamExt};
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[tokio::test]
    async fn insecure_ws_tunnel_roundtrips_and_sets_expected_host_header() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ws listener");
        let port = listener.local_addr().expect("ws listener addr").port();
        let seen_host = Arc::new(Mutex::new(None::<String>));
        let seen_path = Arc::new(Mutex::new(None::<String>));
        let host_ref = Arc::clone(&seen_host);
        let path_ref = Arc::clone(&seen_path);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept ws client");
            let ws_stream =
                accept_hdr_async(stream, move |request: &Request, response: Response| {
                    *host_ref.lock().expect("host lock") = request
                        .headers()
                        .get("Host")
                        .and_then(|value| value.to_str().ok())
                        .map(|value| value.to_string());
                    *path_ref.lock().expect("path lock") = Some(request.uri().path().to_string());
                    Ok(response)
                })
                .await
                .expect("ws handshake");

            let (mut sink, mut stream) = ws_stream.split();
            match stream.next().await {
                Some(Ok(WsMessage::Binary(payload))) => {
                    sink.send(WsMessage::Binary(payload))
                        .await
                        .expect("echo frame");
                }
                other => panic!("unexpected ws frame: {:?}", other),
            }
        });

        let mut tunnel = WsTunnel::connect_with_options("127.0.0.1", port, "ada.example", true)
            .await
            .expect("connect insecure ws tunnel");
        tunnel.send(b"abcdefgh").await.expect("send over ws tunnel");

        let mut chunk = [0u8; 3];
        let first = tunnel.recv(&mut chunk).await;
        assert_eq!(first, 3);
        assert_eq!(&chunk, b"abc");

        let second = tunnel.recv(&mut chunk).await;
        assert_eq!(second, 3);
        assert_eq!(&chunk, b"def");

        let mut tail = [0u8; 2];
        let third = tunnel.recv(&mut tail).await;
        assert_eq!(third, 2);
        assert_eq!(&tail, b"gh");

        server.await.expect("ws server task");
        assert_eq!(
            seen_host.lock().expect("read host").as_deref(),
            Some(format!("ada.example:{}", port).as_str())
        );
        assert_eq!(
            seen_path.lock().expect("read path").as_deref(),
            Some("/ada")
        );
    }

    #[tokio::test]
    async fn ws_tunnel_sends_authorization_bearer_and_peer_shard_headers() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ws listener");
        let port = listener.local_addr().expect("ws listener addr").port();
        let seen_auth = Arc::new(Mutex::new(None::<String>));
        let seen_peer = Arc::new(Mutex::new(None::<String>));
        let auth_ref = Arc::clone(&seen_auth);
        let peer_ref = Arc::clone(&seen_peer);

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept ws client");
            let _ws = accept_hdr_async(stream, move |request: &Request, response: Response| {
                *auth_ref.lock().expect("auth lock") = request
                    .headers()
                    .get("Authorization")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.to_string());
                *peer_ref.lock().expect("peer lock") = request
                    .headers()
                    .get("X-Ada-Peer")
                    .and_then(|v| v.to_str().ok())
                    .map(|v| v.to_string());
                Ok(response)
            })
            .await
            .expect("ws handshake");
        });

        let peer_hex = "ab".repeat(32);
        let _tunnel = WsTunnel::connect_with_auth(
            "127.0.0.1",
            port,
            "ada.example",
            true,
            Some("my-worker-secret"),
            Some(&peer_hex),
        )
        .await
        .expect("connect authenticated ws tunnel");

        server.await.expect("ws server task");
        assert_eq!(
            seen_auth.lock().unwrap().as_deref(),
            Some("Bearer my-worker-secret")
        );
        assert_eq!(
            seen_peer.lock().unwrap().as_deref(),
            Some(peer_hex.as_str())
        );
    }
}
