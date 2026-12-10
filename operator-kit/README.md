# ADA Messenger — Community Self-Hosting / Operator Kit

> **Принцип Author-Independence:** пользователи, команды, журналисты и НКО не должны зависеть от серверов, аккаунтов Cloudflare, GitHub-репозитория или ключей автора ADA. Любой человек может за 5–10 минут поднять собственную автономную инфраструктуру и подключить её в приложении через встроенный **Мастер настройки узлов (Node Onboarding Wizard)**.

---

## Что входит в Operator Kit

| Компонент | Путь | Назначение |
| :--- | :--- | :--- |
| **Docker Compose стек** | [`docker/docker-compose.yml`](docker/docker-compose.yml) | Свой `ada-bridge-node` (WS-TLS + `ada-obfs-v2` / `DpiMorpher v2`) + автоматический TLS (`Caddy`) + свой **Iroh DERP relay** + свой **coturn TURN/STUN** для WebRTC-звонков (`forceRelay`) |
| **Dockerfile моста** | [`docker/Dockerfile.bridge`](docker/Dockerfile.bridge) | Многоэтапная сборка `ada-bridge-node` из исходников (non-root, healthcheck `/healthz`) |
| **Шаблоны конфигов** | [`docker/.env.example`](docker/.env.example), [`docker/Caddyfile.example`](docker/Caddyfile.example), [`docker/turnserver.conf.example`](docker/turnserver.conf.example) | Готовые fail-closed шаблоны без захардкоженных ключей |
| **1-command деплой CF Workers** | [`scripts/deploy-cf-workers.sh`](scripts/deploy-cf-workers.sh) · [`scripts/deploy-cf-workers.ps1`](scripts/deploy-cf-workers.ps1) | Развёртывание `serverless-bridge-worker` (Durable Objects SQLite) и опционально `manifest-worker` на **ваш собственный аккаунт Cloudflare** с автогенерацией криптоключей |
| **Генератор M-of-N кворумных манифестов** | [`scripts/quorum-manifest.sh`](scripts/quorum-manifest.sh) · [`scripts/quorum-manifest.ps1`](scripts/quorum-manifest.ps1) · [`templates/manifest-payload.example.json`](templates/manifest-payload.example.json) | Генерация N независимых Ed25519 ключей операторов, подписание кворумного манифеста (`sign_manifest`) и проверка (`verify_manifest`) |
| **Чеклист операторов и НКО** | [`OPERATOR_CHECKLIST.md`](OPERATOR_CHECKLIST.md) | Хранение ключей, разделение M-of-N, минимизация логов, фаервол, ротация при блокировках |
| **Внешние туннели (VPN / Tor / WARP)** | [`EXTERNAL_TUNNELS_GUIDE.md`](EXTERNAL_TUNNELS_GUIDE.md) | Настройка ADA поверх системного VPN, Orbot/Tor, Cloudflare WARP или Sing-box/Xray без привязки к серверам проекта |

---

## Вариант A: Собственный VPS (Docker Compose — мост + DERP + TURN)

```bash
cd operator-kit/docker
cp .env.example .env
cp Caddyfile.example Caddyfile
cp turnserver.conf.example turnserver.conf

# 1. Сгенерируйте криптографически стойкие секреты (32 байта = 64 hex-символа):
openssl rand -hex 32   # → ADA_BRIDGE_SIGNING_SEED
openssl rand -hex 32   # → ADA_BRIDGE_OBFS_SECRET (для ada-obfs-v2 / DpiMorpher v2)
openssl rand -hex 32   # → ADA_BRIDGE_OPS_TOKEN
openssl rand -hex 24   # → TURN_STATIC_SECRET

# 2. Заполните .env, Caddyfile и turnserver.conf вашим доменом и секретами, затем:
docker compose up -d --build

# 3. Узнайте Ed25519 fingerprint вашего моста:
docker compose logs ada-bridge-node | grep "bridge fingerprint:"
```

После запуска добавьте мост в ADA Messenger (**Настройки → Свои узлы / Node Onboarding Wizard**):
```text
websocket bridge.example.org:443 fingerprint=<64-hex-fingerprint> hostname=bridge.example.org
```
Или для режима `ada-obfs-v2` (`DpiMorpher v2` AEAD + X25519 FS):
```text
obfs4 bridge.example.org:4443 fingerprint=<64-hex-fingerprint> secret=<64-hex-obfs-secret>
```
И укажите URL вашего DERP-реле (`https://derp.example.org`) и TURN (`turn:turn.example.org:3478`).

---

## Вариант B: Собственный аккаунт Cloudflare Workers (без VPS, 1 команда)

Требуется только Node.js 20+ и ваш собственный бесплатный/платный аккаунт Cloudflare (`npx wrangler login`):

```bash
# Linux / macOS:
./operator-kit/scripts/deploy-cf-workers.sh

# Windows PowerShell:
.\operator-kit\scripts\deploy-cf-workers.ps1
```

Скрипт:
1. Прогонит 33 unit-теста `serverless-bridge-worker`.
2. Сгенерирует свежие CSPRNG-ключи (`BRIDGE_SIGNING_SEED_HEX` и `OPS_TOKEN`), вычислит Ed25519 `fingerprint`.
3. Загрузит секреты в **ваш** аккаунт Cloudflare через `wrangler secret put` (секреты не сохраняются в git).
4. Задеплоит воркер и выведет готовую строку моста для вставки в ADA Messenger.

---

## Вариант C: Кворумный M-of-N манифест сообщества (например, 2-of-3)

Чтобы ни один оператор (включая автора проекта) не мог в одиночку подменить список мостов:

```bash
# 1. Сгенерировать 3 независимых ключа операторов (хранить раздельно!):
./operator-kit/scripts/quorum-manifest.sh keygen 3 ./quorum-keys

# 2. Отредактировать payload (указать ваши мосты и отпечатки):
cp operator-kit/templates/manifest-payload.example.json ./payload.json

# 3. Подписать кворумом 2-of-3 и автоматически проверить подпись:
./operator-kit/scripts/quorum-manifest.sh sign ./payload.json ./signed-manifest.json 2 \
  ./quorum-keys/operator-1.seed.hex,./quorum-keys/operator-2.seed.hex \
  ./quorum-keys/anchors.txt
```

Опубликуйте `signed-manifest.json` на любом HTTPS-зеркале (свой `manifest-worker`, статический VPS, GitHub Pages, IPFS gateway) и раздайте пользователям URL + публичные якоря доверия из `anchors.txt` + порог `min_quorum = 2`.
