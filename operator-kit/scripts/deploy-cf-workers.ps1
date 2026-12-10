<#
.SYNOPSIS
    1-command deployment of ADA Cloudflare Serverless Bridge (and optional Manifest Worker)
    to YOUR OWN Cloudflare account — zero dependency on the author's infrastructure.

.PARAMETER WorkerName
    Optional custom Cloudflare Worker name (overrides name in wrangler.toml).

.PARAMETER ManifestFile
    Optional path to a signed manifest JSON file to also deploy via cf-workers/manifest-worker.

.PARAMETER DryRun
    Run tests, generate preview keys, and run `wrangler deploy --dry-run` without uploading secrets.

.EXAMPLE
    .\operator-kit\scripts\deploy-cf-workers.ps1 -DryRun
    .\operator-kit\scripts\deploy-cf-workers.ps1 -WorkerName my-community-ada-bridge
#>
[CmdletBinding()]
param(
    [string] $WorkerName   = "",
    [string] $ManifestFile = "",
    [switch] $DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot    = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$bridgeDir   = Join-Path $repoRoot "cf-workers\serverless-bridge-worker"
$manifestDir = Join-Path $repoRoot "cf-workers\manifest-worker"

if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    throw "Node.js 20+ is required on PATH."
}
if (-not (Get-Command npm -ErrorAction SilentlyContinue)) {
    throw "npm is required on PATH."
}

Write-Host "==> [1/4] Installing dependencies & running serverless-bridge-worker tests..." -ForegroundColor Cyan
Push-Location $bridgeDir
try {
    if (Test-Path "package-lock.json") {
        & npm ci --no-audit --no-fund
    } else {
        & npm install --no-audit --no-fund
    }
    if ($LASTEXITCODE -ne 0) { throw "npm install failed" }

    & npm run check
    if ($LASTEXITCODE -ne 0) { throw "npm run check failed" }

    & npm test
    if ($LASTEXITCODE -ne 0) { throw "npm test failed" }

    Write-Host "==> [2/4] Generating fresh CSPRNG Ed25519 bridge seed & OPS_TOKEN..." -ForegroundColor Cyan
    # Pipe via stdin so Windows PowerShell 5.1 never strips quotes in native argv.
    $genScript = @'
import crypto from "node:crypto";
import * as ed from "@noble/ed25519";
const seed = crypto.randomBytes(32);
const pub  = await ed.getPublicKeyAsync(seed);
const ops  = crypto.randomBytes(32);
console.log(JSON.stringify({
    seedHex: seed.toString("hex"),
    fingerprintHex: Buffer.from(pub).toString("hex"),
    opsToken: ops.toString("hex")
}));
'@
    $keyJson = $genScript | & node --input-type=module
    if ($LASTEXITCODE -ne 0) { throw "Failed to generate bridge keys via Node/@noble/ed25519" }
    $keys = $keyJson | ConvertFrom-Json

    $nameArgs = @()
    if ($WorkerName) { $nameArgs = @("--name", $WorkerName) }

    if ($DryRun) {
        Write-Host "==> [3/4] Dry-run mode — validating wrangler bundle..." -ForegroundColor Yellow
        & npx wrangler deploy --dry-run @nameArgs
        if ($LASTEXITCODE -ne 0) { throw "wrangler dry-run failed" }
        Write-Host "==> [4/4] Dry-run succeeded. Preview fingerprint: $($keys.fingerprintHex)" -ForegroundColor Green
        return
    }

    Write-Host "==> [3/4] Uploading secrets to YOUR Cloudflare account..." -ForegroundColor Cyan
    $keys.seedHex        | & npx wrangler secret put BRIDGE_SIGNING_SEED_HEX @nameArgs
    if ($LASTEXITCODE -ne 0) { throw "Failed to set BRIDGE_SIGNING_SEED_HEX" }
    $keys.fingerprintHex | & npx wrangler secret put BRIDGE_FINGERPRINT_HEX  @nameArgs
    if ($LASTEXITCODE -ne 0) { throw "Failed to set BRIDGE_FINGERPRINT_HEX" }
    $keys.opsToken       | & npx wrangler secret put OPS_TOKEN               @nameArgs
    if ($LASTEXITCODE -ne 0) { throw "Failed to set OPS_TOKEN" }

    Write-Host "==> [4/4] Deploying serverless-bridge-worker..." -ForegroundColor Cyan
    $deployOut = (& npx wrangler deploy @nameArgs 2>&1) | Out-String
    if ($LASTEXITCODE -ne 0) { throw "wrangler deploy failed:`n$deployOut" }
    Write-Host $deployOut
} finally {
    Pop-Location
}

$workerHost = ""
if ($deployOut -match 'https://([a-zA-Z0-9._-]+\.workers\.dev)') {
    $workerHost = $Matches[1]
}

if ($ManifestFile) {
    if (-not (Test-Path $ManifestFile)) { throw "Manifest file not found: $ManifestFile" }
    $manifestContent = [IO.File]::ReadAllText((Resolve-Path $ManifestFile).Path, [Text.Encoding]::UTF8)
    Write-Host "==> Deploying optional manifest-worker..." -ForegroundColor Cyan
    Push-Location $manifestDir
    try {
        & npm install --no-audit --no-fund
        if ($LASTEXITCODE -ne 0) { throw "manifest-worker npm install failed" }
        & npm run check
        if ($LASTEXITCODE -ne 0) { throw "manifest-worker check failed" }
        $manifestContent | & npx wrangler secret put SIGNED_MANIFEST_JSON
        if ($LASTEXITCODE -ne 0) { throw "Failed to set SIGNED_MANIFEST_JSON" }
        & npx wrangler deploy
        if ($LASTEXITCODE -ne 0) { throw "manifest-worker deploy failed" }
    } finally {
        Pop-Location
    }
}

Write-Host ""
Write-Host "========================================================================" -ForegroundColor Green
Write-Host "  ADA Self-Hosted Cloudflare Bridge Deployed!" -ForegroundColor Green
Write-Host "========================================================================" -ForegroundColor Green
Write-Host "  Bridge Fingerprint (Ed25519): $($keys.fingerprintHex)"
if ($workerHost) {
    Write-Host "  ADA Bridge Line (paste into Node Onboarding Wizard):"
    Write-Host "    websocket ${workerHost}:443 fingerprint=$($keys.fingerprintHex) hostname=${workerHost} wire_format=json"
}
Write-Host ""
Write-Host "  Save OPS_TOKEN securely (never commit to git): $($keys.opsToken)" -ForegroundColor Yellow
Write-Host "========================================================================" -ForegroundColor Green
