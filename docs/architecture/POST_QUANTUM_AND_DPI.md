# Архитектура: Постквантовая криптография (PQ) и защита от DPI (`DpiMorpher v2`)

> **Актуализировано:** Декабрь 2026 (отражает реальную кодовую базу после Этапов 0–6)  
> **Формальная спецификация с байтовыми раскладками:** [docs/audits/CRYPTO_SPEC.md](../audits/CRYPTO_SPEC.md)

---

## 1. Цели и архитектурные принципы

1. **Защита от Harvest-Now-Decrypt-Later (HNDL):** гибридное согласование ключей **X25519 + NIST FIPS 203 ML-KEM-768** (PQXDH) и постквантовый храповик **SPQR**.
2. **Истинная Forward Secrecy pre-keys:** X25519 SPK и ML-KEM-768 PQ-SPK генерируются из `OsRng` независимо от долгосрочного мастер-ключа.
3. **Аутентифицированная маскировка DPI (`DpiMorpher v2` / `ada-obfs-v2`):** полный отказ от устаревшего неаутентифицированного XOR-маскирования v1 в пользу **ChaCha20-Poly1305 AEAD**, эфемерного **X25519 Forward-Secret** рукопожатия, строгой фрагментации **RFC 8446 §5.1** ($\le 16\,384$ Б) и защиты от активного зондирования.
4. **Независимость от инфраструктуры автора (`Author-Independence`):** любые мосты (`ada-bridge-node`) и Cloudflare Workers (`cf-workers/`) разворачиваются самими пользователями или независимыми операторами сообщества через [Community Operator Kit](../../operator-kit/README.md).
5. **Чистота транспорта:** `iroh` 0.96.1 (QUIC) + `iroh-gossip` 0.96.0 без `libp2p`.

---

## 2. Постквантовая криптография (`ada-core::crypto::pq`, `x3dh`, `ratchet`)

### 2.1 Параметры ML-KEM-768
* **Библиотека:** `fips203 = "0.4"` (NIST FIPS 203, Category 3 / эквивалент AES-192).
* **Размеры структур:**
  * Encapsulation Key ($EK$): **1184 байта**
  * Decapsulation Key ($DK$): **2400 байт** (автоматическое затирание `ZeroizeOnDrop`)
  * Ciphertext ($CT$): **1088 байт**
  * Shared Secret ($SS$): **32 байта**

### 2.2 Иерархия ключей и независимые Pre-Keys
В [ada-core/src/pattern_auth.rs](../../ada-core/src/pattern_auth.rs) и [ada-core/src/identity.rs](../../ada-core/src/identity.rs):
```text
Pattern Auth (8×8, 16 ячеек, 5 цветов, >= 3 цвета, до 85.9 бит энтропии)
  ↓ Argon2id v0x13 (64 MiB, t=3, p=1, salt = ada_identity.salt [32 B])
master_seed (32 B)
  ├─ HKDF-SHA256("ada/signing-key/v1") → Ed25519 Identity Key (PeerId)
  ├─ HKDF-SHA256("ada/dh-key/v2")      → X25519 Identity Key (IK)
  └─ HKDF-SHA256("ada/db-enc-key/v1")  → SQLCipher DB Key (32 B)

Независимо из OsRng (сохраняются зашифрованными в keys.db, окно ротации):
  ├─ X25519 SPK    + Ed25519 подпись "ADA-SPK-v1:" || spk_public
  ├─ ML-KEM-768    + Ed25519 подпись "ADA-PQSPK-v1:" || pq_spk_public
  └─ X25519 OPK[100]
```

### 2.3 PQXDH и защита от даунгрейда
В [ada-core/src/crypto/x3dh.rs](../../ada-core/src/crypto/x3dh.rs) и [ada-core/src/messaging/session.rs](../../ada-core/src/messaging/session.rs):
* Карточка контакта v4 защищена канонической Ed25519-подписью `ADA-CARD-BUNDLE-v4:` над `(version, peer_id, active_ik, spk_public, pq_spk_public, opk_public, opk_id)` — невозможна подмена `IK` или удаление `pq_spk_public` в транзите.
* **Гибридный секрет PQXDH:**
  $$\text{IKM} = [0\text{xFF}; 32] \parallel \text{DH}_1 \parallel \text{DH}_2 \parallel \text{DH}_3 \parallel [\text{DH}_4] \parallel \text{PQ\_SS}$$
  $$\text{SK} = \text{HKDF-SHA256}(\text{salt}=\text{"ADA-PQXDH-salt-v1"}, \text{IKM}, \text{info}=\text{"ADA-PQXDH-v1"})$$
* Первое сообщение привязано через Associated Data `ADA-X3DH-AD-v1: || sender || recipient || alice_ik || bob_ik` (защита от Unknown Key-Share и cross-peer relabeling).
* `DecryptPolicy::require_pq` блокирует принудительный откат на классический X3DH для контактов с известным PQ-ключом; `x3dh_seen` предотвращает повтор рукопожатия.

### 2.4 Гибридный Double Ratchet (SPQR)
В [ada-core/src/crypto/ratchet.rs](../../ada-core/src/crypto/ratchet.rs):
* При каждой смене направления диалога (DH ratchet step) обновляются оба компонента: X25519 и ML-KEM-768:
  $$\text{RootKey}_{i+1}, \text{ChainKey}_{i+1} = \text{HKDF-SHA256}(\text{salt}=\text{RootKey}_i, \text{DH\_Out} \parallel \text{PQ\_Out}, \text{info}=\text{"ADA-PQ-RootKDF-v1"})$$
* Каждое сообщение шифруется **AES-256-GCM** с привязкой заголовка и внешнего `AD` (`ADA-DR-AD-v1: || sender || recipient`).
* Расшифровка выполняется транзакционно (на копии состояния): невалидный или поддельный пакет никогда не повреждает состояние храповика. Лимиты анти-DoS: `MAX_SKIP = 256` на шаг, `MAX_SKIPPED_KEYS_TOTAL = 1024` на сессию (FIFO-вытеснение с `zeroize`).

---

## 3. Эшелонированный обход цензуры (`DpiMorpher v2` и Community Bridges)

```text
┌────────────────────────────────────────────────────────────────────────┐
│   1-й ЭШЕЛОН: DpiMorpher v2 / ada-obfs-v2 (network/dpi.rs, obfs4.rs)   │
│  • ChaCha20-Poly1305 AEAD + X25519 Forward-Secret handshake            │
│  • Строгие TLS 1.3 записи <= 16 384 Б (RFC 8446 §5.1) + Bucket Padding │
│  • 60s окно свежести + bounded replay cache (anti-active-probing)      │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ При ковровом бане UDP/QUIC или активных зондах
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│   2-й ЭШЕЛОН: Свои / комьюнити-мосты (ada-bridge-node / cf-workers/)   │
│  • WebSocket over TLS (wss://, порт 443) + HTTP Mailbox                │
│  • Настоящий X.509 сертификат домена оператора или Cloudflare CDN      │
│  • Поддержка M-of-N кворумных подписанных манифестов                   │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ При полном отключении интернета (шатдаун)
                                    ▼
┌────────────────────────────────────────────────────────────────────────┐
│   3-й ЭШЕЛОН: Off-Grid Radio Mesh & LAN P2P (network/mesh_radio.rs)    │
│  • BLE Coded PHY (S=8) + L2CAP CoC, Wi-Fi Aware NAN, LAN UDP Multicast │
│  • Ротируемые подписанные маяки BeaconV2 + персистентный SQLite DTN    │
└────────────────────────────────────────────────────────────────────────┘
```

### 3.1 `DpiMorpher v2` и потоковый `DpiMorpherStream` (`ada-obfs-v2`)

В [ada-core/src/network/dpi.rs](../../ada-core/src/network/dpi.rs) и [ada-core/src/bridge/obfs4.rs](../../ada-core/src/bridge/obfs4.rs):

1. **Отказ от XOR и нулевых ключей:**
   * Старая схема v1 (XOR-маскирование + `u16` длина до 64 KiB + слабые/нулевые ключи) полностью заменена на **ChaCha20-Poly1305 AEAD**.
   * Нулевые ключи `[0u8; 32]` отвергаются на уровне конструкторов (`try_from_key`, `connect_client`, `accept_server`).
2. **Аутентифицированное Forward-Secret рукопожатие (`DpiMorpherStream`):**
   * Клиент и сервер обмениваются 517-байтными записями TLS 1.3 (`0x17 0x03 0x03 0x02 0x00 || salt[16] || AEAD_ct[496]`).
   * Ключи рукопожатия выводятся из per-bridge PSK + свежих солей (`ada/dpi-morpher-v2/hs-c2s`, `ada/dpi-morpher-v2/hs-s2c`), внутри передаются эфемерные публичные ключи X25519 и Unix-время.
   * Сервер проверяет свежесть метки времени ($\le 60\text{ с}$) и ограниченную таблицу повторов (`HandshakeReplayCache`, 4096 записей) **до отправки любых ответных байтов** — активные зонды и replay-атаки получают тихий обрыв/decoy без оракула.
   * Сессионные направленные ключи (`ada/dpi-morpher-v2/c2s`, `ada/dpi-morpher-v2/s2c`) выводятся из `PSK || X25519_DH` (с проверкой на ненулевой вклад DH).
3. **Записи RFC 8446 §5.1 и дискретные корзины:**
   * Любая запись на проводе имеет тело строго $\le 16\,384$ Б; полезная нагрузка до 4 МиБ прозрачно фрагментируется на последовательность записей с монотонной нумерацией.
   * AAD каждого кадра покрывает `[5-байтный заголовок TLS || 8-байтный big-endian seq]`, предотвращая перестановку, обрезку и подмену длины.
   * Дискретные корзины: `512, 1024, 2048, 3072, ..., 16384` Б; профили таймингов `TimingProfile::BurstSafe` (0–3 мс) и `TimingProfile::BrowserLike` (3–20 мс).
4. **Честное ограничение `BrowserTlsProfile`:**
   * Для TLS-мостов используется `rustls` с ALPN `["h2", "http/1.1"]`. Полноценная побайтовая подмена JA3/JA4 ClientHello с GREASE (uTLS/BoringSSL) в `rustls` недоступна и честно зафиксирована как ограничение — если цензор фильтрует именно отпечаток `rustls`, используйте внешний туннель (Tor / WARP / Sing-box / Xray) поверх системного VPN ([operator-kit/EXTERNAL_TUNNELS_GUIDE.md](../../operator-kit/EXTERNAL_TUNNELS_GUIDE.md)).

### 3.2 Сводная таблица устойчивости к DPI

| Метод цензуры / DPI | Защита в ADA | Эшелон |
| :--- | :--- | :--- |
| **Сигнатурный анализ и манипуляции с кадрами** | TLS 1.3 заголовок `0x17 0x03 0x03` + ChaCha20-Poly1305 AEAD с AAD | 1-й (`DpiMorpher v2`) |
| **Статистический анализ длин пакетов** | Дискретные корзины `512..16384` Б + RFC 8446 §5.1 фрагментация | 1-й (`DpiMorpher v2`) |
| **Активное зондирование и replay рукопожатия** | PSK-аутентифицированный X25519 FS handshake + окно 60с + replay cache + decoy | 1-й (`DpiMorpherStream`) |
| **Ковровая блокировка UDP/QUIC** | Собственный `ada-bridge-node` или Cloudflare Worker (`wss://`, порт 443) + HTTP Mailbox | 2-й (Community Bridges) |
| **Фильтрация по отпечатку `rustls` ClientHello** | Внешний VPN / Tor / WARP (без привязки к серверам проекта) | Внешний туннель |
| **Полный шатдаун интернета** | BLE Coded PHY + Wi-Fi Aware NAN + LAN Multicast + DTN | 3-й (Off-Grid Radio Mesh) |
