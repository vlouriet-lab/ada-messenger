use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{
    bridge::bridge::{
        BridgeConfig as RuntimeBridgeConfig, BridgeProtocol, BridgeSource, BridgeWireFormat,
    },
    error::{ADAError, Result},
};

fn clean_required_field<'a>(value: &'a str, field_name: &str) -> Result<&'a str> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(ADAError::Bridge(format!(
            "manifest {} must not be empty",
            field_name
        )));
    }
    if trimmed
        .chars()
        .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(ADAError::Bridge(format!(
            "manifest {} must not contain whitespace or control characters",
            field_name
        )));
    }
    Ok(trimmed)
}

fn optional_clean_field(value: &Option<String>, field_name: &str) -> Result<()> {
    if let Some(value) = value {
        clean_required_field(value, field_name)?;
    }
    Ok(())
}

fn decode_32_byte_hex(
    value: &str,
    invalid_message: &str,
    length_message: &str,
) -> Result<[u8; 32]> {
    let bytes = hex::decode(value.replace(':', ""))
        .map_err(|_| ADAError::Bridge(invalid_message.into()))?;
    let array: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ADAError::Bridge(length_message.into()))?;
    Ok(array)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BridgeManifestPayload {
    pub version: u64,
    pub issued_at_ms: u64,
    pub ttl_secs: u64,
    #[serde(default)]
    pub max_attachment_bytes: Option<u64>,
    #[serde(default)]
    pub supports_realtime_calls: bool,
    #[serde(default)]
    pub bridges: Vec<ManifestBridgeEntry>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ManifestBridgeEntry {
    pub id: String,
    pub address: String,
    pub port: u16,
    pub protocol: String,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub insecure: bool,
    pub fingerprint_hex: String,
    #[serde(default)]
    pub shared_secret_hex: Option<String>,
    #[serde(default)]
    pub priority: u8,
    #[serde(default = "default_manifest_bridge_active")]
    pub is_active: bool,
    #[serde(default)]
    pub front_domain: Option<String>,
    #[serde(default)]
    pub front_url: Option<String>,
    #[serde(default)]
    pub wire_format: Option<String>,
}

/// Maximum allowed clock skew in the future for `issued_at_ms` (5 minutes).
const MAX_FUTURE_SKEW_MS: u64 = 5 * 60 * 1000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestSignatureEntry {
    pub public_key_hex: String,
    pub signature_hex: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedBridgeManifest {
    pub payload_json: String,
    /// Primary Ed25519 signature (64-byte hex). May be empty when `signatures` carries M-of-N signatures.
    #[serde(default)]
    pub signature_hex: String,
    /// Optional M-of-N community threshold signatures over `payload_json`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub signatures: Vec<ManifestSignatureEntry>,
    /// Optional required signature quorum `M` (>= 1). Defaults to 1 for single-publisher manifests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold: Option<u8>,
}

/// A manifest that passed signature verification, plus the identity of the
/// operator(s) that published it.
#[derive(Clone, Debug)]
pub struct VerifiedBridgeManifest {
    pub payload: BridgeManifestPayload,
    /// Canonical publisher identity: the sole signer for 1-of-1 manifests, or a
    /// deterministic blake3 digest of the sorted distinct signer keys for M-of-N manifests.
    pub publisher_key: [u8; 32],
    /// All distinct trusted Ed25519 signer keys that validly signed `payload`.
    pub signers: Vec<[u8; 32]>,
    /// Effective quorum threshold satisfied (`>= 1`).
    pub threshold: u8,
}

fn default_manifest_bridge_active() -> bool {
    true
}

fn canonical_quorum_publisher_id(signers: &[[u8; 32]]) -> [u8; 32] {
    if signers.len() == 1 {
        return signers[0];
    }
    let mut sorted = signers.to_vec();
    sorted.sort();
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"ada-manifest-quorum-v1");
    for key in &sorted {
        hasher.update(key);
    }
    *hasher.finalize().as_bytes()
}

impl SignedBridgeManifest {
    /// Collect every distinct trusted anchor key that validly signed `payload_json`.
    pub fn verify_signatures_all(&self, trusted_anchors: &[[u8; 32]]) -> Result<Vec<[u8; 32]>> {
        if trusted_anchors.is_empty() {
            return Err(ADAError::Bridge(
                "no trusted manifest anchors configured".into(),
            ));
        }
        let payload_bytes = self.payload_json.as_bytes();
        let mut verified_signers: Vec<[u8; 32]> = Vec::new();
        let mut seen = std::collections::HashSet::<[u8; 32]>::new();

        // 1. Verify legacy primary `signature_hex` (if non-empty) against any trusted anchor.
        let primary_sig = self.signature_hex.trim();
        if !primary_sig.is_empty() {
            let sig_bytes = hex::decode(primary_sig)
                .map_err(|_| ADAError::Bridge("manifest signature is not valid hex".into()))?;
            let sig_arr: [u8; 64] = sig_bytes
                .try_into()
                .map_err(|_| ADAError::Bridge("manifest signature has invalid length".into()))?;
            let signature = Signature::from_bytes(&sig_arr);
            for anchor_bytes in trusted_anchors {
                let key = VerifyingKey::from_bytes(anchor_bytes)
                    .map_err(|_| ADAError::Bridge("invalid trusted manifest anchor".into()))?;
                if key.verify(payload_bytes, &signature).is_ok() {
                    if seen.insert(*anchor_bytes) {
                        verified_signers.push(*anchor_bytes);
                    }
                    break;
                }
            }
        }

        // 2. Verify every entry in `signatures` (M-of-N community threshold signatures).
        for entry in &self.signatures {
            let Ok(pk) = decode_32_byte_hex(
                entry.public_key_hex.trim(),
                "invalid signer public key",
                "invalid signer public key length",
            ) else {
                continue;
            };
            if !trusted_anchors.contains(&pk) || seen.contains(&pk) {
                continue;
            }
            let Ok(sig_bytes) = hex::decode(entry.signature_hex.trim()) else {
                continue;
            };
            let Ok(sig_arr): std::result::Result<[u8; 64], _> = sig_bytes.try_into() else {
                continue;
            };
            let signature = Signature::from_bytes(&sig_arr);
            let Ok(key) = VerifyingKey::from_bytes(&pk) else {
                continue;
            };
            if key.verify(payload_bytes, &signature).is_ok() && seen.insert(pk) {
                verified_signers.push(pk);
            }
        }

        let required = self.threshold.unwrap_or(1).max(1) as usize;
        if verified_signers.len() < required {
            return Err(ADAError::InvalidSignature);
        }
        verified_signers.sort();
        Ok(verified_signers)
    }

    /// Verify that the signature(s) meet the manifest's threshold against `trusted_anchors`,
    /// returning the canonical publisher key.
    pub fn verify_signature(&self, trusted_anchors: &[[u8; 32]]) -> Result<[u8; 32]> {
        let signers = self.verify_signatures_all(trusted_anchors)?;
        Ok(canonical_quorum_publisher_id(&signers))
    }

    /// Parse and validate the manifest payload independently from signature verification.
    pub fn parse_payload(&self) -> Result<BridgeManifestPayload> {
        let payload: BridgeManifestPayload =
            serde_json::from_str(&self.payload_json).map_err(ADAError::Json)?;
        payload.validate()?;
        Ok(payload)
    }

    pub fn verify(&self, trusted_anchors: &[[u8; 32]]) -> Result<BridgeManifestPayload> {
        self.verify_signature(trusted_anchors)?;
        self.parse_payload()
    }

    /// Verify the signature(s) with an optional caller-enforced minimum quorum `min_quorum`.
    pub fn verify_with_quorum(
        &self,
        trusted_anchors: &[[u8; 32]],
        min_quorum: u8,
    ) -> Result<VerifiedBridgeManifest> {
        let signers = self.verify_signatures_all(trusted_anchors)?;
        let effective_threshold = self.threshold.unwrap_or(1).max(min_quorum).max(1);
        if signers.len() < effective_threshold as usize {
            return Err(ADAError::InvalidSignature);
        }
        let payload = self.parse_payload()?;
        let publisher_key = canonical_quorum_publisher_id(&signers);
        Ok(VerifiedBridgeManifest {
            payload,
            publisher_key,
            signers,
            threshold: effective_threshold,
        })
    }

    /// Verify the signature(s) and report which trusted key(s) signed the manifest.
    pub fn verify_with_publisher(
        &self,
        trusted_anchors: &[[u8; 32]],
    ) -> Result<VerifiedBridgeManifest> {
        self.verify_with_quorum(trusted_anchors, 1)
    }
}

impl BridgeManifestPayload {
    pub fn validate(&self) -> Result<()> {
        if self.version == 0 {
            return Err(ADAError::Bridge(
                "manifest version must be greater than zero".into(),
            ));
        }
        if self.issued_at_ms == 0 {
            return Err(ADAError::Bridge(
                "manifest issued_at_ms must be greater than zero".into(),
            ));
        }
        if self.ttl_secs == 0 {
            return Err(ADAError::Bridge(
                "manifest ttl_secs must be greater than zero".into(),
            ));
        }
        if self.max_attachment_bytes == Some(0) {
            return Err(ADAError::Bridge(
                "manifest max_attachment_bytes must be greater than zero".into(),
            ));
        }

        let mut ids = std::collections::HashSet::new();
        for entry in &self.bridges {
            entry.validate()?;
            let id = entry.id.trim().to_string();
            if !ids.insert(id.clone()) {
                return Err(ADAError::Bridge(format!(
                    "manifest bridge id {} is duplicated",
                    id
                )));
            }
        }

        Ok(())
    }

    /// Verify manifest freshness against `now_ms` (TTL expiry and future skew).
    pub fn check_ttl(&self, now_ms: u64) -> Result<()> {
        let expires_at_ms = self
            .issued_at_ms
            .saturating_add(self.ttl_secs.saturating_mul(1000));
        if now_ms > expires_at_ms {
            return Err(ADAError::Bridge(format!(
                "manifest expired (issued_at_ms={}, ttl_secs={}, now_ms={})",
                self.issued_at_ms, self.ttl_secs, now_ms
            )));
        }
        if self.issued_at_ms > now_ms.saturating_add(MAX_FUTURE_SKEW_MS) {
            return Err(ADAError::Bridge(format!(
                "manifest issued_at_ms {} is too far in the future (now_ms={})",
                self.issued_at_ms, now_ms
            )));
        }
        Ok(())
    }

    /// Strict production lint used by `sign_manifest` and release runtimes:
    /// forbids `insecure: true`, `http://` URLs, and cleartext `tcp`/`tcp_direct`.
    pub fn validate_strict_production(&self) -> Result<()> {
        self.validate()?;
        for entry in &self.bridges {
            if entry.insecure {
                return Err(ADAError::Bridge(format!(
                    "production manifest bridge '{}' must not set insecure=true",
                    entry.id
                )));
            }
            if matches!(entry.protocol.trim(), "tcp" | "tcp_direct") {
                return Err(ADAError::Bridge(format!(
                    "production manifest bridge '{}' must not use cleartext protocol '{}'",
                    entry.id, entry.protocol
                )));
            }
            if let Some(ref url) = entry.front_url {
                if !url.trim().starts_with("https://") {
                    return Err(ADAError::Bridge(format!(
                        "production manifest bridge '{}' front_url must use https://",
                        entry.id
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn to_signed(&self, signing_key: &SigningKey) -> Result<SignedBridgeManifest> {
        self.validate()?;
        let payload_json = serde_json::to_string(self).map_err(ADAError::Json)?;
        let signature = signing_key.sign(payload_json.as_bytes());
        Ok(SignedBridgeManifest {
            payload_json,
            signature_hex: hex::encode(signature.to_bytes()),
            signatures: Vec::new(),
            threshold: None,
        })
    }

    /// Sign this manifest with an M-of-N community quorum (`threshold >= 1`, `signing_keys.len() >= threshold`).
    pub fn to_signed_threshold(
        &self,
        signing_keys: &[&SigningKey],
        threshold: u8,
    ) -> Result<SignedBridgeManifest> {
        self.validate()?;
        if threshold == 0 || signing_keys.len() < threshold as usize {
            return Err(ADAError::Bridge(
                "threshold manifest requires at least M signing keys (M >= 1)".into(),
            ));
        }
        let payload_json = serde_json::to_string(self).map_err(ADAError::Json)?;
        let payload_bytes = payload_json.as_bytes();
        let mut signatures = Vec::with_capacity(signing_keys.len());
        let mut seen = std::collections::HashSet::<[u8; 32]>::new();
        for key in signing_keys {
            let pk = key.verifying_key().to_bytes();
            if !seen.insert(pk) {
                continue;
            }
            let sig = key.sign(payload_bytes);
            signatures.push(ManifestSignatureEntry {
                public_key_hex: hex::encode(pk),
                signature_hex: hex::encode(sig.to_bytes()),
            });
        }
        if signatures.len() < threshold as usize {
            return Err(ADAError::Bridge(
                "threshold manifest requires at least M distinct signing keys".into(),
            ));
        }
        let primary_sig = signatures[0].signature_hex.clone();
        Ok(SignedBridgeManifest {
            payload_json,
            signature_hex: primary_sig,
            signatures,
            threshold: Some(threshold),
        })
    }
}

impl ManifestBridgeEntry {
    pub fn validate(&self) -> Result<()> {
        clean_required_field(&self.id, "bridge id")?;
        clean_required_field(&self.address, "bridge address")?;
        if self.port == 0 {
            return Err(ADAError::Bridge(
                "manifest bridge port must be greater than zero".into(),
            ));
        }
        let protocol = clean_required_field(&self.protocol, "bridge protocol")?;

        match protocol {
            "obfs4" | "websocket" | "websocket_tls" | "tcp" | "tcp_direct" => {}
            "fronting" | "domain_fronting" => {
                let front_domain = self.front_domain.as_ref().ok_or_else(|| {
                    ADAError::Bridge("manifest domain-front bridge requires front_domain".into())
                })?;
                clean_required_field(front_domain, "bridge front_domain")?;
            }
            "meek" => {
                let front_url = self.front_url.as_ref().ok_or_else(|| {
                    ADAError::Bridge("manifest meek bridge requires front_url".into())
                })?;
                let trimmed = front_url.trim();
                if !trimmed.starts_with("https://") {
                    return Err(ADAError::Bridge(
                        "manifest meek front_url must use https".into(),
                    ));
                }
                if trimmed
                    .chars()
                    .any(|ch| ch.is_control() || ch.is_whitespace())
                {
                    return Err(ADAError::Bridge(
                        "manifest bridge front_url must not contain whitespace or control characters".into(),
                    ));
                }
            }
            other => {
                return Err(ADAError::Bridge(format!(
                    "unsupported manifest bridge protocol {}",
                    other
                )));
            }
        }

        optional_clean_field(&self.hostname, "bridge hostname")?;
        optional_clean_field(&self.front_domain, "bridge front_domain")?;
        if let Some(front_url) = &self.front_url {
            let trimmed = front_url.trim();
            if trimmed.is_empty()
                || trimmed
                    .chars()
                    .any(|ch| ch.is_control() || ch.is_whitespace())
            {
                return Err(ADAError::Bridge(
                    "manifest bridge front_url must not be empty or contain whitespace".into(),
                ));
            }
        }

        let fingerprint = decode_32_byte_hex(
            &self.fingerprint_hex,
            "manifest fingerprint is not valid hex",
            "manifest fingerprint must be 32 bytes",
        )?;
        if fingerprint == [0u8; 32] {
            return Err(ADAError::Bridge(
                "manifest fingerprint must not be all zero".into(),
            ));
        }
        if let Some(secret_hex) = &self.shared_secret_hex {
            decode_32_byte_hex(
                secret_hex,
                "manifest shared_secret is not valid hex",
                "manifest shared_secret must be 32 bytes",
            )?;
        }

        match self.wire_format.as_deref() {
            None | Some("bincode") | Some("json") => {}
            Some(other) => {
                return Err(ADAError::Bridge(format!(
                    "unsupported manifest wire format {}",
                    other
                )));
            }
        }

        Ok(())
    }

    pub fn to_runtime_bridge(&self) -> Result<RuntimeBridgeConfig> {
        self.validate()?;
        let protocol = match self.protocol.as_str() {
            "obfs4" => BridgeProtocol::Obfs4,
            "websocket" | "websocket_tls" => BridgeProtocol::WebSocketTLS,
            "fronting" | "domain_fronting" => BridgeProtocol::DomainFronting {
                front_domain: self.front_domain.clone().unwrap_or_default(),
            },
            "meek" => BridgeProtocol::Meek {
                front_url: self.front_url.clone().unwrap_or_default(),
            },
            "tcp" | "tcp_direct" => BridgeProtocol::TcpDirect,
            other => {
                return Err(ADAError::Bridge(format!(
                    "unsupported manifest bridge protocol {}",
                    other
                )));
            }
        };

        let fingerprint = decode_32_byte_hex(
            &self.fingerprint_hex,
            "manifest fingerprint is not valid hex",
            "manifest fingerprint must be 32 bytes",
        )?;

        let shared_secret = match &self.shared_secret_hex {
            Some(secret_hex) => Some(decode_32_byte_hex(
                secret_hex,
                "manifest shared_secret is not valid hex",
                "manifest shared_secret must be 32 bytes",
            )?),
            None => None,
        };

        let wire_format = match self.wire_format.as_deref() {
            None | Some("bincode") => BridgeWireFormat::Bincode,
            Some("json") => BridgeWireFormat::Json,
            Some(other) => {
                return Err(ADAError::Bridge(format!(
                    "unsupported manifest wire format {}",
                    other
                )));
            }
        };

        Ok(RuntimeBridgeConfig {
            id: self.id.clone(),
            address: self.address.clone(),
            port: self.port,
            protocol,
            fingerprint,
            shared_secret,
            priority: self.priority,
            is_active: self.is_active,
            hostname: self.hostname.clone(),
            insecure: self.insecure,
            wire_format,
            source: BridgeSource::Manifest,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry() -> ManifestBridgeEntry {
        ManifestBridgeEntry {
            id: "bridge-a".into(),
            address: "127.0.0.1".into(),
            port: 443,
            protocol: "domain_fronting".into(),
            hostname: Some("front.example".into()),
            insecure: false,
            fingerprint_hex: hex::encode([9u8; 32]),
            shared_secret_hex: Some(hex::encode([5u8; 32])),
            priority: 7,
            is_active: true,
            front_domain: Some("cdn.example".into()),
            front_url: None,
            wire_format: None,
        }
    }

    fn sample_payload() -> BridgeManifestPayload {
        BridgeManifestPayload {
            version: 3,
            issued_at_ms: 1_234,
            ttl_secs: 3_600,
            max_attachment_bytes: Some(65_536),
            supports_realtime_calls: false,
            bridges: vec![sample_entry()],
        }
    }

    #[test]
    fn manifest_roundtrip_signs_and_verifies() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let payload = sample_payload();

        let signed = payload
            .to_signed(&signing_key)
            .expect("manifest should sign");
        let verified = signed
            .verify(&[signing_key.verifying_key().to_bytes()])
            .expect("manifest should verify");

        assert_eq!(verified.version, payload.version);
        assert_eq!(verified.max_attachment_bytes, payload.max_attachment_bytes);
        assert_eq!(
            verified.supports_realtime_calls,
            payload.supports_realtime_calls
        );
        assert_eq!(verified.bridges.len(), 1);
        assert_eq!(verified.bridges[0].id, "bridge-a");
    }

    #[test]
    fn manifest_rejects_untrusted_signer() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let other_key = SigningKey::from_bytes(&[8u8; 32]);
        let signed = sample_payload()
            .to_signed(&signing_key)
            .expect("manifest should sign");

        let err = signed
            .verify(&[other_key.verifying_key().to_bytes()])
            .expect_err("manifest should reject unknown signer");

        assert!(matches!(err, ADAError::InvalidSignature));
    }

    /// The manifest's publisher identity is the key that verified it, so a caller
    /// can key a table of manifests by operator and republish safely.
    #[test]
    fn verify_with_publisher_reports_the_signing_key() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let other_key = SigningKey::from_bytes(&[8u8; 32]);
        let trusted = [
            other_key.verifying_key().to_bytes(),
            signing_key.verifying_key().to_bytes(),
        ];
        let signed = sample_payload()
            .to_signed(&signing_key)
            .expect("manifest should sign");

        let verified = signed
            .verify_with_publisher(&trusted)
            .expect("manifest should verify against the second trusted key");

        assert_eq!(
            verified.publisher_key,
            signing_key.verifying_key().to_bytes(),
            "publisher key must be the key that actually verified the signature"
        );
        assert_eq!(verified.payload.version, sample_payload().version);
    }

    #[test]
    fn manifest_entry_converts_to_runtime_bridge() {
        let runtime = sample_entry()
            .to_runtime_bridge()
            .expect("entry should convert to runtime bridge");

        assert_eq!(runtime.id, "bridge-a");
        assert_eq!(runtime.address, "127.0.0.1");
        assert_eq!(runtime.port, 443);
        assert_eq!(runtime.priority, 7);
        assert_eq!(runtime.hostname.as_deref(), Some("front.example"));
        assert_eq!(runtime.shared_secret, Some([5u8; 32]));
        assert_eq!(runtime.source, BridgeSource::Manifest);
        assert_eq!(runtime.wire_format, BridgeWireFormat::Bincode);
        assert!(matches!(
            &runtime.protocol,
            BridgeProtocol::DomainFronting { front_domain } if front_domain == "cdn.example"
        ));
    }

    #[test]
    fn manifest_entry_supports_json_wire_format() {
        let mut entry = sample_entry();
        entry.protocol = "websocket".into();
        entry.front_domain = None;
        entry.hostname = Some("ada-edge.example.workers.dev".into());
        entry.wire_format = Some("json".into());

        let runtime = entry
            .to_runtime_bridge()
            .expect("json wire format should parse");

        assert_eq!(runtime.wire_format, BridgeWireFormat::Json);
        assert!(matches!(runtime.protocol, BridgeProtocol::WebSocketTLS));
    }

    #[test]
    fn manifest_validation_rejects_missing_domain_front_field() {
        let mut entry = sample_entry();
        entry.front_domain = None;

        let err = entry
            .validate()
            .expect_err("domain fronting without front_domain should fail");

        assert!(
            matches!(err, ADAError::Bridge(message) if message.contains("requires front_domain"))
        );
    }

    #[test]
    fn manifest_validation_rejects_duplicate_bridge_ids() {
        let mut first = sample_entry();
        first.id = "dup".into();
        let mut second = sample_entry();
        second.id = "dup".into();

        let payload = BridgeManifestPayload {
            bridges: vec![first, second],
            ..sample_payload()
        };

        let err = payload
            .validate()
            .expect_err("duplicate bridge IDs should fail");

        assert!(matches!(err, ADAError::Bridge(message) if message.contains("duplicated")));
    }

    #[test]
    fn manifest_validation_rejects_zero_ttl() {
        let payload = BridgeManifestPayload {
            ttl_secs: 0,
            ..sample_payload()
        };

        let err = payload.validate().expect_err("zero ttl should fail");

        assert!(matches!(err, ADAError::Bridge(message) if message.contains("ttl_secs")));
    }

    #[test]
    fn manifest_validation_rejects_zero_fingerprint() {
        let mut entry = sample_entry();
        entry.fingerprint_hex = hex::encode([0u8; 32]);

        let err = entry.validate().expect_err("zero fingerprint should fail");

        assert!(matches!(err, ADAError::Bridge(message) if message.contains("fingerprint")));
    }

    #[test]
    fn threshold_m_of_n_manifest_verifies_quorum_and_blocks_duplicate_signer() {
        let k1 = SigningKey::from_bytes(&[1u8; 32]);
        let k2 = SigningKey::from_bytes(&[2u8; 32]);
        let k3 = SigningKey::from_bytes(&[3u8; 32]);
        let anchors = vec![
            k1.verifying_key().to_bytes(),
            k2.verifying_key().to_bytes(),
            k3.verifying_key().to_bytes(),
        ];

        // 2-of-3 signed by k1 + k2 passes!
        let payload = sample_payload();
        let manifest = payload
            .to_signed_threshold(&[&k1, &k2], 2)
            .expect("2-of-3 sign");
        let verified = manifest
            .verify_with_publisher(&anchors)
            .expect("2-of-3 verify");
        assert_eq!(verified.threshold, 2);
        assert_eq!(verified.signers.len(), 2);

        // If k2 is revoked (only k1 + k3 trusted), 2-of-3 MUST FAIL!
        let reduced_anchors = vec![k1.verifying_key().to_bytes(), k3.verifying_key().to_bytes()];
        assert!(manifest.verify_with_publisher(&reduced_anchors).is_err());

        // Duplicate signature from k1 twice MUST NOT satisfy threshold=2!
        let mut dup = manifest.clone();
        dup.signatures = vec![
            dup.signatures[0].clone(),
            dup.signatures[0].clone(),
        ];
        assert!(dup.verify_with_publisher(&anchors).is_err());
    }

    #[test]
    fn manifest_ttl_and_strict_production_lint() {
        let mut payload = sample_payload();
        payload.issued_at_ms = 1_000_000;
        payload.ttl_secs = 60;
        assert!(payload.check_ttl(1_030_000).is_ok());
        assert!(payload.check_ttl(1_060_001).is_err()); // expired
        assert!(payload.check_ttl(100_000).is_err()); // too far in the future

        payload.bridges[0].insecure = true;
        assert!(payload.validate_strict_production().is_err());
    }
}
