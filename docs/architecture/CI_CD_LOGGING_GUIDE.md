# ADA Messenger — CI/CD & Logging Guide

> Актуализировано: Декабрь 2026 (синхронизировано с Этапом 6: SHA-pinned Actions, SQLCipher & instrumentation гейты, CodeQL, Fuzzing, Reproducible Builds).  
> Точные результаты последних локальных прогонов см. в [docs/audits/TEST_RESULTS.md](../audits/TEST_RESULTS.md).

---

## 🚀 CI/CD GitHub Actions

Все workflow-файлы в `.github/workflows/` следуют принципам **Supply Chain Hardening** и **Reproducible Builds**:
* **Полное закрепление версий (SHA Pinning):** каждый сторонний GitHub Action закреплён по полному 40-символьному commit SHA (`owner/repo@<40-char-sha> # vX`); CLI-инструменты закреплены по точным версиям (`cargo-ndk 4.1.2`, `cargo-audit 0.23.0`, `cargo-fuzz 0.13.2`, `nsis 3.10`).
* **Минимальные права (`least privilege`):** все PR/CI-джобы работают с `permissions: contents: read`; право `contents: write` выдаётся **только** финальной джобе `release.yml::publish` после прохождения всех гейтов.
* **Безопасная работа с секретами:** keystore и `local.properties` пишутся через `printf` из переменных окружения `env:` с `chmod 600` (без `sed` и передачи секретов в аргументах командной строки).
* **Fail-closed подпись APK:** `:app:assembleRelease` падает с ошибкой при отсутствии release keystore и **никогда** молча не подписывает релиз debug-ключом (для воспроизводимой сторонней проверки без ключа требуется явный флаг `-Pada.allowUnsignedRelease=true`).
* **Детерминированные флаги сборки:** `SOURCE_DATE_EPOCH=$(git log -1 --pretty=%ct)`, `RUSTFLAGS="--remap-path-prefix=$PWD=/ada-src"`, Gradle `isPreserveFileTimestamps = false` и `isReproducibleFileOrder = true`.

### Актуальные workflow-файлы

| Workflow | Назначение | Ключевые проверки / артефакты |
| :--- | :--- | :--- |
| [`.github/workflows/build-android.yml`](../../.github/workflows/build-android.yml) | Основной CI (push/PR в `main`/`develop`) | Rust `aarch64`/`armv7`/`x86_64`, тесты Rust (`mobile-dev` + **production SQLCipher `mobile`**), `:app:testDebugUnitTest` + `:desktopApp:desktopTest`, **Android Instrumentation** (KVM эмуляторы API 31 и API 34), `cf-workers` (`npm test` + syntax check), **блокирующий `cargo audit`**, `:app:lintDebug`, Debug/QuasiRelease APK |
| [`.github/workflows/build-windows.yml`](../../.github/workflows/build-windows.yml) | Windows Desktop CI (`contents: read`) | `:desktopApp:desktopTest`, сборка `ada_core.dll` (`--features mobile`) и NSIS-инсталлятора, артефакты `.exe` + `SHA256SUMS.txt` |
| [`.github/workflows/release.yml`](../../.github/workflows/release.yml) | Единый gated-релиз (теги `v*` / `workflow_dispatch`) | **Обязательные гейты перед `publish`:** `test-core` (SQLite + SQLCipher), `test-android-desktop`, `test-android-instrumentation` (API 34), `test-cf-workers`, блокирующий `security-audit` (`cargo audit`). Публикует universal APK, arm64 APK, Windows Setup `.exe` и **`SHA256SUMS.txt`** |
| [`.github/workflows/codeql.yml`](../../.github/workflows/codeql.yml) | Статический анализ безопасности | GitHub CodeQL для `java-kotlin`, `javascript-typescript` и `rust` (push/PR + еженедельный крон) |
| [`.github/workflows/fuzz.yml`](../../.github/workflows/fuzz.yml) | Непрерывный фаззинг (`libFuzzer`) | Linux nightly `cargo-fuzz` по матрице всех 6 таргетов (`wire_format_fuzz`, `fuzz_compact_frame`, `fuzz_dpi_morpher`, `fuzz_gossip_envelope`, `fuzz_bridge_manifest`, `fuzz_ratchet`) с загрузкой crash-артефактов |

> Устаревший нерабочий workflow `publish-release.yml` удалён.

---

## 📝 Tracing-Based Logging — Структурированные локальные логи

В `ada-core` используется структурированное логирование `tracing` (`ada-core/src/logging.rs`) с санитизацией секретов и PII (ключи, паттерны, тексты сообщений и пароли не пишутся в логи).

### Инициализация

В **Android (`MainActivity.kt` / `AdaCore`)**:
```kotlin
AdaCore.initTracing(dataDir, isMobile = true)
```

В **Rust (`ada-node` / `ada-bridge-node`)**:
```rust
use ada_core::logging;
logging::init_tracing("/var/log/ada", false);
```

### Уровни логирования

| Сборка / Среда | Рекомендуемый фильтр | Назначение |
| :--- | :--- | :--- |
| **Release (Android / Desktop)** | `warn` (`ada_core=warn`) | Минимальный след на диске; только предупреждения и ошибки |
| **Debug / локальная отладка** | `RUST_LOG=ada_core=debug,iroh=info` | Диагностика маршрутов (`TransportRouter`, Iroh, bridge, radio mesh) |

```bash
# Отладка на Desktop / Linux:
cd ada-core
RUST_LOG=ada_core=debug,iroh=info cargo run --bin ada-node
```

На Android логи пишутся локально в каталог приложения (`filesDir/ada.log`) с ротацией.

---

## 🔒 Политика конфиденциальности логов (Zero-Telemetry / Author-Independence)

1. **Логи хранятся строго локально** (`ada-core/src/logging.rs`, без записи открытых текстов сообщений и секретов).
2. **Полный запрет внешней телеметрии:** в ADA **запрещено** подключать Firebase Crashlytics, Sentry, Datadog, Google Analytics или любой централизованный сборщик логов/крашей. Клиент никогда не отправляет диагностику автору или третьим лицам.
3. **Ручной экспорт по решению пользователя:** если пользователь хочет отладить сеть или передать диагностику доверенному оператору своего моста, он сам формирует снимок (`AdaCore.getLogsSnapshot()`) через настройки.
4. **Без встроенного self-updater:** обновления проверяются пользователем по `SHA256SUMS.txt` или собираются из исходников ([docs/BUILDING.md](../BUILDING.md)).

---

## 📊 Трассировка маршрутов доставки (`TransportRouter`)

В `ada-core/src/transport.rs` и `ada-core/src/api.rs` логирование отслеживает детерминированную лестницу доставки:
1. **Local / Off-Grid Radio Mesh** (BLE Coded PHY / Wi-Fi Aware / LAN Multicast — если пир в радиозоне).
2. **Iroh Live QUIC / DERP Relay** (Relay-Only по умолчанию; Direct P2P только при явном opt-in и верификации контакта).
3. **Bridge Live Delivery** (WebSocket over TLS `wss://` или `ada-obfs-v2` / `DpiMorpher v2` к собственному или комьюнити-мосту).
4. **HTTP Mailbox / Local Offline Queue** (store-and-forward с ретраями и доставкой при возвращении собеседника в сеть).
