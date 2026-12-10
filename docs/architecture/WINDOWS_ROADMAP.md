# ADA Messenger — Архитектура и дорожная карта Desktop-клиента (Windows / Compose Multiplatform)

> **Актуализировано:** Декабрь 2026  
> **Статус:** **РЕАЛИЗОВАНО В v0.5.0** (Compose Multiplatform KMP + `ada_core.dll` через JNI)  
> **Примечание:** ранний черновик на базе Tauri 2.0, `cpal+opus` и встроенного self-updater **полностью отменён и удалён**. ADA Desktop реализован на Compose Multiplatform (`android-app/desktopApp`), а встроенный self-updater **намеренно запрещён** принципом `Author-Independence` / Anti-Coercion.

---

## 1. Фактическая архитектура Windows-клиента

Десктопный клиент находится в [`android-app/desktopApp`](../../android-app/desktopApp) и разделяет кодовую базу UI и протоколов с Android-приложением:

```text
┌────────────────────────────────────────────────────────────────────────┐
│           ADA Messenger Desktop (JVM 17 / Compose Multiplatform)       │
│                                                                        │
│  UI (commonMain):                                                      │
│   • Трехпанельный Workspace, 5-цветная сетка 8×8, ADPV v2 / ADP3 PIN   │
│   • Safety Numbers v2, Contact Security & Per-Contact Direct P2P       │
│   • Node Onboarding Wizard (мосты, DERP/TURN, M-of-N манифесты, VPN)   │
│   • DesktopVideoCallOverlay (1:1 & mesh WebRTC до 6 участников)        │
│                                                                        │
│  Платформа Windows (desktopMain):                                      │
│   • DesktopPlatformSupport: System Tray, WinRT Toast, Drag-and-Drop    │
│   • DesktopWebRtcBridge: dev.onvoid.webrtc (видео Skia + WASAPI)       │
│   • DesktopP2pRadioEngine: LAN Multicast UDP (239.255.42.99:45824)     │
└───────────────────────────────────┬────────────────────────────────────┘
                                    │ JNI (System.loadLibrary("ada_core"))
┌───────────────────────────────────▼────────────────────────────────────┐
│                ada_core.dll (Rust — production `--features mobile`)    │
│  • PQXDH + SPQR Ratchet + SenderKeys v2  • SQLCipher (обязателен!)     │
│  • Windows DPAPI (CryptProtectData)      • DpiMorpher v2 / Bridges     │
│  • Iroh 0.96.1 QUIC + iroh-gossip 0.96.0 • Anti-Deanon IP Shield       │
└────────────────────────────────────────────────────────────────────────┘
```

### Ключевые архитектурные решения
1. **Единое ядро `ada-core` через JNI:** релизная сборка `desktopApp:createDistributable` жёстко требует `--features mobile` (SQLCipher с vendored OpenSSL) — попытка собрать дистрибутив с незашифрованным `mobile-dev` блокируется в [`desktopApp/build.gradle.kts`](../../android-app/desktopApp/build.gradle.kts#L24-L26).
2. **Отказ от Tauri/WebView2 и `opus`:** исключена зависимость от системного WebView2 и нативного CMake/vcpkg `opus`; голосовые и видеозвонки работают напрямую через `dev.onvoid.webrtc:webrtc-java`.
3. **Отказ от встроенного self-updater и телеметрии (Anti-Coercion):**
   * В десктопном клиенте **нет** и **не планируется** встроенного auto-updater с серверов автора и внешней телеметрии.
   * Пользователи обновляются, скачивая проверенный инсталлятор с `SHA256SUMS.txt` либо собирая его самостоятельно из исходников ([docs/BUILDING.md](../BUILDING.md)).

---

## 2. Реализованный функционал (v0.5.0, Этапы 0–6)

| Область | Статус | Реализация |
| :--- | :---: | :--- |
| **Идентификация и защита ключей** | ✅ Готово | 5-цветный паттерн (8×8, $\ge 3$ цветов), `ADPV v2` (Argon2id 128–256 MiB, min 6 символов, 5 попыток), 3-слотовый `ADP3` (Real/Clean/Kill), защита `protocol_device_anchor.bin` через **Windows DPAPI** (`ada-core/src/crypto/dpapi.rs`, `CryptProtectData` + `CRYPTPROTECT_UI_FORBIDDEN`) с автоматической миграцией legacy-якоря |
| **Зашифрованное хранилище** | ✅ Готово | SQLCipher AES-256-CBC (`--features mobile`) + второй слой XChaCha20-Poly1305 для ratchet + `zeroize` буферов |
| **Чаты, группы и файлы** | ✅ Готово | 3-панельный интерфейс ($\ge 1280\text{dp}$), DM + `iroh-gossip` группы с Epoch Rollback + Gap-Repair, поиск FTS5, ответы, реакции, Drag-and-Drop файлов в чат, горячие клавиши (`Ctrl+K`, `Esc`, `Ctrl+Shift+A`) |
| **Звонки WebRTC** | ✅ Готово | `DesktopWebRtcBridge` (`dev.onvoid.webrtc`) с рендерингом видео в Skia/Compose, выбором WASAPI микрофона/динамика, TURN/Relay-Only default и ICE restart |
| **Фоновая работа Windows** | ✅ Готово | Системный трей (`SystemTray`) со сворачиванием при закрытии окна, цветовой индикатор статуса сети, нативные **WinRT Toast**-уведомления с режимом приватности (скрытие текста превью) |
| **Цензуроустойчивость и узлы** | ✅ Готово | Встроенный **Node Onboarding Wizard** (добавление bridge line, custom DERP/TURN, импорт комьюнити-манифестов и M-of-N якорей, подсказки по VPN/Tor/WARP), `DpiMorpher v2` / `ada-obfs-v2` |
| **Локальная сеть (LAN P2P)** | ✅ Готово | `DesktopP2pRadioEngine` — UDP Multicast (`239.255.42.99:45824`) без интернета |
| **Упаковка и дистрибуция** | ✅ Готово | Per-user NSIS-инсталлятор (`build-installer-windows.ps1`, `installer.nsi`) без прав администратора, детерминированные флаги (`SOURCE_DATE_EPOCH`, `--remap-path-prefix`), генерация `SHA256SUMS.txt` |

---

## 3. Безопасность на Windows (честные границы)

1. **Windows DPAPI (`CryptProtectData`):** привязывает `protocol_device_anchor.bin` к текущему пользователю Windows и локальной машине (защищает от копирования файлов на чужой ПК). Однако процесс, запущенный под тем же разблокированным профилем Windows, может расшифровать DPAPI-контейнер — поэтому для максимальной безопасности на Windows рекомендуется **BitLocker** и режим **«только паттерн»** (или длинная буквенно-цифровая фраза + pepper). Подробнее: [AUTHENTICATION_AND_STORAGE_THREAT_MODEL.md](AUTHENTICATION_AND_STORAGE_THREAT_MODEL.md).
2. **Pagefile / память:** секреты в `ada-core` обёрнуты в `zeroize::Zeroizing` / `ZeroizeOnDrop`; системный файл подкачки защищается полнодисковым шифрованием (BitLocker).
3. **Привилегии:** NSIS-инсталлятор устанавливается per-user (`HKCU`), без UAC, драйверов и системных служб.

---

## 4. Следующие шаги для Desktop (Post-1.0)

1. **Linux Desktop:** переиспользование `desktopApp` (Compose Multiplatform) + `libada_core.so`, защита `protocol_anchor` через **Freedesktop Secret Service (`libsecret` / KWallet)**, AppIndicator tray + `libnotify`, сборка AppImage/Flatpak.
2. **macOS Desktop:** `desktopApp` + `libada_core.dylib`, защита `protocol_anchor` в **macOS Keychain**, нативный menu bar + уведомления.
3. **Нативный Windows BLE/WFDS радио-драйвер:** опциональный C++/WinRT-мост для BLE Extended Advertising и Wi-Fi Direct Services в дополнение к работающему LAN Multicast.
4. **Защита окна от захвата экрана:** опциональный вызов Win32 `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` для блокировки скриншотов и записи экрана.
