# ADA Messenger — Automated Test & Verification Results

> **Updated:** December 2026 (post-Stage 6 verification; resolves all historical 213 / 157 / 146 / 102 count discrepancies across docs).  
> **Source of truth:** the commands below and CI outputs in [`.github/workflows/`](../../.github/workflows/).

---

## 1. Summary of Verified Local Runs (Windows x86_64)

| Component | Command | Passed | Failed | Ignored | Notes |
| :--- | :--- | ---: | ---: | ---: | :--- |
| **`ada-core` unit tests (`--lib`)** | `cargo test --manifest-path ada-core/Cargo.toml --no-default-features --features mobile-dev --lib -j 2` | **225** | 0 | 2 | 2 live-relay network tests marked `#[ignore]` in offline runs |
| **`ada-core` deterministic fuzz-stress (`fuzz_smoke`)** | `cargo test --manifest-path ada-core/Cargo.toml --no-default-features --features mobile-dev --test fuzz_smoke -j 2` | **6** | 0 | 0 | **60,000** seeded/mutated adversarial iterations across all 6 binary/protocol parsers (10,000 each) |
| **`ada-core` integration & hostile-network (`integration`)** | `cargo test --manifest-path ada-core/Cargo.toml --no-default-features --features mobile-dev --test integration -j 2` | **20** | 0 | 0 | End-to-end DM, replay dedup, hostile-network bridge/mailbox/chunk recovery |
| **`ada-core` CLI binaries check (`--bins`)** | `cargo check --manifest-path ada-core/Cargo.toml --no-default-features --features mobile-dev --bins -j 2` | **5 bins** | 0 | 0 | `ada-node`, `ada-bridge-node`, `sign_manifest`, `verify_manifest`, `derive_manifest_public_key` |
| **Total Rust (`ada-core`)** | `--lib --tests` | **251** | **0** | **2** | Excludes tests of 8 dead modules removed in Stage 6 (`opus`, `audio.rs`, `steg.rs`, `mesh_handoff.rs`, `router.rs`, `sync.rs`, `iroh_fallback.rs`, `metrics.rs`) |
| **`cf-workers/serverless-bridge-worker`** | `npm test` (`node --test "test/**/*.test.mjs"`) | **33** | 0 | 0 | Auth, challenge layout parity with Rust, replay protection, mailbox TTL/clamping, fingerprint fail-closed |
| **`cf-workers` syntax check (all 3 workers)** | `node --check` on `manifest-worker`, `ws-bridge-worker`, `serverless-bridge-worker` | **3/3** | 0 | 0 | Zero syntax errors |
| **Android `:app` JVM compile & unit tests** | `./gradlew :app:compileDebugKotlin :app:testDebugUnitTest --no-daemon` | **PASS** | 0 | 0 | Includes `AdaModelsTest`, `AdaConfigTest`, `ConversationItemTest`, `MeshFrameCodecTest`, `ConnectionStatusBarTest`, `NodeOnboardingHelperTest` |
| **Desktop `:desktopApp` compile & unit tests** | `./gradlew :desktopApp:compileKotlinDesktop :desktopApp:desktopTest -x :desktopApp:buildDesktopAdaCore --no-daemon` | **PASS** | 0 | 0 | Includes `DesktopStage5Test` (DPAPI/Tray/Node Onboarding helpers) |
| **Android release signing fail-closed guard** | `./gradlew :app:assembleRelease --dry-run` without keystore vs `-Pada.allowUnsignedRelease=true` | **PASS** | 0 | 0 | Fails closed without keystore; succeeds only with explicit opt-in or complete release signing config |

---

## 2. CI-Only & Hardware-Dependent Verification Suites

The following checks are automated in GitHub Actions (Linux runners) or require physical devices and are **not** executed on a standalone Windows workstation:

| Suite | Where it runs | What it verifies |
| :--- | :--- | :--- |
| **SQLCipher production test suite (`--features mobile`)** | [`build-android.yml`](../../.github/workflows/build-android.yml), [`release.yml`](../../.github/workflows/release.yml) | Full `ada-core` test suite compiled with vendored OpenSSL + SQLCipher (`bundled-sqlcipher-vendored-openssl`) |
| **Android Instrumentation Matrix (API 31 & API 34)** | [`build-android.yml`](../../.github/workflows/build-android.yml), [`release.yml`](../../.github/workflows/release.yml) | `AppContextSmokeTest` & `MainActivityNavigationTest` on KVM x86_64 emulators with freshly built `libada_core.so` |
| **Blocking `cargo audit`** | [`build-android.yml`](../../.github/workflows/build-android.yml), [`release.yml`](../../.github/workflows/release.yml) | RustSec advisory scan (pinned `cargo-audit 0.23.0`, release gate) |
| **GitHub CodeQL** | [`codeql.yml`](../../.github/workflows/codeql.yml) | Static security analysis for `java-kotlin`, `javascript-typescript`, and `rust` |
| **libFuzzer continuous fuzzing (6 targets)** | [`fuzz.yml`](../../.github/workflows/fuzz.yml) | Linux nightly `cargo-fuzz 0.13.2` on `wire_format_fuzz`, `fuzz_compact_frame`, `fuzz_dpi_morpher`, `fuzz_gossip_envelope`, `fuzz_bridge_manifest`, `fuzz_ratchet` (supports `workflow_dispatch` with `100000000` runs) |
| **Physical Radio / Network Matrix** | Manual bench / field testing | Physical Android 12/14 Wi-Fi → LTE ICE restart, real-world BLE Coded PHY / Wi-Fi Aware range tests |

---

## 3. Coverage Areas (`ada-core`)

* **Cryptography (`crypto/`):** PQXDH (X25519 + ML-KEM-768), independent OS-CSPRNG SPK/PQ-SPK rotation & grace window, SPQR Double Ratchet (in-order, out-of-order, bidirectional, AD-binding, transactional rollback, `MAX_SKIP=256`, `require_pq` downgrade guard), AES-256-GCM, HKDF-SHA256, Ed25519, Safety Numbers v2 (5200 SHA-512 rounds), `ADPV v2` + 3-slot `ADP3` Plausible Deniability, Windows DPAPI (`CryptProtectData`).
* **Pattern Authentication (`pattern_auth.rs`):** 5-color 8×8 canonical encoding, `>= 3` color enforcement, Argon2id key derivation, deterministic verification, signed Contact Card v4 (`ADA-CARD-BUNDLE-v4:`).
* **Group Messaging (`group/`, `network/gossip.rs`):** `SenderKeys v2` (`ADA-SKM-v2:`), Epoch Rollback Protection on member removal, blind `iroh-gossip` topics, signed `GossipEnvelope` replay/freshness checks, Gap-Repair catch-up.
* **Censorship Resistance (`network/dpi.rs`, `bridge/`):** `DpiMorpher v2` / `ada-obfs-v2` (ChaCha20-Poly1305 AEAD, X25519 FS handshake, 60s replay cache, RFC 8446 §5.1 fragmentation up to 4 MiB), WebSocket TLS tunnel, Domain Fronting / Meek, M-of-N threshold signed manifests, strict production manifest lint, fail-closed `ada-bridge-node`, HTTP Mailbox auth & rate limiting.
* **Off-Grid Radio Mesh (`network/mesh_radio.rs`):** `CompactFrame` (14 B), rotating Ed25519-signed `BeaconV2`, bounded anti-DoS caches, multi-hop TTL forwarding, SQLite DTN persistence & ACK deletion.
* **Transport, Calls & FFI (`transport.rs`, `media/`, `ffi.rs`):** Unified `TransportRouter`, Relay-Only default + Trusted Direct P2P revocation, WebRTC call state machine & UDP proxy lifecycle, FFI null-pointer safety & `ada_string_free` zeroization.

---

## 4. How to Reproduce Locally

```bash
# 1. Rust core (SQLite dev mode — runs on Windows/macOS/Linux without OpenSSL build tools)
cargo test --manifest-path ada-core/Cargo.toml --no-default-features --features mobile-dev --lib --tests -j 2
cargo check --manifest-path ada-core/Cargo.toml --no-default-features --features mobile-dev --bins -j 2

# 2. Rust core (production SQLCipher — recommended on Linux / macOS)
cargo test --manifest-path ada-core/Cargo.toml --no-default-features --features mobile --lib --tests

# 3. Cloudflare Workers
cd cf-workers/serverless-bridge-worker && npm install && npm run check && npm test && cd ../..
node --check cf-workers/manifest-worker/index.js
node --check cf-workers/ws-bridge-worker/index.js

# 4. Android & Desktop JVM unit tests
cd android-app
./gradlew :app:testDebugUnitTest :desktopApp:desktopTest -x :desktopApp:buildDesktopAdaCore --no-daemon
```
