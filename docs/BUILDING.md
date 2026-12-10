# Building ADA Messenger from source

ADA Messenger has two build targets that share one Rust core (`ada-core`):
the **Android app** (`:app`) and the **Windows desktop app** (`:desktopApp`).

## 1. Prerequisites

| Tool | Version | Used for |
|------|---------|----------|
| [Rust](https://rustup.rs/) | stable | `ada-core` (native library) |
| JDK | 17 | Gradle / Kotlin |
| Android SDK | API 34+ | Android app |
| Android NDK | r26b | Cross‑compiling `ada-core` for Android |
| [`cargo-ndk`](https://github.com/bbqsrc/cargo-ndk) | latest | Android `.so` builds |
| [NSIS](https://nsis.sourceforge.io/) | 3.x | Windows installer packaging |

Then create your local config:
```bash
cp android-app/local.properties.example android-app/local.properties
# edit local.properties: set sdk.dir and (optionally) signing credentials
```

## 2. Android (APK)

The Android Gradle build invokes the Rust build for the required ABIs.

```bash
cd android-app

# Debug build
./gradlew :app:assembleDebug

# Quasi-release build (release-optimized, locally signed)
./gradlew :app:assembleQuasiRelease
```

Output APKs land in `android-app/app/build/outputs/apk/`.

If you build the native core manually:
```bash
cd ada-core
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 \
  build --features mobile --release
```

## 3. Windows (installer)

The helper script builds `ada_core.dll`, the Compose Desktop distributable, and
the NSIS installer in one step:

```powershell
# Full build, unsigned (no code-signing certificate required)
./build-installer-windows.ps1 -SkipSigning

# Reuse already-built DLL / distributable:
./build-installer-windows.ps1 -SkipCargoBuild -SkipGradleBuild -SkipSigning
```

The installer `.exe` is written to `releases/`.

To run the desktop app without packaging:
```bash
cd android-app
./gradlew :desktopApp:run
```

## 4. Testing the core

```bash
cd ada-core
# Fast local SQLite suite (desktop/dev):
cargo test --no-default-features --features mobile-dev --lib --tests

# Production SQLCipher suite (vendored OpenSSL, Linux / macOS / Windows with Perl):
cargo test --no-default-features --features mobile --lib --tests
```

*(Note: the unused `opus` / `audiopus_sys` dependency and its CMake/vcpkg workarounds have been removed — `ada-core` builds cleanly with standard Rust + MSVC/NDK without vcpkg or `.cargo/config.toml` overrides.)*

## 5. Reproducible Builds & Author-Independent Verification

ADA Messenger is designed so that **no user has to trust prebuilt binaries or the author's GitHub account**. Anyone can clone the repository from any Git mirror/fork, reproduce release builds from source, and verify `SHA256SUMS.txt`:

- **No built-in self-updater & no external telemetry**: ADA intentionally omits any auto-update channel, Firebase/Crashlytics SDK, or central update server. Upgrades happen solely by installing a verified build or compiling from source.
- **Fail-closed release signing**: `:app:assembleRelease` refuses to fall back to the Android debug keystore. Either provide your own keystore credentials in `android-app/local.properties` or pass `-Pada.allowUnsignedRelease=true` for an unsigned reproducible verification build.
- **Deterministic build flags**:
  ```bash
  export SOURCE_DATE_EPOCH="$(git log -1 --pretty=%ct)"
  export RUSTFLAGS="--remap-path-prefix=$PWD=/ada-src"
  ```
  Gradle subprojects enforce `isPreserveFileTimestamps = false` and `isReproducibleFileOrder = true` on all archive tasks (`android-app/build.gradle.kts`).
- **Verifying release checksums**:
  ```bash
  sha256sum -c SHA256SUMS.txt
  ```
  On Windows PowerShell:
  ```powershell
  Get-FileHash .\ADA-Messenger-Setup-<tag>.exe -Algorithm SHA256
  ```

### Clean from-scratch Android release build (Linux)
```bash
export SOURCE_DATE_EPOCH="$(git log -1 --pretty=%ct)"
export RUSTFLAGS="--remap-path-prefix=$PWD=/ada-src"

# 1. Build Rust core with SQLCipher (mobile feature)
cargo install cargo-ndk --version 4.1.2 --locked
cd ada-core
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -o ../android-app/app/src/main/jniLibs \
  build --features mobile --release
cd ..

# 2. Assemble release APK (with your own keystore in android-app/local.properties,
#    or add -Pada.allowUnsignedRelease=true for an unsigned verification APK)
cd android-app
./gradlew :app:assembleRelease -Pada.skipNativeBuild=true --no-daemon
```

## 6. Continuous integration

All GitHub Actions workflows pin third-party Actions by full 40-character commit SHA and pin CLI tool versions (`cargo-ndk`, `cargo-audit`, `cargo-fuzz`, `nsis`):
- `.github/workflows/build-android.yml` — Rust core (arm64/armv7/x86_64), SQLCipher (`--features mobile`) + `mobile-dev` tests, Android/Desktop JVM unit tests, Android 12 & 14 emulator instrumentation tests, `cf-workers` tests, blocking `cargo audit`, debug/quasiRelease APK.
- `.github/workflows/build-windows.yml` — Desktop unit tests, Windows installer + `SHA256SUMS.txt` (read-only permissions on PRs).
- `.github/workflows/release.yml` — Gated release pipeline: requires all Rust (including SQLCipher), Android/Desktop, Android instrumentation, `cf-workers`, and blocking `cargo audit` gates to pass before publishing signed APKs, Windows installer, and `SHA256SUMS.txt`.
- `.github/workflows/codeql.yml` — Static security analysis (CodeQL) for Kotlin/Java, JavaScript/TypeScript, and Rust.
- `.github/workflows/fuzz.yml` — Scheduled/manual `cargo-fuzz` (libFuzzer) across all 6 binary/protocol fuzz targets.
