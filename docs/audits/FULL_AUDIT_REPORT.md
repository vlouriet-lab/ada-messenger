# ПОЛНЫЙ ВНУТРЕННИЙ АУДИТ ПРОЕКТА ADA MESSENGER

> **Дата ревизии:** Декабрь 2026 (после завершения Этапов 0–6 плана устранения уязвимостей)  
> **Статус:** Внутренний инженерный аудит разработчиков. **Независимый внешний аудит ещё не проводился** — входной пакет готов в [CRYPTO_SPEC.md](CRYPTO_SPEC.md).  
> **Охват:** `ada-core` (Rust), `android-app/app` (Android Kotlin/Compose), `android-app/desktopApp` (Windows Compose Multiplatform), `cf-workers/` (Cloudflare Workers), `.github/workflows/` (CI/CD Supply Chain).

---

## 1. РЕЗЮМЕ ПО ПОДСИСТЕМАМ

| Компонент | Статус | Замечания по итогам Этапов 0–6 |
| :--- | :---: | :--- |
| **Криптография (`ada-core::crypto`)** | ✅ Готово | PQXDH (X25519 + NIST FIPS 203 ML-KEM-768), независимые OS-CSPRNG SPK/PQ-SPK, SPQR Double Ratchet (`MAX_SKIP=256`, глобальный лимит `1024`), AD-привязка, `require_pq`, Safety Numbers v2 (5200 SHA-512), `ADPV v2` + `ADP3` (3-слотовый Plausible Deniability), Windows DPAPI. |
| **Групповое шифрование и Gossip** | ✅ Готово | `SenderKeys v2` (`ADA-SKM-v2:` Ed25519 + Epoch Rollback Protection) + `iroh-gossip` 0.96.0 (слепые топики + подписанные конверты + Gap-Repair). |
| **Сеть, IP Shield и Off-Grid Mesh** | ✅ Готово | `iroh` 0.96.1 QUIC, Relay-Only default + двухступенчатый opt-in Direct P2P (Trusted-Only), пользовательские DERP/TURN, `CompactFrame` + подписанные ротируемые маяки `BeaconV2` + ограниченные anti-DoS кэши + ACK-подтверждаемый SQLite DTN. |
| **Мосты и Anti-DPI** | ✅ Готово | `DpiMorpher v2` / `ada-obfs-v2` (ChaCha20-Poly1305 AEAD + X25519 FS + 60с replay cache + RFC 8446 §5.1 $\le 16\,384$ Б), WS-TLS, HTTP Mailbox, fail-closed `ada-bridge-node`, M-of-N кворумные манифесты. Domain Fronting / Meek остаются canary-маршрутами. |
| **Хранилище (`storage`)** | ✅ Готово | SQLCipher AES-256-CBC (обязателен в release Android и Desktop) + второй слой XChaCha20-Poly1305 для ratchet + `zeroize`. |
| **FFI / JNI** | ✅ Готово | Единый `ada_string_free` (с zeroize; дубликат `ada_free_string` удалён), `catch_unwind` на границах, `panic = "unwind"` в `[profile.release]`. |
| **Звонки / Media** | ✅ 1:1 Ready / Group Beta | 1:1 и mesh-звонки до 6 пиров (Android + Desktop `dev.onvoid.webrtc`), ICE restart, TURN/Relay-Only default (`forceRelay`). Неиспользуемые `opus` и `media/audio.rs` удалены. |
| **Android & Desktop UX** | ✅ Готово | 4 языка (EN/RU/ES/FR), Safety Numbers v2, `ContactKeyChanged`, Node Onboarding Wizard (Android + Desktop), Windows System Tray / WinRT Toast / DnD / DPAPI. |
| **CI/CD & Supply Chain** | ✅ Готово | SHA-pinned Actions, version-pinned CLI, SQLCipher (`--features mobile`) + `cf-workers` + Android API 31/34 instrumentation + блокирующий `cargo audit` гейты, fail-closed подпись APK, `SHA256SUMS.txt`, CodeQL, 6 таргетов `libFuzzer`. |
| **Гигиена кодовой базы** | ✅ Очищено | Удалены мёртвые/сломанные модули и зависимости: `opus`, `image`, `media/audio.rs`, `messaging/router.rs`, `network/sync.rs`, `network/iroh_fallback.rs`, `mesh_handoff.rs`, `bridge/steg.rs`, `metrics.rs`, `src/integration.rs`, `publish-release.yml`, 3 лишних `.so` в `jniLibs/x86_64/`. |

---

## 2. ЗАКРЫТЫЕ КРИТИЧЕСКИЕ И СРЕДНИЕ ЗАМЕЧАНИЯ (ЭТАПЫ 0–6)

### Криптография и протокол
* **Pre-key Forward Secrecy:** X25519 SPK и ML-KEM-768 PQ-SPK переведены с детерминированной деривации на независимую генерацию из `OsRng` с шифрованным хранением в `keys.db` и окном ротации.
* **Card v4 & X3DH AD-binding:** каноническая подпись `ADA-CARD-BUNDLE-v4:` закрыла подмену `ik_public` и удаление `pq_spk_public`; `ADA-X3DH-AD-v1:` и `ADA-DR-AD-v1:` привязали идентификаторы сторон в AEAD; `require_pq` блокирует downgrade на классический X3DH.
* **DpiMorpher v2 / `ada-obfs-v2`:** уязвимое XOR-маскирование v1 и ограничение `u16` (64 KiB) заменены на ChaCha20-Poly1305 AEAD с эфемерным X25519 FS handshake и строгими TLS 1.3 записями $\le 16\,384$ Б.
* **PIN Vault v2 (`ADPV v2` + `ADP3`):** legacy PBKDF2 и 4-значный PIN заменены на адаптивный Argon2id (64–256 MiB, min 6 символов, 5 попыток), 3-слотовый Plausible Deniability контейнер (`ADP3`) и защиту якоря через Android Keystore / Windows DPAPI (`CryptProtectData`).
* **Sender Keys v2 & Radio Mesh:** добавлена защита от отката эпохи (`Epoch Rollback Protection`), докачка Gap-Repair, подписанные ротируемые маяки `BeaconV2` (без утечки `PeerId` в открытый эфир) и ограниченные anti-DoS кэши.

### Мосты, воркеры и CI/CD
* **Fail-closed серверы:** удалён хардкод-ключ `[0x01; 32]` из `ada-bridge-node`, запрещены небезопасные манифесты (`insecure=true`, `http://`, `tcp`) в `sign_manifest`, включена строгая проверка подписи и nonce-replay кэш в `cf-workers`.
* **Supply Chain:** устранены `sed`-интерполяции секретов, тихий fallback `release` APK на debug keystore, `contents: write` на PR-джобах и `continue-on-error: true` на `cargo audit`.
* **Author-Independence:** удалены все упоминания Firebase Crashlytics, централизованных push-шлюзов автора и встроенного self-updater; добавлены M-of-N кворумные манифесты, Node Onboarding Wizard и [Community Operator Kit](../../operator-kit/README.md).

### Ранее закрытые Android-замечания (серии M и A)
* ✅ M-1 (200+ строк, 4 языка EN/RU/ES/FR), M-2 (стабильные лямбды LazyColumn), M-5 (`CallState` enum), M-6 (ICE restart).
* ✅ A-1..A-7 (логирование ошибок рингтона, санитизация имён файлов против `../`, монотонный `elapsedRealtime` в lockout, `zeroPatternCells`, `DisposableEffect` для `MediaRecorderHelper`, ProGuard-правила криптографии, протокольные реакции).

---

## 3. ТЕСТОВОЕ ПОКРЫТИЕ (АКТУАЛЬНОЕ)

Единый источник актуальных цифр и команд воспроизведения — **[TEST_RESULTS.md](TEST_RESULTS.md)**:
* **Rust (`ada-core`, `--features mobile-dev`):** **251 passed · 0 failed · 2 ignored** (`225` unit + `6` `fuzz_smoke.rs` на 60 000 мутаций + `20` integration/hostile-network).
* **Cloudflare Workers (`cf-workers/serverless-bridge-worker`):** **33 passed · 0 failed** + синтаксическая проверка `manifest-worker` и `ws-bridge-worker`.
* **Android & Desktop:** JVM unit-тесты (`:app:testDebugUnitTest`, `:desktopApp:desktopTest`), CI KVM-эмуляторы Android API 31 и API 34 (`:app:connectedDebugAndroidTest`), CI SQLCipher (`--features mobile`).
* **Фаззинг и статанализ:** 6 таргетов `libFuzzer` ([fuzz.yml](../../.github/workflows/fuzz.yml)) + CodeQL ([codeql.yml](../../.github/workflows/codeql.yml)).

---

## 4. ЧТО ОСТАЁТСЯ ВНЕ ЛОКАЛЬНОГО КОНТУРА (ДО PRODUCTION / POST-1.0)

1. ⚠️ **Независимый внешний аудит безопасности:** проект готов к передаче внешним аудиторам ([CRYPTO_SPEC.md](CRYPTO_SPEC.md)), но сам аудит не проводился.
2. ⚠️ **Длительный libFuzzer-прогон (100M+ итераций на таргет):** выполняется в Linux CI через `workflow_dispatch` в [`.github/workflows/fuzz.yml`](../../.github/workflows/fuzz.yml) (на Windows локально пройдено 60 000 мутаций через `fuzz_smoke.rs`).
3. ⚠️ **Полевые стендовые испытания на физических устройствах:** матрица Android 12/14 (Wi-Fi → LTE ICE restart, реальная дальность BLE Coded PHY / Wi-Fi Aware, canary-валидация `domain_fronting`/`meek`).
4. ⚠️ **Групповые видеозвонки > 6 человек:** сознательное продуктовое ограничение P2P Full-Mesh (`MAX_GROUP_CALL_PARTICIPANTS = 6`); для больших конференций потребуется опциональный комьюнити-SFU.
