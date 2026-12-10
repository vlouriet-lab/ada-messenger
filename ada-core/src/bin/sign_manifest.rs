use std::{env, fs, path::PathBuf};

use ada_core::bridge::manifest::BridgeManifestPayload;
use anyhow::{anyhow, Context};
use ed25519_dalek::SigningKey;

fn usage() -> ! {
    eprintln!("Usage: sign_manifest <payload.json> [output.json]");
    eprintln!("Single-signer env: ADA_BRIDGE_SIGNING_SEED=<64 hex chars>");
    eprintln!("M-of-N quorum env: ADA_BRIDGE_SIGNING_SEEDS=<seed1,seed2,...> ADA_BRIDGE_THRESHOLD=<M>");
    eprintln!("Note: production lint rejects insecure=true, http://, and cleartext tcp (override with ADA_ALLOW_INSECURE_MANIFEST=1 for local dev only).");
    std::process::exit(2);
}

fn parse_seed(seed_hex: &str) -> anyhow::Result<SigningKey> {
    let seed_bytes = hex::decode(seed_hex.trim()).context("signing seed is not valid hex")?;
    let seed: [u8; 32] = seed_bytes
        .try_into()
        .map_err(|_| anyhow!("signing seed must decode to exactly 32 bytes"))?;
    Ok(SigningKey::from_bytes(&seed))
}

fn load_signing_keys() -> anyhow::Result<(Vec<SigningKey>, Option<u8>)> {
    if let Ok(multi) = env::var("ADA_BRIDGE_SIGNING_SEEDS") {
        let keys: Vec<SigningKey> = multi
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(parse_seed)
            .collect::<anyhow::Result<Vec<_>>>()?;
        if keys.is_empty() {
            return Err(anyhow!("ADA_BRIDGE_SIGNING_SEEDS is empty"));
        }
        let threshold = match env::var("ADA_BRIDGE_THRESHOLD") {
            Ok(v) => v
                .trim()
                .parse::<u8>()
                .context("ADA_BRIDGE_THRESHOLD must be a u8 >= 1")?,
            Err(_) => keys.len() as u8,
        };
        return Ok((keys, Some(threshold)));
    }
    let seed_hex =
        env::var("ADA_BRIDGE_SIGNING_SEED").context("ADA_BRIDGE_SIGNING_SEED is not set")?;
    Ok((vec![parse_seed(&seed_hex)?], None))
}

fn main() -> anyhow::Result<()> {
    let mut args = env::args_os().skip(1);
    let input_path = match args.next() {
        Some(path) => PathBuf::from(path),
        None => usage(),
    };
    let output_path = args.next().map(PathBuf::from);
    if args.next().is_some() {
        usage();
    }

    let payload_json = fs::read_to_string(&input_path)
        .with_context(|| format!("failed to read {}", input_path.display()))?;
    let payload: BridgeManifestPayload =
        serde_json::from_str(payload_json.trim_start_matches('\u{feff}')).with_context(|| {
            format!(
                "failed to parse {} as BridgeManifestPayload",
                input_path.display()
            )
        })?;

    // Auto-lint: forbid insecure: true, http://, and cleartext tcp in production manifests.
    let allow_insecure = env::var("ADA_ALLOW_INSECURE_MANIFEST")
        .map(|v| v.trim() == "1")
        .unwrap_or(false);
    if !allow_insecure {
        payload
            .validate_strict_production()
            .context("production manifest lint failed (set ADA_ALLOW_INSECURE_MANIFEST=1 for local dev only)")?;
    }

    let (signing_keys, threshold_opt) = load_signing_keys()?;
    let manifest = match threshold_opt {
        Some(m) => {
            let refs: Vec<&SigningKey> = signing_keys.iter().collect();
            payload.to_signed_threshold(&refs, m)?
        }
        None => payload.to_signed(&signing_keys[0])?,
    };
    let manifest_json = serde_json::to_string_pretty(&manifest)?;

    if let Some(path) = output_path {
        fs::write(&path, &manifest_json)
            .with_context(|| format!("failed to write {}", path.display()))?;
        eprintln!("wrote signed manifest to {}", path.display());
    } else {
        println!("{manifest_json}");
    }

    for (idx, key) in signing_keys.iter().enumerate() {
        eprintln!(
            "manifest public key #{}: {}",
            idx + 1,
            hex::encode(key.verifying_key().to_bytes())
        );
    }
    if let Some(m) = threshold_opt {
        eprintln!("quorum threshold: {}-of-{}", m, signing_keys.len());
    }
    eprintln!("bridge count: {}", payload.bridges.len());
    Ok(())
}
