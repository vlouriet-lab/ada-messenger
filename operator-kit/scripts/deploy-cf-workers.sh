#!/usr/bin/env bash
# 1-command deployment of ADA Cloudflare Serverless Bridge (and optional Manifest Worker)
# to YOUR OWN Cloudflare account — zero dependency on the author's infrastructure.
#
# Usage:
#   ./operator-kit/scripts/deploy-cf-workers.sh [--worker-name my-ada-bridge] [--manifest-file ./signed-manifest.json] [--dry-run]
#
# Prerequisites:
#   - Node.js 20+ and npm
#   - Logged into YOUR Cloudflare account (`npx wrangler login`)

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
BRIDGE_DIR="${REPO_ROOT}/cf-workers/serverless-bridge-worker"
MANIFEST_DIR="${REPO_ROOT}/cf-workers/manifest-worker"

WORKER_NAME=""
MANIFEST_FILE=""
DRY_RUN=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --worker-name)
      WORKER_NAME="${2:?missing value for --worker-name}"
      shift 2
      ;;
    --manifest-file)
      MANIFEST_FILE="${2:?missing value for --manifest-file}"
      shift 2
      ;;
    --dry-run)
      DRY_RUN=1
      shift
      ;;
    -h|--help)
      sed -n '1,12p' "$0"
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      exit 2
      ;;
  esac
done

command -v node >/dev/null 2>&1 || { echo "Error: node is required (Node.js 20+)" >&2; exit 1; }
command -v npm  >/dev/null 2>&1 || { echo "Error: npm is required" >&2; exit 1; }

echo "==> [1/4] Installing dependencies & running serverless-bridge-worker unit tests..."
pushd "${BRIDGE_DIR}" >/dev/null
if [[ -f package-lock.json ]]; then
  npm ci --no-audit --no-fund
else
  npm install --no-audit --no-fund
fi
npm run check
npm test

echo "==> [2/4] Generating fresh Ed25519 bridge signing seed & OPS_TOKEN via CSPRNG..."
eval "$(node --input-type=module -e '
  import crypto from "node:crypto";
  import * as ed from "@noble/ed25519";
  const seed = crypto.randomBytes(32);
  const pub  = await ed.getPublicKeyAsync(seed);
  const ops  = crypto.randomBytes(32);
  console.log(`BRIDGE_SIGNING_SEED_HEX=${seed.toString("hex")}`);
  console.log(`BRIDGE_FINGERPRINT_HEX=${Buffer.from(pub).toString("hex")}`);
  console.log(`OPS_TOKEN=${ops.toString("hex")}`);
')"

NAME_ARGS=()
if [[ -n "${WORKER_NAME}" ]]; then
  NAME_ARGS=(--name "${WORKER_NAME}")
fi

if [[ "${DRY_RUN}" -eq 1 ]]; then
  echo "==> [3/4] Dry-run enabled — validating wrangler bundle without touching Cloudflare..."
  npx wrangler deploy --dry-run "${NAME_ARGS[@]}"
  echo "==> [4/4] Dry-run complete. Generated preview fingerprint: ${BRIDGE_FINGERPRINT_HEX}"
  popd >/dev/null
  exit 0
fi

echo "==> [3/4] Uploading secrets to YOUR Cloudflare account (never written to git)..."
printf '%s' "${BRIDGE_SIGNING_SEED_HEX}" | npx wrangler secret put BRIDGE_SIGNING_SEED_HEX "${NAME_ARGS[@]}"
printf '%s' "${BRIDGE_FINGERPRINT_HEX}"  | npx wrangler secret put BRIDGE_FINGERPRINT_HEX  "${NAME_ARGS[@]}"
printf '%s' "${OPS_TOKEN}"               | npx wrangler secret put OPS_TOKEN               "${NAME_ARGS[@]}"

echo "==> [4/4] Deploying serverless-bridge-worker..."
DEPLOY_OUT="$(npx wrangler deploy "${NAME_ARGS[@]}" 2>&1)"
echo "${DEPLOY_OUT}"
popd >/dev/null

WORKER_URL="$(printf '%s\n' "${DEPLOY_OUT}" | grep -Eo 'https://[a-zA-Z0-9._-]+\.workers\.dev' | head -1 || true)"
WORKER_HOST="${WORKER_URL#https://}"

if [[ -n "${MANIFEST_FILE}" ]]; then
  if [[ ! -f "${MANIFEST_FILE}" ]]; then
    echo "Error: manifest file not found: ${MANIFEST_FILE}" >&2
    exit 1
  fi
  echo "==> Deploying optional manifest-worker with ${MANIFEST_FILE}..."
  pushd "${MANIFEST_DIR}" >/dev/null
  npm install --no-audit --no-fund
  npm run check
  npx wrangler secret put SIGNED_MANIFEST_JSON < "${MANIFEST_FILE}"
  npx wrangler deploy
  popd >/dev/null
fi

echo ""
echo "========================================================================"
echo "  ADA Self-Hosted Cloudflare Bridge Deployed!"
echo "========================================================================"
echo "  Bridge Fingerprint (Ed25519): ${BRIDGE_FINGERPRINT_HEX}"
if [[ -n "${WORKER_HOST}" ]]; then
  echo "  ADA Bridge Line (paste into Node Onboarding Wizard):"
  echo "    websocket ${WORKER_HOST}:443 fingerprint=${BRIDGE_FINGERPRINT_HEX} hostname=${WORKER_HOST} wire_format=json"
fi
echo ""
echo "  IMPORTANT: Save BRIDGE_SIGNING_SEED_HEX and OPS_TOKEN in your password"
echo "  manager (never commit them to git)."
echo "  OPS_TOKEN (for GET /ops/status Bearer auth): ${OPS_TOKEN}"
echo "========================================================================"
