# ADA Messenger — Генеральный план готовности (Production Target 1.0 & Author-Independence)

> **Актуализировано:** Декабрь 2026  
> **Статус:** Редакция 3 — **Этапы 0–7 завершены (Zero-Author-Dependency Strategy)**  
> **Основа:** Фактическое состояние `ada-core` (Rust), `android-app/app` (Android), `android-app/desktopApp` (Windows Desktop), `cf-workers/` (Serverless) и `operator-kit/` (Community Self-Hosting Kit).

---

## 1. Актуальная инвентаризация подсистем

| Подсистема | Статус | Реализовано и верифицировано в коде | Оставшееся вне локального CI / Post-1.0 |
| :--- | :---: | :--- | :--- |
| **P2P Криптография (1:1)** | ✅ **100%** | PQXDH (X25519 + NIST FIPS 203 ML-KEM-768), независимые OS-CSPRNG SPK/PQ-SPK, SPQR Double Ratchet с AD-привязкой и `require_pq`, карточки v4 (`ADA-CARD-BUNDLE-v4:`), Safety Numbers v2 (5200 SHA-512). | Независимый внешний аудит ([CRYPTO_SPEC.md](../audits/CRYPTO_SPEC.md)). |
| **Групповые чаты (Scale)** | ✅ **100%** | `SenderKeys v2` (`ADA-SKM-v2:` подпись), **Epoch Rollback Protection** при удалении участника, `iroh-gossip` 0.96.0 (слепые топики + подписанные конверты + анти-повтор), **Gap-Repair** докачка пропущенных сообщений. | Полевые нагрузочные замеры на 100+ реальных устройствах. |
| **Звонки WebRTC (Android & Desktop)** | ✅ **95%** | 1:1 и групповые P2P-звонки (лимит 6 участников), ICE restart, **TURN/Relay-Only по умолчанию** (`forceRelay`), Android `WebRTCBridge.kt` + аудио-роутинг, Desktop `DesktopWebRtcBridge.kt` (`dev.onvoid.webrtc` + Skia video + WASAPI выбор устройств). | Стендовые замеры Wi-Fi → LTE ICE restart на физических Android 12/14. |
| **Off-Grid Radio Mesh (Ядро + Android + Desktop LAN)** | ✅ **95%** | `CompactFrame` (14 Б), подписанные ротируемые маяки **`BeaconV2`** (без утечки `PeerId`), ограниченные кэши anti-DoS, персистентный SQLite DTN с удалением строго после ACK, Android BLE Coded PHY (S=8) + L2CAP CoC + Wi-Fi Aware NAN + выделенный **Foreground Service (`connectedDevice`)**, Desktop UDP Multicast LAN P2P. | Полевые тесты дальности 500–800 м; нативный Windows C++/WinRT BLE драйвер. |
| **Антицензура и Маскировка** | ✅ **100%** | **`DpiMorpher v2` / `ada-obfs-v2`** (ChaCha20-Poly1305 AEAD + X25519 FS handshake + 60с replay cache + RFC 8446 §5.1 $\le 16\,384$ Б + discrete buckets + `TimingProfile`), WS-TLS, HTTP Mailbox, fail-closed `ada-bridge-node`, **M-of-N кворумные подписанные манифесты**. | Полевая валидация canary-транспортов (`domain_fronting`, `meek`); uTLS JA3/JA4 только через внешние туннели. |
| **Аутентификация и Windows Security** | ✅ **100%** | 5-цветный паттерн ($\ge 3$ цветов, 85.9 бит), **`ADPV v2`** (адаптивный Argon2id 64–256 MiB, min 6 символов, 5 попыток), **3-слотовый `ADP3` Plausible Deniability** (Real/Clean/Kill), Android Keystore TEE, **Windows DPAPI (`CryptProtectData`)** с миграцией legacy-якоря, обязательный SQLCipher в релизах Desktop. | Поддержка Linux Secret Service и macOS Keychain (Post-1.0). |
| **Десктопный и мобильный UX** | ✅ **100%** | Windows **System Tray**, **WinRT Toast** с приватным режимом, **Drag-and-Drop** файлов, 3-панельный Workspace, горячие клавиши, встроенный **Node Onboarding Wizard** (Android + Desktop) для подключения собственных мостов/DERP/TURN/манифестов/VPN. | Linux / macOS / iOS клиенты (Post-1.0). |
| **CI/CD, Supply Chain & Фаззинг** | ✅ **100%** | SHA-pinned Actions, version-pinned CLI, SQLCipher (`--features mobile`) + `cf-workers` + Android API 31/34 instrumentation + блокирующий `cargo audit` гейты, fail-closed подпись APK, `SHA256SUMS.txt`, CodeQL, 6 таргетов `libFuzzer` + `fuzz_smoke.rs` (60 000 мутаций). | Прогон 100M+ итераций `libFuzzer` в Linux CI ([fuzz.yml](../../.github/workflows/fuzz.yml)). |
| **Независимая инфраструктура (Community Self-Hosting)** | ✅ **100%** | **[Community Operator Kit](../../operator-kit/README.md)**: Docker Compose (`ada-bridge-node` + `coturn` TURN + `derper`), 1-command деплой собственных `cf-workers`, скрипты M-of-N кворумных манифестов, руководство по VPN/Tor/WARP. | Расширение сети независимых операторов сообщества (без привязки к автору). |

---

## 2. Стратегия Author-Independence (полная независимость от инфраструктуры автора)

> **Ключевой принцип:** ADA Messenger **намеренно не строит централизованную инфраструктуру, принадлежащую автору** (нет авторских VPS-кластеров, нет централизованных push-шлюзов FCM/APNs, нет авторского Cloudflare-аккаунта и нет встроенного self-updater). Если автор окажется недоступен или потеряет доступ к своим учётным записям, мессенджер и вся сеть пользователей продолжают работать.

```mermaid
graph TD
    subgraph Autonomous["Автономный контур (Zero-Infrastructure)"]
        RadioMesh["1. Off-Grid Radio Mesh (BLE Coded PHY, Wi-Fi Aware, LAN Multicast)"]
        DirectP2P["2. Iroh QUIC (Relay-Only default: свой DERP или публичный n0)"]
        IrohGossip["3. iroh-gossip Overlay (HyParView + PlumTree + Gap-Repair)"]
        DpiV2["4. DpiMorpher v2 / ada-obfs-v2 (AEAD + X25519 FS)"]
        WebRtc["5. WebRTC 1:1 & Mesh до 6 пиров (TURN/Relay-Only default)"]
    end

    subgraph CommunityKit["Самостоятельный контур пользователей и НКО (Community Operator Kit)"]
        SelfBridge["Docker Compose: ada-bridge-node + свой DERP + coturn TURN"]
        UserCF["Собственный аккаунт Cloudflare Workers (1-command deploy)"]
        Quorum["M-of-N кворумные подписанные манифесты мостов"]
        ExtTunnels["Внешние туннели: системный VPN / Tor / Cloudflare WARP"]
    end

    Autonomous --> CommunityKit
```

---

## 3. История закрытия шагов плана

1. ✅ **Шаг 1 (Windows DPAPI):** реализован `ada-core/src/crypto/dpapi.rs` (`CryptProtectData` / `CryptUnprotectData`), подключён к `DesktopIdentityStore` с автоматической миграцией открытого якоря.
2. ✅ **Шаг 2 (Windows Tray, WinRT Toast, Drag-and-Drop):** реализованы в `DesktopPlatformSupport.kt`, `Main.kt` и `DesktopWorkspaceScreen.kt`.
3. ✅ **Шаг 3 (Android Foreground Radio Service & BeaconV2):** реализованы подписанные ротируемые маяки `BeaconV2`, ограниченные анти-DoS кэши, ACK-подтверждаемый SQLite DTN и выделенный сервис с `foregroundServiceType="connectedDevice"`.
4. ✅ **Шаг 4 (Group SenderKeys Epoch Rollback + Gossip Gap-Repair):** реализованы в `ada-core/src/group/sender_keys.rs`, `manager.rs` и `network/gossip.rs`.
5. ✅ **Шаг 5 (Фаззинг и формальная криптоспецификация):** созданы 6 таргетов `libFuzzer` + `fuzz.yml` + `tests/fuzz_smoke.rs` (60 000 мутаций) и формальная спецификация [docs/audits/CRYPTO_SPEC.md](../audits/CRYPTO_SPEC.md).
6. ✅ **Шаг 6 (Community Self-Hosting / Operator Kit — замена «инфраструктуры автора»):** создан каталог [`operator-kit/`](../../operator-kit/README.md) (Docker Compose для `ada-bridge-node` + `coturn` + DERP, скрипты деплоя собственных `cf-workers`, генератор M-of-N кворумных ключей/манифестов, чеклист операторов и руководство по внешним туннелям VPN/Tor/WARP) + встроенный мастер настройки узлов в Android и Desktop.

---

## 4. Сводная шкала готовности (Definition of Done 1.0)

* **Rust-ядро (`ada-core`):** 251 тест пройден (`225` unit + `6` `fuzz_smoke` + `20` integration; 0 failed, 2 ignored), 0 мёртвых зависимостей (`opus` и `image` удалены).
* **Cloudflare Workers:** 33 теста пройдены (`serverless-bridge-worker`) + проверка синтаксиса всех воркеров.
* **Android & Desktop:** JVM unit-тесты пройдены, CI-матрица Android API 31/34 instrumentation настроена, fail-closed подпись release APK проверена.
* **Готовность к внешнему аудиту:** входной пакет ([CRYPTO_SPEC.md](../audits/CRYPTO_SPEC.md), [TEST_RESULTS.md](../audits/TEST_RESULTS.md), воспроизводимые сборки) сформирован; внешний аудит остаётся запланированным (Pending).
