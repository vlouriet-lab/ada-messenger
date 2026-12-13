//! Domain Fronting and Meek transports
//!
//! Domain Fronting: Connect via TLS to a CDN (e.g. Cloudflare), setting
//!   HTTP CONNECT `Host` to the real destination inside the TLS tunnel.
//!   DPI only sees a TLS handshake to the non-blocked CDN SNI.
//!
//! Meek: HTTPS POST camouflage — payload is the POST body over TLS to the
//!   front domain. Looks like normal browser HTTPS traffic to DPI.
//!
//! Hardened in Stage 1.4:
//! - Strict CRLF / header-injection filtering on every host/path/header value
//! - Strict RFC 9112 HTTP status-line parsing (`HTTP/1.x <code>`, never substring `"200"`)
//! - Preserves leftover tunneled bytes read after `\r\n\r\n` in `DomainFrontTunnel`
//! - Full RFC 9112 `Transfer-Encoding: chunked` decoding + `Content-Length` checks +
//!   `Accept-Encoding: identity` (rejecting unsupported compressed responses)
//! - Buffered `MeekSession` (`rx_queue`) paired with `POST /meek` on `BridgeServerState`

use crate::error::{ADAError, Result};
use crate::network::dpi::BrowserTlsProfile;
use rustls::pki_types::ServerName;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::{client::TlsStream, TlsConnector};

const MAX_CONNECT_HEADER_BYTES: usize = 8 * 1024;
const MAX_FRONTED_RESPONSE_BYTES: usize = 512 * 1024;

// ── Validation & HTTP Parsing Helpers ────────────────────────────────────────

fn validate_http_token_no_crlf(value: &str, field: &str) -> Result<()> {
    if value.is_empty() {
        return Err(ADAError::Network(format!("{field} must not be empty")));
    }
    if value
        .chars()
        .any(|c| c == '\r' || c == '\n' || c == '\0' || c.is_control() || c.is_whitespace())
    {
        return Err(ADAError::Network(format!(
            "{field} contains forbidden control/CRLF/whitespace characters"
        )));
    }
    Ok(())
}

/// Strictly parse an HTTP/1.x status line (`HTTP/1.0 200 OK` or `HTTP/1.1 200 ...`).
/// Rejects malformed lines and substring-spoofing such as `HTTP/1.1 500 error 200`.
pub(crate) fn parse_http_status_code(status_line: &str) -> Result<u16> {
    let trimmed = status_line.trim_end_matches('\r');
    let mut parts = trimmed.splitn(3, ' ');
    let version = parts
        .next()
        .ok_or_else(|| ADAError::Network("empty HTTP status line".into()))?;
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(ADAError::Network(format!(
            "unsupported HTTP response version '{}'",
            version
        )));
    }
    let code_str = parts
        .next()
        .ok_or_else(|| ADAError::Network("missing HTTP status code".into()))?;
    if code_str.len() != 3 || !code_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ADAError::Network(format!(
            "malformed HTTP status code '{}'",
            code_str
        )));
    }
    code_str
        .parse::<u16>()
        .map_err(|_| ADAError::Network(format!("invalid HTTP status code '{}'", code_str)))
}

/// Strict RFC 9112 HTTP/1.1 `Transfer-Encoding: chunked` body decoder.
pub(crate) fn decode_chunked_body(raw: &[u8], max_decoded_bytes: usize) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;

    loop {
        let Some(rel_crlf) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            return Err(ADAError::Network("chunked body truncated before chunk size CRLF".into()));
        };
        let size_line = std::str::from_utf8(&raw[pos..pos + rel_crlf])
            .map_err(|_| ADAError::Network("chunked size line is not UTF-8".into()))?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        if hex_part.is_empty() || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ADAError::Network(format!(
                "invalid chunked size '{}'",
                hex_part
            )));
        }
        let chunk_size = usize::from_str_radix(hex_part, 16)
            .map_err(|_| ADAError::Network("chunked size overflow".into()))?;
        pos += rel_crlf + 2;

        if chunk_size == 0 {
            // Expect empty trailing line or trailers ending in \r\n
            if raw[pos..].starts_with(b"\r\n")
                || find_double_crlf(&raw[pos..]).is_some()
                || pos == raw.len()
            {
                return Ok(out);
            }
            return Err(ADAError::Network("malformed chunked terminator".into()));
        }

        if out.len().saturating_add(chunk_size) > max_decoded_bytes {
            return Err(ADAError::Network(format!(
                "chunked response exceeds {} byte limit",
                max_decoded_bytes
            )));
        }
        if pos.saturating_add(chunk_size).saturating_add(2) > raw.len() {
            return Err(ADAError::Network("chunked body truncated inside chunk data".into()));
        }
        out.extend_from_slice(&raw[pos..pos + chunk_size]);
        pos += chunk_size;
        if &raw[pos..pos + 2] != b"\r\n" {
            return Err(ADAError::Network("missing CRLF after chunk payload".into()));
        }
        pos += 2;
    }
}

fn decode_http_response_body(headers_str: &str, raw_body: &[u8], max_bytes: usize) -> Result<Vec<u8>> {
    let mut is_chunked = false;
    let mut content_length: Option<usize> = None;

    for line in headers_str.lines().skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name_lc = name.trim().to_ascii_lowercase();
        let val_lc = value.trim().to_ascii_lowercase();
        match name_lc.as_str() {
            "transfer-encoding" => {
                if val_lc.split(',').any(|t| t.trim() == "chunked") {
                    is_chunked = true;
                }
            }
            "content-encoding" => {
                if !val_lc.is_empty() && val_lc != "identity" {
                    return Err(ADAError::Network(format!(
                        "domain-front: unsupported Content-Encoding '{}' (requested identity)",
                        val_lc
                    )));
                }
            }
            "content-length" => {
                if let Ok(len) = val_lc.parse::<usize>() {
                    content_length = Some(len);
                }
            }
            _ => {}
        }
    }

    if is_chunked {
        decode_chunked_body(raw_body, max_bytes)
    } else if let Some(expected_len) = content_length {
        if expected_len > max_bytes {
            return Err(ADAError::Network(format!(
                "domain-front: Content-Length {} exceeds {} byte limit",
                expected_len, max_bytes
            )));
        }
        if raw_body.len() < expected_len {
            return Err(ADAError::Network(format!(
                "domain-front: truncated body (got {} of {} bytes)",
                raw_body.len(),
                expected_len
            )));
        }
        Ok(raw_body[..expected_len].to_vec())
    } else {
        if raw_body.len() > max_bytes {
            return Err(ADAError::Network(format!(
                "domain-front: response body exceeds {} byte limit",
                max_bytes
            )));
        }
        Ok(raw_body.to_vec())
    }
}

// ── TLS setup ─────────────────────────────────────────────────────────────────

fn build_tls_connector() -> TlsConnector {
    let config = BrowserTlsProfile::Chrome131.build_rustls_client_config();
    TlsConnector::from(Arc::new(config))
}

// ── Domain Fronting via TLS + HTTP CONNECT ───────────────────────────────────

/// A TLS-encrypted byte stream opened through a CDN using domain fronting.
pub struct DomainFrontTunnel {
    inner: TlsStream<TcpStream>,
    /// Leftover bytes read in the same TLS record immediately after `\r\n\r\n`.
    buffered: Vec<u8>,
}

impl DomainFrontTunnel {
    pub async fn connect(front_host: &str, real_host: &str, real_port: u16) -> Result<Self> {
        Self::connect_with_connector_and_port(
            front_host,
            443,
            real_host,
            real_port,
            build_tls_connector(),
        )
        .await
    }

    async fn connect_with_connector_and_port(
        front_host: &str,
        front_port: u16,
        real_host: &str,
        real_port: u16,
        connector: TlsConnector,
    ) -> Result<Self> {
        use tokio::time::{timeout, Duration};

        validate_http_token_no_crlf(front_host, "front_host")?;
        validate_http_token_no_crlf(real_host, "real_host")?;
        if real_port == 0 {
            return Err(ADAError::Network("DomainFront real_port must be non-zero".into()));
        }

        let connect_timeout = Duration::from_secs(15);

        let addr = format!("{}:{}", front_host, front_port);
        let tcp = timeout(connect_timeout, TcpStream::connect(&addr))
            .await
            .map_err(|_| ADAError::Network("DomainFront TCP connect timeout".into()))?
            .map_err(|e| ADAError::Network(format!("DomainFront TCP: {}", e)))?;

        let server_name = ServerName::try_from(front_host)
            .map_err(|_| ADAError::Network(format!("DomainFront: invalid SNI '{}'", front_host)))?
            .to_owned();
        let mut tls = timeout(connect_timeout, connector.connect(server_name, tcp))
            .await
            .map_err(|_| ADAError::Network("DomainFront TLS handshake timeout".into()))?
            .map_err(|e| ADAError::Network(format!("DomainFront TLS: {}", e)))?;

        let connect_req = format!(
            "CONNECT {}:{} HTTP/1.1\r\nHost: {}:{}\r\nProxy-Connection: keep-alive\r\n\r\n",
            real_host, real_port, real_host, real_port
        );
        tls.write_all(connect_req.as_bytes())
            .await
            .map_err(|e| ADAError::Network(e.to_string()))?;

        // Loop until complete HTTP headers (`\r\n\r\n`) arrive, bounded to 8 KiB,
        // and preserve any leftover tunneled payload bytes read past `\r\n\r\n`!
        let mut header_buf = Vec::with_capacity(512);
        let mut tmp = [0u8; 512];
        let header_end = loop {
            let n = timeout(connect_timeout, tls.read(&mut tmp))
                .await
                .map_err(|_| ADAError::Network("DomainFront CONNECT read timeout".into()))?
                .map_err(|e| ADAError::Network(e.to_string()))?;
            if n == 0 {
                return Err(ADAError::Network(
                    "DomainFront CONNECT closed before HTTP response headers".into(),
                ));
            }
            header_buf.extend_from_slice(&tmp[..n]);
            if let Some(idx) = find_double_crlf(&header_buf) {
                break idx;
            }
            if header_buf.len() > MAX_CONNECT_HEADER_BYTES {
                return Err(ADAError::Network(
                    "DomainFront CONNECT response headers exceed 8 KiB limit".into(),
                ));
            }
        };

        let headers_str = std::str::from_utf8(&header_buf[..header_end])
            .map_err(|_| ADAError::Network("DomainFront CONNECT headers not UTF-8".into()))?;
        let status_line = headers_str.lines().next().unwrap_or("");
        let status_code = parse_http_status_code(status_line)?;
        if status_code != 200 {
            return Err(ADAError::Network(format!(
                "DomainFront CONNECT rejected with HTTP {}: {}",
                status_code,
                status_line.trim()
            )));
        }

        let buffered = header_buf[header_end + 4..].to_vec();
        Ok(DomainFrontTunnel {
            inner: tls,
            buffered,
        })
    }

    pub async fn send(&mut self, data: &[u8]) -> Result<()> {
        self.inner
            .write_all(data)
            .await
            .map_err(|e| ADAError::Network(e.to_string()))
    }

    pub async fn recv(&mut self, buf: &mut [u8]) -> Result<usize> {
        if !self.buffered.is_empty() {
            let n = buf.len().min(self.buffered.len());
            buf[..n].copy_from_slice(&self.buffered[..n]);
            self.buffered.drain(..n);
            return Ok(n);
        }
        self.inner
            .read(buf)
            .await
            .map_err(|e| ADAError::Network(e.to_string()))
    }
}

/// Probe whether a domain-fronted CONNECT to `real_host:real_port` succeeds.
pub async fn probe_domain_front(front_host: &str, real_host: &str, real_port: u16) -> bool {
    DomainFrontTunnel::connect(front_host, real_host, real_port)
        .await
        .is_ok()
}

// ── Meek transport (HTTPS POST over TLS) ─────────────────────────────────────

/// Meek session: encapsulates bridge frames as HTTPS POST requests to a fronted
/// `/meek` endpoint (served by `BridgeServerState::router()`).
/// Responses returned from `send()` are queued in `rx_queue` so `recv()` delivers
/// them immediately without dropping frames.
#[derive(Debug)]
pub struct MeekSession {
    front_url: String,
    real_host: String,
    session_id: String,
    client: reqwest::Client,
    rx_queue: VecDeque<Vec<u8>>,
}

impl MeekSession {
    pub fn new(front_url: &str, real_host: &str) -> Result<Self> {
        Self::new_with_options(front_url, real_host, false)
    }

    /// Construct a MeekSession; `allow_http_local` is strictly for localhost unit tests.
    pub(crate) fn new_with_options(
        front_url: &str,
        real_host: &str,
        allow_http_local: bool,
    ) -> Result<Self> {
        validate_http_token_no_crlf(real_host, "Meek real_host")?;
        let parsed = reqwest::Url::parse(front_url).map_err(|e| {
            ADAError::Network(format!("Meek: invalid front URL '{}': {}", front_url, e))
        })?;
        let is_local_test = allow_http_local
            && parsed.scheme() == "http"
            && matches!(parsed.host_str(), Some("127.0.0.1") | Some("localhost"));
        if parsed.scheme() != "https" && !is_local_test {
            return Err(ADAError::Network("Meek front_url must use https".into()));
        }

        let mut sid = [0u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut sid);
        let client = reqwest::Client::builder()
            .https_only(!is_local_test)
            .connect_timeout(std::time::Duration::from_secs(15))
            .read_timeout(std::time::Duration::from_secs(15))
            .timeout(std::time::Duration::from_secs(30))
            .http2_adaptive_window(true)
            .pool_max_idle_per_host(1)
            .user_agent(BrowserTlsProfile::Chrome131.user_agent())
            .build()
            .map_err(|e| ADAError::Network(format!("Meek client build: {}", e)))?;

        Ok(MeekSession {
            front_url: front_url.to_string(),
            real_host: real_host.to_string(),
            session_id: hex::encode(sid),
            client,
            rx_queue: VecDeque::new(),
        })
    }

    /// Send `payload` to the backend via a single HTTPS POST.
    /// Returns backend response body bytes.
    pub async fn round_trip(&self, payload: &[u8]) -> Result<Vec<u8>> {
        use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, ACCEPT_ENCODING, CONTENT_TYPE};

        let mut headers = HeaderMap::new();
        headers.insert(
            CONTENT_TYPE,
            HeaderValue::from_static("application/octet-stream"),
        );
        headers.insert(
            ACCEPT,
            HeaderValue::from_static("application/octet-stream, */*"),
        );
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
        headers.insert(
            "X-Real-Host",
            HeaderValue::from_str(&self.real_host)
                .map_err(|e| ADAError::Network(format!("Meek X-Real-Host header: {}", e)))?,
        );
        headers.insert(
            "X-Session-Id",
            HeaderValue::from_str(&self.session_id)
                .map_err(|e| ADAError::Network(format!("Meek X-Session-Id header: {}", e)))?,
        );

        let response = self
            .client
            .post(&self.front_url)
            .headers(headers)
            .body(payload.to_vec())
            .send()
            .await
            .map_err(|e| ADAError::Network(format!("Meek request: {}", e)))?;

        let status = response.status();
        if status.as_u16() == 204 {
            return Ok(Vec::new());
        }
        if !status.is_success() {
            return Err(ADAError::Network(format!(
                "Meek HTTP {} from {}",
                status.as_u16(),
                self.front_url
            )));
        }

        response
            .bytes()
            .await
            .map(|b| b.to_vec())
            .map_err(|e| ADAError::Network(format!("Meek response body: {}", e)))
    }

    /// Send a frame over Meek and buffer any immediate response frame for `recv()`.
    pub async fn send_frame_bytes(&mut self, payload: &[u8]) -> Result<()> {
        let reply = self.round_trip(payload).await?;
        if !reply.is_empty() {
            self.rx_queue.push_back(reply);
        }
        Ok(())
    }

    /// Receive the next response/delivery frame from the Meek session.
    pub async fn recv_frame_bytes(&mut self) -> Result<Vec<u8>> {
        if let Some(frame) = self.rx_queue.pop_front() {
            return Ok(frame);
        }
        let reply = self.round_trip(&[]).await?;
        if reply.is_empty() {
            return Err(ADAError::Network("Meek poll returned no frame".into()));
        }
        Ok(reply)
    }
}

/// Probe Meek connectivity.
pub async fn probe_meek(front_url: &str, real_host: &str) -> bool {
    match MeekSession::new(front_url, real_host) {
        Ok(session) => session.round_trip(&[]).await.is_ok(),
        Err(_) => false,
    }
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

// ── Domain-fronted HTTPS GET (for manifest bootstrap) ────────────────────────

pub const CDN_FRONT_HOSTS: &[&str] = &["cdn.cloudflare.com", "ajax.googleapis.com"];

/// Fetch `url` over HTTPS using domain fronting through `front_host`.
///
/// Hardened: enforces `https://`, rejects CRLF/control chars in URL/host/path,
/// requests `Accept-Encoding: identity`, strictly parses HTTP status line (`== 200`),
/// decodes `Transfer-Encoding: chunked`, and caps decoded body at 512 KiB.
pub async fn fetch_url_via_domain_front(url: &str, front_host: &str) -> Result<String> {
    fetch_url_via_domain_front_with_connector(url, front_host, 443, build_tls_connector()).await
}

async fn fetch_url_via_domain_front_with_connector(
    url: &str,
    front_host: &str,
    front_port: u16,
    connector: TlsConnector,
) -> Result<String> {
    use tokio::time::{timeout, Duration};

    validate_http_token_no_crlf(front_host, "front_host")?;
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| ADAError::Network(format!("domain-front: invalid URL: {}", e)))?;
    if parsed.scheme() != "https" {
        return Err(ADAError::Network(
            "domain-front manifest fetch requires https:// URL".into(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| ADAError::Network("domain-front: URL missing host".into()))?;
    validate_http_token_no_crlf(host, "url host")?;
    let req_path = match parsed.query() {
        Some(q) => format!("{}?{}", parsed.path(), q),
        None => parsed.path().to_string(),
    };
    validate_http_token_no_crlf(&req_path, "url path")?;

    let connect_timeout = Duration::from_secs(10);
    let addr = format!("{}:{}", front_host, front_port);
    let tcp = timeout(connect_timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| {
            ADAError::Network(format!(
                "domain-front manifest: TCP timeout to {}",
                front_host
            ))
        })?
        .map_err(|e| {
            ADAError::Network(format!("domain-front manifest: TCP {}: {}", front_host, e))
        })?;

    let server_name = ServerName::try_from(front_host)
        .map_err(|_| ADAError::Network(format!("domain-front: invalid SNI '{}'", front_host)))?
        .to_owned();
    let mut tls = timeout(connect_timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| {
            ADAError::Network(format!(
                "domain-front manifest: TLS timeout for {}",
                front_host
            ))
        })?
        .map_err(|e| {
            ADAError::Network(format!("domain-front manifest: TLS {}: {}", front_host, e))
        })?;

    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: application/json, */*\r\nAccept-Encoding: identity\r\nConnection: close\r\n\r\n",
        req_path,
        host,
        BrowserTlsProfile::Chrome131.user_agent()
    );
    tls.write_all(request.as_bytes())
        .await
        .map_err(|e| ADAError::Network(e.to_string()))?;

    let mut response = Vec::with_capacity(4096);
    let mut buf = [0u8; 8192];
    let read_timeout = Duration::from_secs(10);
    let max_raw_wire = MAX_FRONTED_RESPONSE_BYTES + 32 * 1024;
    loop {
        match timeout(read_timeout, tls.read(&mut buf)).await {
            Ok(Ok(0)) | Err(_) => break,
            Ok(Ok(n)) => {
                if response.len().saturating_add(n) > max_raw_wire {
                    return Err(ADAError::Network(
                        "domain-front manifest: response exceeds 512 KiB safety cap".into(),
                    ));
                }
                response.extend_from_slice(&buf[..n]);
            }
            Ok(Err(_)) => break,
        }
    }

    let body_start = find_double_crlf(&response).ok_or_else(|| {
        ADAError::Network("domain-front manifest: incomplete HTTP response".into())
    })?;
    let headers_str = std::str::from_utf8(&response[..body_start])
        .map_err(|_| ADAError::Network("domain-front manifest: non-UTF-8 HTTP headers".into()))?;
    let status_line = headers_str.lines().next().unwrap_or("");
    let status_code = parse_http_status_code(status_line)?;
    if status_code != 200 {
        return Err(ADAError::Network(format!(
            "domain-front manifest: HTTP {} ({}) from {} (front={})",
            status_code,
            status_line.trim(),
            host,
            front_host
        )));
    }

    let decoded = decode_http_response_body(
        headers_str,
        &response[body_start + 4..],
        MAX_FRONTED_RESPONSE_BYTES,
    )?;

    String::from_utf8(decoded)
        .map_err(|e| ADAError::Network(format!("domain-front manifest: UTF-8 decode: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::{ClientConfig, RootCertStore};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    #[test]
    fn meek_rejects_non_https_and_crlf_real_host() {
        let err = MeekSession::new("http://front.example/meek", "real.example")
            .expect_err("non-https meek URL should be rejected");
        assert!(matches!(err, ADAError::Network(message) if message.contains("must use https")));

        let crlf_err = MeekSession::new("https://front.example/meek", "real.example\r\nX-Injected: 1")
            .expect_err("CRLF injection in real_host must be rejected");
        assert!(crlf_err.to_string().contains("forbidden"));
    }

    #[test]
    fn strict_http_status_line_and_chunked_decoder() {
        assert_eq!(parse_http_status_code("HTTP/1.1 200 OK").unwrap(), 200);
        assert_eq!(parse_http_status_code("HTTP/1.0 200 Connection established").unwrap(), 200);
        assert_eq!(parse_http_status_code("HTTP/1.1 500 error 200").unwrap(), 500);
        assert!(parse_http_status_code("GARBAGE 200 OK").is_err());
        assert!(parse_http_status_code("HTTP/1.1 20 OK").is_err());

        let chunked = b"5;ext=1\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let decoded = decode_chunked_body(chunked, 1024).expect("valid chunked body");
        assert_eq!(decoded, b"hello world");

        assert!(decode_chunked_body(b"5\r\nhel", 1024).is_err());
        assert!(decode_chunked_body(b"10\r\n0123456789abcdef\r\n0\r\n\r\n", 8).is_err());
    }

    fn test_tls_pair(front_host: &str) -> (TlsConnector, TlsAcceptor) {
        let certified = rcgen::generate_simple_self_signed(vec![front_host.to_string()])
            .expect("generate self-signed cert");
        let cert_der = certified.cert.der().clone();
        let key_der =
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der()));

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let server_config = rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .expect("server protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .expect("server config");

        let mut roots = RootCertStore::empty();
        roots.add(cert_der).expect("add test root");
        let client_config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("client protocol versions")
            .with_root_certificates(roots)
            .with_no_client_auth();

        (
            TlsConnector::from(Arc::new(client_config)),
            TlsAcceptor::from(Arc::new(server_config)),
        )
    }

    #[tokio::test]
    async fn domain_front_tunnel_preserves_leftover_bytes_and_rejects_crlf_and_500() {
        let front_host = "localhost";
        let (connector, acceptor) = test_tls_pair(front_host);

        // CRLF injection attempt must fail before touching network
        let crlf_res = DomainFrontTunnel::connect_with_connector_and_port(
            front_host,
            443,
            "relay.internal\r\nEvil: 1",
            8443,
            connector.clone(),
        )
        .await;
        assert!(crlf_res.is_err());

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind domain-front listener");
        let port = listener.local_addr().expect("domain-front addr").port();

        let server = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.expect("accept domain-front client");
            let mut tls = acceptor.accept(tcp).await.expect("accept tls");

            let mut request = Vec::new();
            let mut buf = [0u8; 512];
            loop {
                let n = tls.read(&mut buf).await.expect("read connect request");
                assert!(n > 0);
                request.extend_from_slice(&buf[..n]);
                if find_double_crlf(&request).is_some() {
                    break;
                }
            }

            // Coalesce HTTP 200 response AND immediate server banner in ONE write!
            // Previously, the leftover bytes "EARLY_BANNER" were silently discarded!
            tls.write_all(b"HTTP/1.1 200 Connection established\r\n\r\nEARLY_BANNER")
                .await
                .expect("write coalesced connect response");

            let mut payload = [0u8; 4];
            tls.read_exact(&mut payload)
                .await
                .expect("read tunneled payload");
            assert_eq!(&payload, b"PING");
            tls.write_all(b"PONG").await.expect("write reply");
        });

        let mut tunnel = DomainFrontTunnel::connect_with_connector_and_port(
            front_host,
            port,
            "relay.internal",
            8443,
            connector,
        )
        .await
        .expect("connect domain-front tunnel");

        let mut banner = [0u8; 12];
        let b_n = tunnel.recv(&mut banner).await.expect("recv leftover banner");
        assert_eq!(&banner[..b_n], b"EARLY_BANNER");

        tunnel.send(b"PING").await.expect("send tunnel payload");
        let mut response = [0u8; 4];
        let n = tunnel.recv(&mut response).await.expect("recv tunnel reply");
        assert_eq!(&response[..n], b"PONG");

        server.await.expect("domain-front server task");
    }

    #[tokio::test]
    async fn domain_front_fetch_decodes_chunked_and_rejects_spoofed_500_with_200_in_reason() {
        let front_host = "localhost";
        let (connector, acceptor) = test_tls_pair(front_host);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();

        let server = tokio::spawn(async move {
            // Connection 1: chunked 200 OK
            {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut tls = acceptor.accept(tcp).await.unwrap();
                let mut req = [0u8; 1024];
                let _ = tls.read(&mut req).await.unwrap();
                tls.write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n7\r\n{\"ok\":t\r\n5\r\nrue}\n\r\n0\r\n\r\n",
                )
                .await
                .unwrap();
                let _ = tls.shutdown().await;
            }
            // Connection 2: HTTP 500 containing "200" in reason phrase -> MUST be rejected!
            {
                let (tcp, _) = listener.accept().await.unwrap();
                let mut tls = acceptor.accept(tcp).await.unwrap();
                let mut req = [0u8; 1024];
                let _ = tls.read(&mut req).await.unwrap();
                tls.write_all(b"HTTP/1.1 500 Upstream 200 Failed\r\nContent-Length: 2\r\n\r\nno")
                    .await
                    .unwrap();
                let _ = tls.shutdown().await;
            }
        });

        let body = fetch_url_via_domain_front_with_connector(
            "https://origin.example/manifest.json",
            front_host,
            port,
            connector.clone(),
        )
        .await
        .expect("chunked 200 should succeed");
        assert_eq!(body, "{\"ok\":true}\n");

        let err = fetch_url_via_domain_front_with_connector(
            "https://origin.example/manifest.json",
            front_host,
            port,
            connector,
        )
        .await
        .expect_err("HTTP 500 with '200' in reason must fail");
        assert!(err.to_string().contains("HTTP 500"));

        server.await.unwrap();
    }
}
