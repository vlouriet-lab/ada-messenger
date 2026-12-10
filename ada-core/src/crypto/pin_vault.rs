//! `pin_vault.rs` — Sealed protocol envelope (ADPV v2) + 3-slot Plausible Deniability vault.
//!
//! ## Threat Model & Architectural Invariants (PIN v2)
//! 1. **Strength validation (`validate_pin_strength`)**:
//!    - Default requires 6–12 digits OR an alphanumeric passphrase (>= 6 chars).
//!    - Rejects trivial PINs (`0000`, `1234`, `123456`, repeated chars, sequential runs).
//!    - Legacy 4-digit PINs are allowed ONLY with `allow_legacy_4_digit = true` and carry
//!      an explicit `weak_length_warning = true`.
//! 2. **ADPV v2 with adaptive Argon2id**:
//!    - Calibrates `(mem_kib, iters, parallel)` to 500–800 ms on the current device
//!      (mobile: 64–128 MiB, t=3..6; desktop: 128–256 MiB, t=4..6).
//!    - Stores `(mem_kib, iters, parallel)` in the ADPV v2 header AND binds them in
//!      AES-256-GCM AAD so an attacker cannot downgrade KDF parameters.
//!    - Strictly binds the KDF output to a 256-bit hardware/OS-backed `protocol_anchor`
//!      via HKDF-SHA256 (`ada/pin-vault-protocol/v2`).
//! 3. **Plausible Deniability 3-slot Vault (`ADPV3`)**:
//!    - Always contains **3 identical-size ADPV v2 slots** in random order:
//!      Real + Clean (or indistinguishable dummy) + Kill (or indistinguishable dummy).
//!    - All 3 slots share identical Argon2id cost and identical byte length.
//!    - `unseal_bundle` evaluates ALL 3 slots (no early return timing oracle) and returns
//!      `{ role, payload }`.

use crate::error::{ADAError, Result};
use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Key, Nonce,
};
use argon2::{Argon2, Params as Argon2Params, Version as Argon2Version};
use hkdf::Hkdf;
use rand::{rngs::OsRng, seq::SliceRandom, Rng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::time::Instant;
use zeroize::{Zeroize, Zeroizing};

pub const PIN_VAULT_MAGIC: [u8; 4] = *b"ADPV";
pub const PIN_VAULT_VERSION_V1: u8 = 1;
pub const PIN_VAULT_VERSION: u8 = 2;
pub const PIN_VAULT_SALT_LEN: usize = 16;
pub const PIN_VAULT_NONCE_LEN: usize = 12;
pub const PIN_VAULT_TAG_LEN: usize = 16;
/// V1 header: MAGIC(4) | VER(1) | SALT(16) | NONCE(12) = 33 bytes
pub const PIN_VAULT_HEADER_LEN_V1: usize = 4 + 1 + PIN_VAULT_SALT_LEN + PIN_VAULT_NONCE_LEN;
/// V2 header: MAGIC(4) | VER(1) | MEM_KIB(4) | ITERS(4) | PARALLEL(4) | SALT(16) | NONCE(12) = 45 bytes
pub const PIN_VAULT_HEADER_LEN_V2: usize = 4 + 1 + 12 + PIN_VAULT_SALT_LEN + PIN_VAULT_NONCE_LEN;
/// Minimum header length accepted by FFI entry points (supports both V1 and V2).
pub const PIN_VAULT_HEADER_LEN: usize = PIN_VAULT_HEADER_LEN_V1;

/// 3-slot Plausible Deniability Bundle header: MAGIC("ADP3", 4) | VER(1) | SLOT_LEN:u16 BE(2) | 3 * SLOT
pub const PIN_BUNDLE_MAGIC: [u8; 4] = *b"ADP3";
pub const PIN_BUNDLE_VERSION: u8 = 2;
pub const PIN_BUNDLE_SLOTS: usize = 3;
/// Fixed plaintext payload inside every bundle slot: `[role_tag: u8 | 32-byte payload]`
const BUNDLE_SLOT_PLAINTEXT_LEN: usize = 33;
const ROLE_TAG_REAL: u8 = 0x01;
const ROLE_TAG_CLEAN: u8 = 0x02;
const ROLE_TAG_KILL: u8 = 0x03;
const ROLE_TAG_DUMMY: u8 = 0xFF;

const DEFAULT_ARGON2_MEM_KIB: u32 = 64 * 1024; // 64 MiB
const DEFAULT_ARGON2_ITERS: u32 = 3;
const DEFAULT_ARGON2_PARALLEL: u32 = 1;

// Safety bounds to prevent DoS from corrupted/malicious envelopes on unseal
const MIN_ARGON2_MEM_KIB: u32 = 16 * 1024;
const MAX_ARGON2_MEM_KIB: u32 = 512 * 1024; // 512 MiB ceiling
const MIN_ARGON2_ITERS: u32 = 2;
const MAX_ARGON2_ITERS: u32 = 16;
const MAX_ARGON2_PARALLEL: u32 = 4;

const HKDF_INFO_V1: &[u8] = b"ada/pin-vault-protocol/v1";
const HKDF_INFO_V2: &[u8] = b"ada/pin-vault-protocol/v2";

/// Argon2id parameters stored inside ADPV v2 headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Argon2Config {
    pub mem_kib: u32,
    pub iters: u32,
    pub parallel: u32,
}

impl Default for Argon2Config {
    fn default() -> Self {
        Self {
            mem_kib: DEFAULT_ARGON2_MEM_KIB,
            iters: DEFAULT_ARGON2_ITERS,
            parallel: DEFAULT_ARGON2_PARALLEL,
        }
    }
}

impl Argon2Config {
    pub fn desktop_default() -> Self {
        Self {
            mem_kib: 128 * 1024, // 128 MiB
            iters: 4,
            parallel: 1,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if self.mem_kib < MIN_ARGON2_MEM_KIB || self.mem_kib > MAX_ARGON2_MEM_KIB {
            return Err(ADAError::Crypto(format!(
                "Argon2 mem_kib {} outside safe bounds",
                self.mem_kib
            )));
        }
        if self.iters < MIN_ARGON2_ITERS || self.iters > MAX_ARGON2_ITERS {
            return Err(ADAError::Crypto(format!(
                "Argon2 iters {} outside safe bounds",
                self.iters
            )));
        }
        if self.parallel == 0 || self.parallel > MAX_ARGON2_PARALLEL {
            return Err(ADAError::Crypto(format!(
                "Argon2 parallel {} outside safe bounds",
                self.parallel
            )));
        }
        Ok(())
    }
}

/// Calibrate Argon2id cost parameters on the current device targeting ~500–800 ms
/// (desktop scales up to 256 MiB / t=4..6; mobile stays within 64–128 MiB / t=3..6).
pub fn calibrate_argon2_params(target_ms: u64, is_desktop: bool) -> Argon2Config {
    let target = target_ms.clamp(180, 900);
    let mem_kib = if is_desktop { 128 * 1024 } else { 64 * 1024 };
    let max_mem_kib = if is_desktop { 256 * 1024 } else { 128 * 1024 };
    let min_iters = if is_desktop { 4 } else { 3 };
    let max_iters = 6u32;

    let probe_salt = [0xA5u8; PIN_VAULT_SALT_LEN];
    let probe_pin = b"calibration-probe";
    let mut out = [0u8; 32];

    let start = Instant::now();
    let probe_params = Argon2Params::new(mem_kib, 2, 1, Some(32));
    let elapsed_ms = if let Ok(p) = probe_params {
        let argon2 = Argon2::new(argon2::Algorithm::Argon2id, Argon2Version::V0x13, p);
        let _ = argon2.hash_password_into(probe_pin, &probe_salt, &mut out);
        start.elapsed().as_millis().max(1) as u64
    } else {
        return if is_desktop {
            Argon2Config::desktop_default()
        } else {
            Argon2Config::default()
        };
    };

    // Scale memory up if 2 iterations took < target / 4 (fast CPU)
    let (chosen_mem, per_iter_ms) = if elapsed_ms * 4 < target && max_mem_kib > mem_kib {
        (max_mem_kib, (elapsed_ms * (max_mem_kib / mem_kib) as u64 / 2).max(1))
    } else {
        (mem_kib, (elapsed_ms / 2).max(1))
    };

    let desired_iters = ((target / per_iter_ms) as u32).clamp(min_iters, max_iters);
    Argon2Config {
        mem_kib: chosen_mem,
        iters: desired_iters,
        parallel: 1,
    }
}

/// Result of PIN/passcode strength validation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinStrengthReport {
    pub valid: bool,
    pub weak_length_warning: bool,
    pub reason: Option<String>,
}

const TRIVIAL_PIN_BLOCKLIST: &[&str] = &[
    "0000", "1111", "2222", "3333", "4444", "5555", "6666", "7777", "8888", "9999",
    "1234", "4321", "0123", "3210", "1122", "2211", "1212", "2121", "1010", "2580",
    "0852", "1379", "2468", "1357", "1004", "2000", "2024", "2025", "2026",
    "000000", "111111", "222222", "333333", "444444", "555555", "666666", "777777",
    "888888", "999999", "123456", "654321", "012345", "543210", "123123", "121212",
    "112233", "010203", "135790", "246802", "159753", "147258", "147852", "123321",
    "111222", "666666", "696969", "qwerty", "qwerty123", "password", "pass123",
    "letmein", "admin1", "12345678", "87654321", "123456789", "00000000",
];

fn is_all_identical(chars: &[char]) -> bool {
    chars.first().map(|f| chars.iter().all(|c| c == f)).unwrap_or(false)
}

fn is_monotonic_sequence(chars: &[char]) -> bool {
    if chars.len() < 4 {
        return false;
    }
    let diffs: Vec<i32> = chars
        .windows(2)
        .map(|w| (w[1] as i32) - (w[0] as i32))
        .collect();
    if diffs.is_empty() {
        return false;
    }
    let first = diffs[0];
    (first == 1 || first == -1) && diffs.iter().all(|&d| d == first)
}

fn is_short_repeating_pattern(s: &str) -> bool {
    let bytes = s.as_bytes();
    let len = bytes.len();
    for pat_len in 1..=(len / 2).min(3) {
        if len % pat_len == 0 {
            let pat = &bytes[..pat_len];
            if bytes.chunks(pat_len).all(|c| c == pat) {
                return true;
            }
        }
    }
    false
}

/// Validate PIN/passcode entropy per Stage 2.1 specification:
/// - Default: 6–12 digits OR alphanumeric/printable passphrase of 6–64 characters.
/// - 4–5 digit PINs allowed ONLY when `allow_legacy_4_digit == true` with `weak_length_warning = true`.
/// - Always rejects trivial/blocklisted, all-identical, repeating, and sequential PINs.
pub fn validate_pin_strength(pin: &str, allow_legacy_4_digit: bool) -> PinStrengthReport {
    let trimmed = pin.trim();
    if trimmed.is_empty() || trimmed.len() != pin.len() {
        return PinStrengthReport {
            valid: false,
            weak_length_warning: false,
            reason: Some("PIN не должен быть пустым или содержать крайние пробелы".into()),
        };
    }
    if trimmed.len() > 64 {
        return PinStrengthReport {
            valid: false,
            weak_length_warning: false,
            reason: Some("Максимальная длина пароля — 64 символа".into()),
        };
    }
    let all_digits = trimmed.chars().all(|c| c.is_ascii_digit());
    let chars: Vec<char> = trimmed.chars().collect();
    let len = chars.len();

    if len < 4 {
        return PinStrengthReport {
            valid: false,
            weak_length_warning: false,
            reason: Some("Минимальная длина PIN — 6 цифр (или 4 цифры с предупреждением)".into()),
        };
    }

    let weak_length_warning = if len < 6 {
        if !allow_legacy_4_digit || !all_digits {
            return PinStrengthReport {
                valid: false,
                weak_length_warning: true,
                reason: Some("Рекомендуется минимум 6 цифр или буквенно-цифровой пароль".into()),
            };
        }
        true
    } else {
        false
    };

    if all_digits && len > 12 {
        return PinStrengthReport {
            valid: false,
            weak_length_warning: false,
            reason: Some("Цифровой PIN ограничен 12 цифрами (для длиннее добавьте буквы)".into()),
        };
    }

    let lower = trimmed.to_ascii_lowercase();
    if TRIVIAL_PIN_BLOCKLIST.contains(&lower.as_str())
        || is_all_identical(&chars)
        || is_monotonic_sequence(&chars)
        || is_short_repeating_pattern(&lower)
    {
        return PinStrengthReport {
            valid: false,
            weak_length_warning,
            reason: Some("Слишком простой PIN (повторы, последовательности или частые комбинации запрещены)".into()),
        };
    }

    PinStrengthReport {
        valid: true,
        weak_length_warning,
        reason: if weak_length_warning {
            Some("Короткий 4–5-значный PIN слабее 6-значного — используйте только на свой риск".into())
        } else {
            None
        },
    }
}

/// Role returned when unsealing a 3-slot Plausible Deniability vault bundle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinBundleRole {
    Real,
    Clean,
    Kill,
    None,
}

#[derive(Clone, Debug)]
pub struct BundleUnsealResult {
    pub role: PinBundleRole,
    pub real_cells: Option<Zeroizing<[u8; 32]>>,
}

/// Seal sensitive plaintext into an ADPV v2 envelope using default Argon2id parameters.
pub fn seal(pin: &str, protocol_anchor: &[u8; 32], plaintext: &[u8]) -> Result<Vec<u8>> {
    seal_with_config(pin, protocol_anchor, plaintext, Argon2Config::default())
}

/// Seal sensitive plaintext into an ADPV v2 envelope with explicit Argon2id parameters
/// stored in the header and authenticated via AES-256-GCM AAD.
///
/// Output v2 layout:
/// `[ MAGIC(4) | VER=2(1) | MEM_KIB(4) | ITERS(4) | PARALLEL(4) | SALT(16) | NONCE(12) | CT+TAG(N+16) ]`
pub fn seal_with_config(
    pin: &str,
    protocol_anchor: &[u8; 32],
    plaintext: &[u8],
    config: Argon2Config,
) -> Result<Vec<u8>> {
    if pin.trim().is_empty() {
        return Err(ADAError::Crypto("PIN cannot be empty".to_string()));
    }
    if plaintext.is_empty() {
        return Err(ADAError::Crypto("Plaintext payload cannot be empty".to_string()));
    }
    config.validate()?;

    let salt: [u8; PIN_VAULT_SALT_LEN] = rand::rngs::OsRng.gen();
    let nonce_bytes: [u8; PIN_VAULT_NONCE_LEN] = rand::rngs::OsRng.gen();

    let vault_key = derive_vault_key_with_config(
        pin.as_bytes(),
        protocol_anchor,
        &salt,
        config,
        HKDF_INFO_V2,
    )?;

    let aad = build_v2_aad(config, &salt);
    let key = Key::<Aes256Gcm>::from_slice(&*vault_key);
    let cipher = Aes256Gcm::new(key);
    let nonce = Nonce::from_slice(&nonce_bytes);

    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .map_err(|e| ADAError::Crypto(format!("PIN vault encryption failed: {e}")))?;

    let mut envelope = Vec::with_capacity(PIN_VAULT_HEADER_LEN_V2 + ciphertext.len());
    envelope.extend_from_slice(&aad); // MAGIC(4) | VER(1) | MEM(4) | ITERS(4) | PAR(4) | SALT(16)
    envelope.extend_from_slice(&nonce_bytes);
    envelope.extend_from_slice(&ciphertext);
    Ok(envelope)
}

/// Unseal an ADPV v1 or v2 protocol envelope.
pub fn unseal(pin: &str, protocol_anchor: &[u8; 32], envelope: &[u8]) -> Result<Vec<u8>> {
    if envelope.len() < PIN_VAULT_HEADER_LEN_V1 + PIN_VAULT_TAG_LEN {
        return Err(ADAError::Crypto(format!(
            "Envelope truncated: length {} is less than minimum required {}",
            envelope.len(),
            PIN_VAULT_HEADER_LEN_V1 + PIN_VAULT_TAG_LEN
        )));
    }
    if &envelope[0..4] != PIN_VAULT_MAGIC {
        return Err(ADAError::Crypto(
            "Invalid PIN vault header: magic mismatch".to_string(),
        ));
    }

    match envelope[4] {
        PIN_VAULT_VERSION_V1 => unseal_v1(pin, protocol_anchor, envelope),
        PIN_VAULT_VERSION => unseal_v2(pin, protocol_anchor, envelope),
        other => Err(ADAError::Crypto(format!(
            "Unsupported PIN vault version: {other}"
        ))),
    }
}

fn unseal_v1(pin: &str, protocol_anchor: &[u8; 32], envelope: &[u8]) -> Result<Vec<u8>> {
    let salt_end = 5 + PIN_VAULT_SALT_LEN;
    let nonce_end = salt_end + PIN_VAULT_NONCE_LEN;
    let salt: [u8; PIN_VAULT_SALT_LEN] = envelope[5..salt_end]
        .try_into()
        .map_err(|_| ADAError::Crypto("Invalid salt slice".to_string()))?;
    let nonce_bytes: [u8; PIN_VAULT_NONCE_LEN] = envelope[salt_end..nonce_end]
        .try_into()
        .map_err(|_| ADAError::Crypto("Invalid nonce slice".to_string()))?;
    let ciphertext = &envelope[nonce_end..];

    let vault_key = derive_vault_key_with_config(
        pin.as_bytes(),
        protocol_anchor,
        &salt,
        Argon2Config::default(),
        HKDF_INFO_V1,
    )?;

    let mut aad = Vec::with_capacity(4 + 1 + PIN_VAULT_SALT_LEN);
    aad.extend_from_slice(&PIN_VAULT_MAGIC);
    aad.push(PIN_VAULT_VERSION_V1);
    aad.extend_from_slice(&salt);

    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&*vault_key));
    cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|e| ADAError::Crypto(format!("PIN vault v1 unseal authentication failed: {e}")))
}

fn unseal_v2(pin: &str, protocol_anchor: &[u8; 32], envelope: &[u8]) -> Result<Vec<u8>> {
    if envelope.len() < PIN_VAULT_HEADER_LEN_V2 + PIN_VAULT_TAG_LEN {
        return Err(ADAError::Crypto("ADPV v2 envelope truncated".to_string()));
    }
    let config = Argon2Config {
        mem_kib: u32::from_be_bytes([envelope[5], envelope[6], envelope[7], envelope[8]]),
        iters: u32::from_be_bytes([envelope[9], envelope[10], envelope[11], envelope[12]]),
        parallel: u32::from_be_bytes([envelope[13], envelope[14], envelope[15], envelope[16]]),
    };
    config.validate()?;

    let salt_start = 17;
    let salt_end = salt_start + PIN_VAULT_SALT_LEN;
    let nonce_end = salt_end + PIN_VAULT_NONCE_LEN;
    let salt: [u8; PIN_VAULT_SALT_LEN] = envelope[salt_start..salt_end]
        .try_into()
        .map_err(|_| ADAError::Crypto("Invalid v2 salt slice".to_string()))?;
    let nonce_bytes: [u8; PIN_VAULT_NONCE_LEN] = envelope[salt_end..nonce_end]
        .try_into()
        .map_err(|_| ADAError::Crypto("Invalid v2 nonce slice".to_string()))?;
    let ciphertext = &envelope[nonce_end..];

    let vault_key = derive_vault_key_with_config(
        pin.as_bytes(),
        protocol_anchor,
        &salt,
        config,
        HKDF_INFO_V2,
    )?;

    let aad = build_v2_aad(config, &salt);
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(&*vault_key));
    cipher
        .decrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload {
                msg: ciphertext,
                aad: &aad,
            },
        )
        .map_err(|e| ADAError::Crypto(format!("PIN vault v2 unseal authentication failed: {e}")))
}

/// Seal a 3-slot Plausible Deniability ADPV v2 vault bundle:
/// - Slot A: Real PIN -> `[ROLE_TAG_REAL | real_cells(32)]`
/// - Slot B: Clean PIN (if set) -> `[ROLE_TAG_CLEAN | random(32)]`, else random dummy ADPV v2 slot
/// - Slot C: Kill PIN (if set) -> `[ROLE_TAG_KILL | random(32)]`, else random dummy ADPV v2 slot
///
/// All 3 slots share identical Argon2id cost and identical byte length, and their
/// positions are randomly permuted so an adversary inspecting storage cannot tell
/// whether a Clean or Kill PIN exists.
pub fn seal_bundle(
    real_pin: &str,
    clean_pin: Option<&str>,
    kill_pin: Option<&str>,
    protocol_anchor: &[u8; 32],
    real_cells: &[u8; 32],
    config: Argon2Config,
) -> Result<Vec<u8>> {
    config.validate()?;
    if let Some(cp) = clean_pin {
        if cp == real_pin {
            return Err(ADAError::Crypto("Clean PIN must differ from Real PIN".into()));
        }
    }
    if let Some(kp) = kill_pin {
        if kp == real_pin {
            return Err(ADAError::Crypto("Kill PIN must differ from Real PIN".into()));
        }
        if clean_pin == Some(kp) {
            return Err(ADAError::Crypto("Kill PIN must differ from Clean PIN".into()));
        }
    }

    let mut real_pt = Zeroizing::new([0u8; BUNDLE_SLOT_PLAINTEXT_LEN]);
    real_pt[0] = ROLE_TAG_REAL;
    real_pt[1..33].copy_from_slice(real_cells);
    let slot_real = seal_with_config(real_pin, protocol_anchor, &*real_pt, config)?;

    let slot_clean = make_aux_or_dummy_slot(clean_pin, ROLE_TAG_CLEAN, protocol_anchor, config)?;
    let slot_kill = make_aux_or_dummy_slot(kill_pin, ROLE_TAG_KILL, protocol_anchor, config)?;

    let slot_len = slot_real.len();
    debug_assert_eq!(slot_clean.len(), slot_len);
    debug_assert_eq!(slot_kill.len(), slot_len);

    let mut slots = [slot_real, slot_clean, slot_kill];
    slots.shuffle(&mut rand::rngs::OsRng);

    let mut out = Vec::with_capacity(4 + 1 + 2 + slot_len * PIN_BUNDLE_SLOTS);
    out.extend_from_slice(&PIN_BUNDLE_MAGIC);
    out.push(PIN_BUNDLE_VERSION);
    out.extend_from_slice(&(slot_len as u16).to_be_bytes());
    for s in &slots {
        out.extend_from_slice(s);
    }
    Ok(out)
}

fn make_aux_or_dummy_slot(
    maybe_pin: Option<&str>,
    role_tag: u8,
    protocol_anchor: &[u8; 32],
    config: Argon2Config,
) -> Result<Vec<u8>> {
    let mut pt = Zeroizing::new([0u8; BUNDLE_SLOT_PLAINTEXT_LEN]);
    OsRng.fill_bytes(&mut pt[1..33]);
    match maybe_pin {
        Some(pin) if !pin.trim().is_empty() => {
            pt[0] = role_tag;
            seal_with_config(pin, protocol_anchor, &*pt, config)
        }
        _ => {
            // Indistinguishable dummy slot encrypted under a random unrecoverable 32-byte key
            pt[0] = ROLE_TAG_DUMMY;
            let mut dummy_pin_bytes = Zeroizing::new([0u8; 32]);
            OsRng.fill_bytes(&mut *dummy_pin_bytes);
            let dummy_pin_hex = Zeroizing::new(hex::encode(&*dummy_pin_bytes));
            seal_with_config(dummy_pin_hex.as_str(), protocol_anchor, &*pt, config)
        }
    }
}

/// Unseal a 3-slot Plausible Deniability ADPV3 bundle.
/// Evaluates all 3 slots without short-circuiting to prevent timing oracles.
pub fn unseal_bundle(
    pin: &str,
    protocol_anchor: &[u8; 32],
    bundle: &[u8],
) -> Result<BundleUnsealResult> {
    if bundle.len() < 7 || &bundle[0..4] != PIN_BUNDLE_MAGIC || bundle[4] != PIN_BUNDLE_VERSION {
        return Err(ADAError::Crypto("Invalid ADPV3 bundle header".into()));
    }
    let slot_len = u16::from_be_bytes([bundle[5], bundle[6]]) as usize;
    let expected_slot_len = PIN_VAULT_HEADER_LEN_V2 + BUNDLE_SLOT_PLAINTEXT_LEN + PIN_VAULT_TAG_LEN;
    if slot_len != expected_slot_len || bundle.len() != 7 + slot_len * PIN_BUNDLE_SLOTS {
        return Err(ADAError::Crypto("Corrupted ADPV3 bundle slot framing".into()));
    }

    let mut matched_role = PinBundleRole::None;
    let mut matched_cells: Option<Zeroizing<[u8; 32]>> = None;

    for i in 0..PIN_BUNDLE_SLOTS {
        let start = 7 + i * slot_len;
        let slot_slice = &bundle[start..start + slot_len];
        if let Ok(mut pt) = unseal_v2(pin, protocol_anchor, slot_slice) {
            if pt.len() == BUNDLE_SLOT_PLAINTEXT_LEN {
                match pt[0] {
                    ROLE_TAG_REAL => {
                        let mut cells = Zeroizing::new([0u8; 32]);
                        cells.copy_from_slice(&pt[1..33]);
                        matched_role = PinBundleRole::Real;
                        matched_cells = Some(cells);
                    }
                    ROLE_TAG_CLEAN => {
                        if matched_role == PinBundleRole::None {
                            matched_role = PinBundleRole::Clean;
                        }
                    }
                    ROLE_TAG_KILL => {
                        if matched_role == PinBundleRole::None {
                            matched_role = PinBundleRole::Kill;
                        }
                    }
                    _ => {}
                }
            }
            pt.zeroize();
        }
    }

    Ok(BundleUnsealResult {
        role: matched_role,
        real_cells: matched_cells,
    })
}

fn build_v2_aad(config: Argon2Config, salt: &[u8; PIN_VAULT_SALT_LEN]) -> [u8; 33] {
    let mut aad = [0u8; 33];
    aad[0..4].copy_from_slice(&PIN_VAULT_MAGIC);
    aad[4] = PIN_VAULT_VERSION;
    aad[5..9].copy_from_slice(&config.mem_kib.to_be_bytes());
    aad[9..13].copy_from_slice(&config.iters.to_be_bytes());
    aad[13..17].copy_from_slice(&config.parallel.to_be_bytes());
    aad[17..33].copy_from_slice(salt);
    aad
}

fn derive_vault_key_with_config(
    pin_bytes: &[u8],
    protocol_anchor: &[u8; 32],
    salt: &[u8; PIN_VAULT_SALT_LEN],
    config: Argon2Config,
    hkdf_info: &[u8],
) -> Result<Zeroizing<[u8; 32]>> {
    let params = Argon2Params::new(config.mem_kib, config.iters, config.parallel, Some(32))
        .map_err(|e| ADAError::Crypto(format!("Argon2 params: {e}")))?;
    let argon2 = Argon2::new(argon2::Algorithm::Argon2id, Argon2Version::V0x13, params);

    let mut pin_stretched = [0u8; 32];
    argon2
        .hash_password_into(pin_bytes, salt, &mut pin_stretched)
        .map_err(|e| ADAError::Crypto(format!("Argon2id PIN stretch failed: {e}")))?;

    let mut ikm = [0u8; 64];
    ikm[..32].copy_from_slice(protocol_anchor);
    ikm[32..].copy_from_slice(&pin_stretched);
    pin_stretched.zeroize();

    let hk = Hkdf::<Sha256>::new(Some(salt), &ikm);
    ikm.zeroize();

    let mut vault_key = [0u8; 32];
    hk.expand(hkdf_info, &mut vault_key)
        .map_err(|e| ADAError::Crypto(format!("HKDF expand failed: {e}")))?;

    Ok(Zeroizing::new(vault_key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_seal_and_unseal_v2_roundtrip() {
        let pin = "492081";
        let anchor = [0x5au8; 32];
        let pattern_cells = (0u8..32).collect::<Vec<_>>();

        let sealed = seal(pin, &anchor, &pattern_cells).expect("seal must succeed");
        assert_eq!(&sealed[0..4], &PIN_VAULT_MAGIC);
        assert_eq!(sealed[4], PIN_VAULT_VERSION);
        assert_eq!(sealed.len(), PIN_VAULT_HEADER_LEN_V2 + 32 + PIN_VAULT_TAG_LEN);

        let unsealed = unseal(pin, &anchor, &sealed).expect("unseal must succeed");
        assert_eq!(unsealed, pattern_cells);
    }

    #[test]
    fn test_v2_aad_prevents_argon2_param_tampering() {
        let pin = "839201";
        let anchor = [0x33u8; 32];
        let mut sealed = seal(pin, &anchor, b"pattern_key_cells_32bytes_123456").unwrap();
        // Attempt to downgrade mem_kib in header
        sealed[5..9].copy_from_slice(&(16 * 1024u32).to_be_bytes());
        assert!(unseal(pin, &anchor, &sealed).is_err());
    }

    #[test]
    fn test_pin_strength_validation_and_blocklist() {
        assert!(!validate_pin_strength("0000", true).valid);
        assert!(!validate_pin_strength("123456", false).valid);
        assert!(!validate_pin_strength("987654", false).valid);
        assert!(!validate_pin_strength("111111", false).valid);
        assert!(!validate_pin_strength("121212", false).valid);
        assert!(!validate_pin_strength("4829", false).valid);

        let legacy4 = validate_pin_strength("4829", true);
        assert!(legacy4.valid);
        assert!(legacy4.weak_length_warning);

        let strong6 = validate_pin_strength("849205", false);
        assert!(strong6.valid);
        assert!(!strong6.weak_length_warning);

        let pass = validate_pin_strength("K9#mP2x", false);
        assert!(pass.valid);
        assert!(!pass.weak_length_warning);
    }

    #[test]
    fn test_plausible_deniability_3_slot_bundle_fixed_size_and_roles() {
        let anchor = [0x77u8; 32];
        let cells = [0x42u8; 32];
        let fast_cfg = Argon2Config {
            mem_kib: 16 * 1024,
            iters: 2,
            parallel: 1,
        };

        // Bundle WITHOUT clean/kill PINs must have the EXACT SAME byte length as one WITH both!
        let bundle_real_only =
            seal_bundle("849205", None, None, &anchor, &cells, fast_cfg).unwrap();
        let bundle_all_three = seal_bundle(
            "849205",
            Some("371940"),
            Some("602814"),
            &anchor,
            &cells,
            fast_cfg,
        )
        .unwrap();
        assert_eq!(bundle_real_only.len(), bundle_all_three.len());

        let r_real = unseal_bundle("849205", &anchor, &bundle_all_three).unwrap();
        assert_eq!(r_real.role, PinBundleRole::Real);
        assert_eq!(r_real.real_cells.as_deref(), Some(&cells));

        let r_clean = unseal_bundle("371940", &anchor, &bundle_all_three).unwrap();
        assert_eq!(r_clean.role, PinBundleRole::Clean);
        assert!(r_clean.real_cells.is_none());

        let r_kill = unseal_bundle("602814", &anchor, &bundle_all_three).unwrap();
        assert_eq!(r_kill.role, PinBundleRole::Kill);
        assert!(r_kill.real_cells.is_none());

        let r_wrong = unseal_bundle("991188", &anchor, &bundle_all_three).unwrap();
        assert_eq!(r_wrong.role, PinBundleRole::None);
    }

    #[test]
    fn test_corrupted_and_truncated_envelopes_fail() {
        let pin = "918273";
        let anchor = [0xaa; 32];
        let mut sealed = seal(pin, &anchor, b"short_data").expect("seal");
        sealed[0] ^= 0xff;
        assert!(unseal(pin, &anchor, &sealed).is_err());
        sealed[0] ^= 0xff;
        let last = sealed.len() - 1;
        sealed[last] ^= 0x01;
        assert!(unseal(pin, &anchor, &sealed).is_err());
        assert!(unseal(pin, &anchor, &[0u8; 20]).is_err());
    }
}
