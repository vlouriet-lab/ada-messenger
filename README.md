# ADA Messenger

<p align="center">
  <img src="android-app/desktopApp/src/desktopMain/resources/ada_icon.ico" alt="ADA Messenger Logo" width="104" height="104">
</p>

<p align="center">
  <strong>Приватный децентрализованный P2P-мессенджер для Android и Windows.</strong><br>
  Постквантовое E2EE (ML-KEM-768 + SPQR), AEAD-обход цензуры, автономный радио-меш и полная независимость от инфраструктуры автора.
</p>

<p align="center">
  <em>Private decentralized P2P messenger for Android &amp; Windows — post-quantum E2EE, AEAD anti-censorship camouflage, off-grid radio mesh, and zero dependency on author-operated servers.</em>
</p>

<p align="center">
  <a href="https://github.com/vlouriet-lab/ada-messenger/releases/latest"><img src="https://img.shields.io/github/v/release/vlouriet-lab/ada-messenger?label=Latest&color=215ED4&style=flat-square" alt="Latest Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-AGPL--3.0-157A6E.svg?style=flat-square" alt="License: AGPL-3.0"></a>
  <img src="https://img.shields.io/badge/Post--Quantum-ML--KEM--768-336CC2.svg?style=flat-square" alt="ML-KEM-768">
  <img src="https://img.shields.io/badge/Transport-Iroh_QUIC_+_Gossip-4D6282.svg?style=flat-square" alt="Iroh QUIC">
  <img src="https://img.shields.io/badge/Off--Grid-BLE_+_Wi--Fi_Aware_+_LAN-248277.svg?style=flat-square" alt="Off-Grid Mesh">
  <img src="https://img.shields.io/badge/Android-8.0+-3DDC84.svg?style=flat-square&logo=android&logoColor=white" alt="Android 8+">
  <img src="https://img.shields.io/badge/Windows-10_%2F_11-0078D4.svg?style=flat-square&logo=windows&logoColor=white" alt="Windows 10/11">
</p>

---

## Зачем нужен ADA Messenger

Большинство «защищённых» мессенджеров по-прежнему привязаны к номеру телефона, центральным серверам компании, push-уведомлениям Google/Apple и автообновлениям от одного владельца. Если серверы заблокируют или на разработчика окажут давление, вся сеть останавливается.

**ADA Messenger** спроектирован вокруг принципа **Author-Independence (независимости от автора)**:

- **Никаких аккаунтов, телефонов и e-mail:** личность рождается локально из графического ключа 8×8 (16 кубиков, 5 цветов).
- **Ноль инфраструктуры автора:** нет авторских push-серверов (FCM/APNs), нет авторских Cloudflare-аккаунтов, нет встроенного self-updater и нет телеметрии (Firebase, Crashlytics, Sentry). Сеть пользователей продолжает работать даже при полной потере доступа к аккаунтам автора.
- **Свои и комьюнити-узлы за минуту:** любой человек или команда могут поднять собственный мост, DERP/TURN-реле, Cloudflare Worker или кворумный (M-of-N) манифест через [Community Operator Kit](operator-kit/README.md) и подключить их по QR или ссылке во встроенном мастере настройки узлов.
- **Воспроизводимые сборки:** каждый релиз публикуется с `SHA256SUMS.txt` и открытой инструкцией сборки с нуля из любого зеркала Git ([docs/BUILDING.md](docs/BUILDING.md#5-reproducible-builds--author-independent-verification)).

---

## Скачать и установить

Готовые сборки доступны на странице [**Releases**](https://github.com/vlouriet-lab/ada-messenger/releases/latest):

| Платформа | Файл | Примечание |
| :--- | :--- | :--- |
| **Android (рекомендуется)** | `ada-messenger-v*-arm64.apk` | Современные смартфоны Android 8.0+ (`arm64-v8a`) |
| **Android (универсальный)** | `ada-messenger-v*.apk` | `arm64-v8a` + `armeabi-v7a` + `x86_64` |
| **Windows 10 / 11** | `ADA-Messenger-Setup-v*.exe` | Установщик Desktop-клиента (включает `ada_core.dll` с SQLCipher) |
| **Контрольные суммы** | `SHA256SUMS.txt` | Проверка целостности: `sha256sum -c SHA256SUMS.txt` |

Подробная инструкция по установке и первому запуску — в [docs/INSTALL.md](docs/INSTALL.md).

---

## Что нового в v0.6.0

- **Обновлённый единый интерфейс (Android + Windows Desktop):** спокойная дизайн-система **Graphite + Deep Sapphire** (тёмная и светлая темы), чистые тональные поверхности без визуального шума, статичная геометрическая сетка только на экранах входа, обновлённые списки чатов, пузыри сообщений, капсульный композер, 5 гармоничных минеральных цветов доски паттерна и единые аватары.
- **Полный цикл усиления криптографии и хранилища:** независимые pre-keys в зашифрованном `keys.db`, защита от даунгрейда на классический X3DH (`require_pq`), `ADA-CARD-BUNDLE-v4`, Associated Data привязка X3DH/Ratchet, `Sender Keys v2` с защитой от отката эпохи и докачкой пропущенных сообщений.
- **Усиленный PIN-контейнер (`ADPV v2` + `ADP3`):** адаптивный Argon2id, минимум 6 символов и защита от тривиальных PIN, 3 неразличимых слота правдоподобного отрицания (Real / Clean / Kill) с constant-time проверкой, защита якоря через Android Keystore и **Windows DPAPI**.
- **Новый обход цензуры (`DpiMorpher v2` / `ada-obfs-v2`):** аутентифицированное шифрование ChaCha20-Poly1305 AEAD, Forward Secrecy (X25519 поверх PSK), анти-пробинг с окном свежести 60с и строгая фрагментация TLS 1.3 записей по RFC 8446.
- **Anti-Deanon IP Shield:** Relay-Only по умолчанию для Iroh и WebRTC; прямое P2P-соединение включается только осознанно и исключительно для верифицированных контактов.
- **Off-Grid Radio Mesh:** выделенный Foreground Service на Android, BLE Coded PHY + L2CAP CoC, Wi-Fi Aware (NAN), подписанные ротируемые маяки `BeaconV2` без утечки `PeerId` и персистентная DTN-очередь доставки в SQLite.
- **Author-Independence & Community Operator Kit:** мастер подключения собственных мостов/реле/бандлов (`ada://node-bundle/...`) по QR и ссылке в Android и Desktop, M-of-N кворумные манифесты и готовый [operator-kit/](operator-kit/README.md).

---

## Ключевые возможности

### 1. Постквантовая криптография (`ada-core` на Rust)
- **PQXDH (X25519 + NIST FIPS 203 ML-KEM-768)** с независимыми pre-keys, хранящимися в зашифрованном `keys.db` и регулярно ротируемыми.
- **SPQR Hybrid Double Ratchet:** постквантовая ротация при смене направления переписки, транзакционный откат при невалидных пакетах, защита от DoS по пропущенным ключам (`MAX_SKIP = 256`, общий лимит `1024`).
- **Верификация контактов:** 60-значные Safety Numbers v2 (5200 раундов SHA-512), QR-сверка, обнаружение смены ключей (`ContactKeyChanged`) и подписанные карточки v4 (`ADA-CARD-BUNDLE-v4:`).
- Формальная спецификация протокола: [docs/audits/CRYPTO_SPEC.md](docs/audits/CRYPTO_SPEC.md).

### 2. Аутентификация и правдоподобное отрицание
- **5-цветный графический ключ (8×8, 16 кубиков):** теоретическая энтропия до $7.45 \times 10^{25}$ ($\approx 85.9$ бит), обязательный минимум **3 разных цвета** и встроенный генератор случайных узоров на `OsRng`.
- **Zero-Secret-At-Rest:** в режиме «только паттерн» мастер-ключ не сохраняется на диск, а при закрытии обнуляется (`zeroize`).
- **ADPV v2 / ADP3 PIN:** опциональный быстрый вход с 3 неразличимыми слотами (основной профиль / чистый decoy-профиль / экстренное уничтожение данных). Подробная модель угроз: [AUTHENTICATION_AND_STORAGE_THREAT_MODEL.md](docs/architecture/AUTHENTICATION_AND_STORAGE_THREAT_MODEL.md).

### 3. Обход блокировок, защита IP и групповые чаты
- **Транспорт:** Iroh QUIC + масштабируемый `iroh-gossip` (HyParView + PlumTree) со слепыми топиками `BLAKE3(group_id || "ada-gossip-topic-v1")` и `Sender Keys v2`.
- **Anti-DPI:** `DpiMorpher v2` (`ada-obfs-v2` AEAD + Forward Secrecy), `wss://` WebSocket-TLS, HTTP Mailbox (store-and-forward), опциональные Domain Fronting / Meek и пользовательские Cloudflare Workers.
- **Звонки и приватность IP:** WebRTC 1:1 (Android + Windows) и групповые звонки (до 6 участников) с Relay-Only режимом по умолчанию; для скрытия IP от провайдера и реле используйте системный VPN / Tor ([operator-kit/EXTERNAL_TUNNELS_GUIDE.md](operator-kit/EXTERNAL_TUNNELS_GUIDE.md)).

### 4. Автономная связь (Off-Grid Radio Mesh & LAN P2P)
- **Android:** BLE Coded PHY (S=8) + L2CAP CoC, Wi-Fi Aware (NAN), компактный 14-байтный фрейм (`CompactFrame`), приватные маяки `BeaconV2` и персистентная DTN-очередь доставки.
- **Windows Desktop:** локальный LAN P2P через UDP Multicast (`239.255.42.99:45824`) без выхода в интернет.

---

## Архитектура

```text
┌────────────────────────────────────────────────────────────────────────┐
│                   ADA Client UI (Kotlin / Compose)                     │
│      Android (Jetpack Compose)     │    Windows Desktop (Compose KMP)  │
│  • Graphite + Deep Sapphire UI     │  • 3-Panel Workspace + System Tray│
│  • Node Wizard • BLE / Wi-Fi Aware │  • Windows DPAPI • WinRT Toast    │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ JNI / C ABI (ffi.rs)
┌───────────────────────────────────▼────────────────────────────────────┐
│                    ada-core (Rust Security Engine)                     │
│  • PQXDH (X25519 + ML-KEM-768) + SPQR • 5-Color Pattern + ADPV v2/ADP3│
│  • Ed25519 + Card v4 + Safety Num v2  • SQLCipher + XChaCha20 Ratchet │
│  • iroh-gossip (HyParView + PlumTree) • Anti-Deanon IP Shield         │
│  • DpiMorpher v2 / ada-obfs-v2 (AEAD) • M-of-N Signed Bridge Manifests│
│  • Off-Grid Radio Mesh (BeaconV2+DTN) • Self-Hosted Bridge & Mailbox  │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │
       ┌────────────────────────────┼────────────────────────────┐
       ▼                            ▼                            ▼
  [ Iroh QUIC ]            [ Community Bridges ]       [ Off-Grid / LAN ]
Relay-Only by default      Self-Hosted WS-TLS /        BLE Coded PHY + L2CAP,
Custom DERP or n0          DpiMorpher v2 / CF Worker   Wi-Fi Aware NAN, LAN UDP
```

---

## Сравнение характеристик

| Характеристика | ADA Messenger | Signal | Telegram | Briar |
| :--- | :---: | :---: | :---: | :---: |
| **Без номера телефона** | **Да (графический ключ)** | Нет | Нет | Да |
| **Постквантовое E2EE** | **ML-KEM-768 (PQXDH + SPQR)** | PQXDH (ML-KEM-1024) | Нет | Нет |
| **Независимость от серверов автора** | **Да (Operator Kit, свои узлы)** | Нет | Нет | Да (Tor) |
| **Работа без интернета (Off-grid)** | **BLE Coded PHY / Wi-Fi Aware / LAN** | Нет | Нет | Bluetooth / Wi-Fi |
| **Скрытие IP от собеседника** | **Да (Relay-Only по умолч.)** | Да | Да | Да (Tor) |
| **Маскировка трафика (Anti-DPI)** | **DpiMorpher v2 (AEAD + FS) + WS-TLS** | Ограниченно | MTProto Proxy | Tor obfs4 |
| **Plausible Deniability / Kill PIN** | **Да (`ADP3` + Clean/Kill PIN)** | Нет | Нет | Panic Button |
| **Телеметрия и self-updater** | **Нет (намеренно)** | Да | Да | Нет |
| **Внешний независимый аудит** | ⚠️ **Не проводился (Spec готова)** | Да | Частично | Да (Cure53) |

---

## Статус тестирования и аудита

> **Важно:** ADA Messenger **не проходил** платный внешний аудит безопасности (Trail of Bits, Cure53, NCC Group и т.д.). Все отчёты в [docs/audits/](docs/audits/README.md) являются внутренней инженерной проверкой. Формальная спецификация для независимых ревьюеров: **[docs/audits/CRYPTO_SPEC.md](docs/audits/CRYPTO_SPEC.md)**.

Автоматические проверки в CI и релизном пайплайне (подробнее в [docs/audits/TEST_RESULTS.md](docs/audits/TEST_RESULTS.md)):
- **Rust (`ada-core`):** 251 тест (unit + integration + hostile-network + 6 детерминированных fuzz-smoke на 60 000 мутаций) в режимах `mobile-dev` и production **SQLCipher (`mobile`)** + блокирующий `cargo audit`.
- **Cloudflare Workers (`cf-workers/`):** 33 автотеста `serverless-bridge-worker` + проверка синтаксиса всех воркеров.
- **Android & Desktop:** JVM unit-тесты (`:app:testDebugUnitTest`, `:desktopApp:desktopTest`), Android instrumentation-тесты на KVM-эмуляторах (Android 12 / 14).
- **Статический анализ и фаззинг:** GitHub CodeQL (Default Setup: `actions`, `javascript-typescript`, `rust`) и 6 таргетов `libFuzzer` ([fuzz.yml](.github/workflows/fuzz.yml)).

---

## Сборка из исходников и Self-Hosting

- **Сборка Android/Windows с нуля и проверка `SHA256SUMS.txt`:** [docs/BUILDING.md](docs/BUILDING.md)
- **Развёртывание собственного моста, DERP/TURN, Cloudflare Worker и M-of-N кворума:** [operator-kit/README.md](operator-kit/README.md)
- **Работа поверх VPN / Tor / WARP:** [operator-kit/EXTERNAL_TUNNELS_GUIDE.md](operator-kit/EXTERNAL_TUNNELS_GUIDE.md)

```bash
# Проверка Rust-ядра локально (SQLite)
cd ada-core && cargo test --no-default-features --features mobile-dev --lib --tests

# Проверка Rust-ядра с production SQLCipher (Linux / macOS)
cd ada-core && cargo test --no-default-features --features mobile --lib --tests
```

---

## Безопасность и лицензия

- **Сообщить об уязвимости:** не публикуйте её в открытых Issues — используйте приватные GitHub Security Advisories и правила из [SECURITY.md](SECURITY.md).
- **Лицензия:** **GNU Affero General Public License v3.0 (AGPL-3.0)** ([LICENSE](LICENSE)).
