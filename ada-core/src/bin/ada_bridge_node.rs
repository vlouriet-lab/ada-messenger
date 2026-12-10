use std::net::SocketAddr;

use ada_core::bridge::{
    manifest::BridgeManifestPayload, server::BridgeServerState, ManifestBridgeEntry,
};
use ed25519_dalek::SigningKey;
use rand::rngs::OsRng;

fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let bind: SocketAddr = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8787".to_string())
        .parse()?;

    // Step 1.3: Fail-closed key loading — NEVER fall back to a hardcoded default key [0x01; 32].
    // Operators provide ADA_BRIDGE_SIGNING_SEED (64 hex chars), or explicitly opt into
    // an OS-CSPRNG ephemeral key with ADA_BRIDGE_EPHEMERAL_KEY=1 for throwaway dev tests.
    let signing_key = match std::env::var("ADA_BRIDGE_SIGNING_SEED") {
        Ok(seed_hex) if !seed_hex.trim().is_empty() => {
            let seed_bytes = hex::decode(seed_hex.trim())
                .map_err(|e| anyhow::anyhow!("invalid ADA_BRIDGE_SIGNING_SEED hex: {}", e))?;
            let seed: [u8; 32] = seed_bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("ADA_BRIDGE_SIGNING_SEED must be 32 bytes (64 hex chars)"))?;
            if seed == [0u8; 32] {
                anyhow::bail!("ADA_BRIDGE_SIGNING_SEED must not be all-zero");
            }
            SigningKey::from_bytes(&seed)
        }
        _ => {
            let allow_ephemeral = matches!(
                std::env::var("ADA_BRIDGE_EPHEMERAL_KEY").as_deref(),
                Ok("1") | Ok("true") | Ok("yes")
            );
            if !allow_ephemeral {
                anyhow::bail!(
                    "ADA_BRIDGE_SIGNING_SEED is required (64 hex chars). \
                     For throwaway local testing only, set ADA_BRIDGE_EPHEMERAL_KEY=1."
                );
            }
            SigningKey::generate(&mut OsRng)
        }
    };
    let fingerprint = signing_key.verifying_key().to_bytes();

    // Default to TLS (insecure = false); local cleartext dev requires explicit opt-in.
    let insecure = matches!(
        std::env::var("ADA_BRIDGE_ALLOW_INSECURE").as_deref(),
        Ok("1") | Ok("true") | Ok("yes")
    );
    let public_host = std::env::var("ADA_BRIDGE_PUBLIC_HOST")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| bind.ip().to_string());
    let public_port = std::env::var("ADA_BRIDGE_PUBLIC_PORT")
        .ok()
        .and_then(|s| s.trim().parse::<u16>().ok())
        .unwrap_or(if insecure { bind.port() } else { 443 });
    let ops_token = std::env::var("ADA_BRIDGE_OPS_TOKEN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let payload = BridgeManifestPayload {
        version: 1,
        issued_at_ms: unix_now_ms(),
        ttl_secs: 24 * 3600,
        max_attachment_bytes: Some(256 * 1024),
        supports_realtime_calls: false,
        bridges: vec![ManifestBridgeEntry {
            id: "self-hosted-ws-bridge".to_string(),
            address: public_host.clone(),
            port: public_port,
            protocol: "websocket".to_string(),
            hostname: Some(public_host),
            insecure,
            fingerprint_hex: hex::encode(fingerprint),
            shared_secret_hex: None,
            priority: 200,
            is_active: true,
            front_domain: None,
            front_url: None,
            wire_format: None,
        }],
    };
    let manifest = payload.to_signed(&signing_key)?;

    let mut state = BridgeServerState::new(manifest, signing_key, 1024);
    if let Some(ref token) = ops_token {
        state = state.with_ops_token(token.clone());
    }

    // Optional DpiMorpher v2 / ada-obfs-v2 listener when operator supplies both
    // ADA_BRIDGE_OBFS_BIND (e.g. 0.0.0.0:4443) and ADA_BRIDGE_OBFS_SECRET (64 hex chars).
    if let (Ok(obfs_bind_str), Ok(obfs_secret_hex)) = (
        std::env::var("ADA_BRIDGE_OBFS_BIND"),
        std::env::var("ADA_BRIDGE_OBFS_SECRET"),
    ) {
        let obfs_bind: SocketAddr = obfs_bind_str.trim().parse()?;
        let secret_bytes = hex::decode(obfs_secret_hex.trim())?;
        let obfs_secret: [u8; 32] = secret_bytes
            .try_into()
            .map_err(|_| anyhow::anyhow!("ADA_BRIDGE_OBFS_SECRET must be 32 bytes (64 hex)"))?;
        if obfs_secret == [0u8; 32] {
            anyhow::bail!("ADA_BRIDGE_OBFS_SECRET must not be all-zero");
        }
        let obfs_listener = tokio::net::TcpListener::bind(obfs_bind).await?;
        let obfs_state = state.clone();
        println!("ada-bridge-node DpiMorpher v2 / ada-obfs-v2 listening on {}", obfs_bind);
        tokio::spawn(async move {
            if let Err(e) = obfs_state.serve_obfs_listener(obfs_listener, obfs_secret).await {
                eprintln!("obfs listener error: {}", e);
            }
        });
    }

    let listener = tokio::net::TcpListener::bind(bind).await?;
    println!("ada-bridge-node listening on {}", bind);
    println!("bridge fingerprint: {}", hex::encode(fingerprint));
    println!(
        "ops status: {} (Bearer token {})",
        if ops_token.is_some() { "enabled" } else { "locked (set ADA_BRIDGE_OPS_TOKEN)" },
        if ops_token.is_some() { "configured" } else { "unset" }
    );
    println!("healthz: http://{}/healthz", bind);
    state.serve(listener).await?;
    Ok(())
}
