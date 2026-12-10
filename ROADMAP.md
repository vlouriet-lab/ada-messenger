# ADA Messenger — Дорожная карта и статус реализации

> Обновлено: Декабрь 2026 (после закрытия Этапов 0–7 плана безопасности и независимости от инфраструктуры автора)

---

## Актуальная архитектура

**ADA** — децентрализованный защищённый мессенджер с постквантовым сквозным шифрованием, цензуроустойчивостью и полной независимостью от инфраструктуры автора (`Author-Independence`).

```
android-app/
  app/              — Android-клиент (Kotlin / Jetpack Compose, BLE Coded PHY, Wi-Fi Aware, Keystore)
  desktopApp/       — Windows Desktop (Compose Multiplatform, DPAPI, System Tray, WinRT Toast, WebRTC)
ada-core/           — Общее Rust-ядро (staticlib / cdylib / rlib + 5 CLI-бинарей)
  src/
    crypto/         — PQXDH (X25519 + ML-KEM-768), SPQR Ratchet, AES-256-GCM, ADPV v2/ADP3, DPAPI, Safety Numbers v2
    messaging/      — SessionManager (AD-binding, replay protection), MessageStore (SQLCipher + FTS5)
    group/          — GroupManager, Sender Keys v2 (Ed25519 + Epoch rollback protection)
    media/          — WebRTC signaling (`call.rs`) + UDP proxy (`webrtc_proxy.rs`)
    transfer.rs     — Зашифрованная потоковая передача файлов (AES-GCM + BLAKE3)
    bridge/         — Self-hosted bridge server, `ada-obfs-v2`, WS-TLS, Domain Fronting, Meek, Mailbox, M-of-N Manifests
    network/        — `iroh` 0.96.1 QUIC, `iroh-gossip` 0.96.0 (HyParView+PlumTree), `mesh_radio` (BeaconV2+DTN), `DpiMorpher v2`
    storage/        — SQLCipher (AES-256-CBC) + второй слой XChaCha20-Poly1305 для ratchet
    ffi.rs / jni.rs — Единый C ABI (`ada_string_free` с zeroize) и JNI-биндинги
    api.rs          — Высокоуровневый фасад (`ADACore`, `ADAEvent`)
cf-workers/         — Serverless-воркеры для деплоя на собственный аккаунт Cloudflare
operator-kit/       — Community Self-Hosting Kit (Docker Compose, DERP/TURN, CF deploy, M-of-N кворум)
```

**Крипто-стек:** Ed25519 · X25519 · NIST FIPS 203 ML-KEM-768 · PQXDH + SPQR Double Ratchet · AES-256-GCM · ChaCha20-Poly1305 / XChaCha20-Poly1305 · Argon2id · HKDF-SHA256 · BLAKE3 · SHA-512 (Safety Numbers v2).  
**Сеть:** `iroh` 0.96.1 (QUIC + Relay-Only default + custom DERP / n0) · `iroh-gossip` 0.96.0 (HyParView + PlumTree + Gap-Repair) · Off-Grid Radio Mesh (BLE Coded PHY / Wi-Fi Aware / LAN Multicast).  
**Протокол:** см. формальную спецификацию [docs/audits/CRYPTO_SPEC.md](docs/audits/CRYPTO_SPEC.md).

---

## Завершённые этапы разработки (Исторический прогресс)

| Фаза | Область | Итоговый статус | Ключевые компоненты |
|------|---------|-----------------|---------------------|
| **0** | Фундамент ядра и хранилища | ✅ Завершена | `ada-core`, `ADAError`, `Identity`, SQLCipher/SQLite с миграциями V1+ и FTS5 |
| **1** | Криптографический фундамент | ✅ Завершена | X3DH → PQXDH (ML-KEM-768), Double Ratchet → SPQR (`MAX_SKIP = 256`, глобальный лимит `1024`), независимые OS-CSPRNG SPK/PQ-SPK, `zeroize` |
| **2 / 2b** | Сетевой уровень (`iroh-only`) | ✅ Завершена | Полный отказ от `libp2p`; `iroh` 0.96.1 QUIC + custom/n0 DERP + `iroh-gossip` 0.96.0 + Anti-Deanon IP Shield |
| **3** | Слой сообщений | ✅ Завершена | `SessionManager` (AD-привязка, replay protection), `MessageStore` (SQLCipher, пагинация, FTS5); устаревший мёртвый `messaging/router.rs` удалён |
| **4** | Групповые чаты | ✅ Завершена | `SenderKeys v2` (`ADA-SKM-v2:` подпись + Epoch Rollback Protection) + `iroh-gossip` + Gap-Repair |
| **5** | Звонки (WebRTC) | ✅ Завершена | 1:1 аудио/видео на Android и Desktop (`dev.onvoid.webrtc`), групповые P2P-звонки (жёсткий лимит 6 участников), ICE restart, TURN/Relay-Only default; неиспользуемый крейт `opus` и `media/audio.rs` удалены |
| **6** | Передача файлов | ✅ Завершена | Потоковая передача с диска, чанки с AES-GCM, проверка BLAKE3, докачка пропущенных чанков, санитизация имён файлов |
| **7** | Обход цензуры и мосты | ✅ Завершена | `DpiMorpher v2` (`ada-obfs-v2` AEAD + X25519 FS), WS-TLS, HTTP Mailbox, Domain Fronting/Meek (canary), M-of-N подписанные манифесты |
| **8** | Клиенты (Android & Desktop) | ✅ Завершена | Android Jetpack Compose (4 языка EN/RU/ES/FR, Node Onboarding Wizard, Safety Numbers v2) + Windows Compose Multiplatform (DPAPI, Tray, WinRT Toast, DnD, Node Wizard) |
| **A / C** | Аутентификация и защита устройства | ✅ Завершена | 5-цветный паттерн (8×8, 16 кубиков, $\approx 85.9$ бит, $\ge 3$ цветов) + `ADPV v2` (адаптивный Argon2id, min 6 символов, 5 попыток) + 3-слотовый `ADP3` (Plausible Deniability: Real/Clean/Kill) + Android Keystore / Windows DPAPI |
| **B** | Перенос аккаунта | ✅ Заменена | Устаревший `mesh_handoff.rs` (с незащищённым `session_id`) удалён; используется шифрованный экспорт/импорт снапшота и QR-карточки v4 |
| **9** | Тестирование и фаззинг | ✅ Завершена | 251 тест Rust (`225` unit + `6` `fuzz_smoke` на 60 000 мутаций + `20` integration), 33 теста `cf-workers`, JVM + CI Android API 31/34 instrumentation, 6 таргетов `libFuzzer` |
| **10** | Production Hardening & Supply Chain | ✅ Завершена | `panic = "unwind"` (безопасность FFI/JNI), SHA-pinned GitHub Actions, SQLCipher CI-гейт, блокирующий `cargo audit`, CodeQL, fail-closed подпись APK, `SHA256SUMS.txt`, воспроизводимые сборки, удаление мёртвого кода (`opus`, `image`, `metrics.rs`, `sync.rs`, `steg.rs`, `iroh_fallback.rs`) |

---

## Этапы безопасности и независимости (Remediation Plan 0–7)

* ✅ **Этап 0 (P0):** Fail-closed аутентификация мостов/воркеров, исправление уязвимостей PQXDH/X3DH/SenderKeys/SPK, защита от downgrade и replay.
* ✅ **Этап 1 (P0):** `DpiMorpher v2` (ChaCha20-Poly1305 AEAD + X25519 FS + RFC 8446 §5.1), унификация `ada-obfs-v2`, fail-closed `ada-bridge-node`, блокировка небезопасных манифестов.
* ✅ **Этап 2 (P1):** `ADPV v2` + `ADP3` (3-слотовый Plausible Deniability), Windows DPAPI, FFI `catch_unwind` + `panic = "unwind"`, строгий SQLCipher в релизах Desktop.
* ✅ **Этап 3 (P1):** Подписанные ротируемые маяки `BeaconV2`, ограничение кэшей anti-DoS, персистентный SQLite DTN с удалением по ACK, Android Foreground Service для радио-меша, SenderKeys Epoch Rollback + Gossip Gap-Repair.
* ✅ **Этап 4 (P1):** M-of-N кворумные манифесты мостов, пользовательские DERP/TURN без зависимости от автора, двухступенчатый opt-in Direct P2P только для верифицированных контактов, WebRTC TURN/Relay-Only default, `SafetyNumber v2` (5200 раундов SHA-512), единый `TransportRouter`.
* ✅ **Этап 5 (P1/P2):** Desktop System Tray / WinRT Toast / Drag-and-Drop / WebRTC video & WASAPI + **мастер добавления собственных узлов (Node Onboarding Wizard)** в Android и Desktop (bridge lines, custom DERP/TURN, community manifests & M-of-N anchors, внешние туннели VPN/Tor/WARP).
* ✅ **Этап 6 (P2):** Удаление `opus`, `image` и 8 мёртвых модулей; SHA-pinned CI/CD, SQLCipher & instrumentation гейты, CodeQL, `SHA256SUMS.txt`, 6 `libFuzzer` таргетов + `fuzz_smoke.rs`.
* ✅ **Этап 7 (P3):** Синхронизация всей документации, формальная криптоспецификация [docs/audits/CRYPTO_SPEC.md](docs/audits/CRYPTO_SPEC.md) и [Community Operator Kit](operator-kit/README.md).

---

## Долгосрочное развитие (Post-1.0: Мультиплатформенная экспансия и внешний аудит)

Все будущие направления развиваются на базе единого открытого Rust-ядра `ada-core` и принципа `Author-Independence`:

1. **Независимый внешний криптографический аудит:**
   * Входной пакет готов ([docs/audits/CRYPTO_SPEC.md](docs/audits/CRYPTO_SPEC.md), 6 таргетов `libFuzzer`, воспроизводимые сборки).
   * Цель — публичный аудит `ada-core` независимой лабораторией (например, Cure53 / Trail of Bits / Quarkslab / Radically Open Security).
2. **Linux Desktop (AppImage / Flatpak / `.deb`):**
   * `android-app/desktopApp` уже написан на **Compose Multiplatform (JVM)**, а `ada-core` компилируется в `libada_core.so` под `x86_64-unknown-linux-gnu` и `aarch64-unknown-linux-gnu`.
   * Задачи: защита `protocol_anchor` через **Freedesktop Secret Service (`libsecret` / KWallet)**, интеграция `libnotify` и AppIndicator tray, детерминированная упаковка AppImage/Flatpak без сторонних auto-updater'ов.
3. **macOS Desktop (`.dmg`, Apple Silicon + Intel):**
   * Использование того же `desktopApp` с `libada_core.dylib`.
   * Задачи: хранение `protocol_anchor` в **macOS Keychain (Secure Enclave)**, нативный статус-бар и системные уведомления, воспроизводимый билд.
4. **iOS клиент (SwiftUI + `ada-core` C FFI):**
   * `ada-core` уже собирается как `staticlib` и генерирует C-заголовок `ada_core.h` через `cbindgen` (`ada_string_free` с zeroize).
   * Задачи: Swift-обёртка над C ABI, хранение `protocol_anchor` в **iOS Keychain / Secure Enclave**, WebRTC через `GoogleWebRTC` / `WebRTC.xcframework`, CoreBluetooth L2CAP CoC / Apple Multipeer / AWDL для Off-Grid Mesh, публикация исходников для независимой сборки (без зависимости от центрального APNs-сервера автора).
5. **Полевые испытания и расширение радио-меша:**
   * Замеры дальности BLE Coded PHY (S=8) и Wi-Fi Aware (NAN) в городской застройке и на открытой местности на матрице устройств Android 12–15.
   * Нативный Windows C++/WinRT драйвер для BLE Extended Advertising и Wi-Fi Direct Services (WFDS) в дополнение к работающему LAN Multicast.
   * Прогон 100M+ итераций `libFuzzer` в Linux CI ([.github/workflows/fuzz.yml](.github/workflows/fuzz.yml)).
