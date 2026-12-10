<#
.SYNOPSIS
    Community M-of-N Quorum Bridge Manifest Helper (wraps ada-core binaries on Windows).

.EXAMPLE
    # 1. Generate 3 independent operator keys:
    .\operator-kit\scripts\quorum-manifest.ps1 -Action keygen -Count 3 -OutDir .\quorum-keys

    # 2. Sign a manifest with a 2-of-3 quorum and verify immediately:
    .\operator-kit\scripts\quorum-manifest.ps1 -Action sign `
        -Payload .\operator-kit\templates\manifest-payload.example.json `
        -Output .\signed-manifest.json `
        -Threshold 2 `
        -SeedFiles .\quorum-keys\operator-1.seed.hex,.\quorum-keys\operator-2.seed.hex `
        -AnchorsFile .\quorum-keys\anchors.txt

    # 3. Verify a signed manifest against trusted anchors:
    .\operator-kit\scripts\quorum-manifest.ps1 -Action verify `
        -SignedManifest .\signed-manifest.json `
        -AnchorsFile .\quorum-keys\anchors.txt
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet("keygen", "sign", "verify")]
    [string] $Action,

    [int]      $Count          = 3,
    [string]   $OutDir         = ".\quorum-keys",
    [string]   $Payload        = "",
    [string]   $Output         = "",
    [int]      $Threshold      = 2,
    [string[]] $SeedFiles      = @(),
    [string]   $SignedManifest = "",
    [string]   $AnchorsFile    = "",
    [string]   $AnchorsCsv     = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot     = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
$manifestToml = Join-Path $repoRoot "ada-core\Cargo.toml"

function Invoke-AdaCoreBin {
    param([string] $BinName, [string[]] $BinArgs = @())
    $out = & cargo run --quiet --manifest-path $manifestToml `
        --no-default-features --features "proto,bundled-sqlite" `
        --bin $BinName -- @BinArgs
    if ($LASTEXITCODE -ne 0) {
        throw "ada-core binary '$BinName' failed with exit code $LASTEXITCODE"
    }
    return $out
}

function New-RandomHex32 {
    $bytes = New-Object byte[] 32
    $rng = [System.Security.Cryptography.RandomNumberGenerator]::Create()
    try {
        $rng.GetBytes($bytes)
    } finally {
        $rng.Dispose()
    }
    return ([System.BitConverter]::ToString($bytes) -replace '-', '').ToLowerInvariant()
}

switch ($Action) {
    "keygen" {
        if ($Count -lt 1 -or $Count -gt 15) { throw "Count must be between 1 and 15." }
        New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
        $anchorsPath = Join-Path $OutDir "anchors.txt"
        $anchors = New-Object System.Collections.Generic.List[string]

        for ($i = 1; $i -le $Count; $i++) {
            $seedFile = Join-Path $OutDir "operator-$i.seed.hex"
            $pubFile  = Join-Path $OutDir "operator-$i.pub.hex"
            if (Test-Path $seedFile) {
                throw "Refusing to overwrite existing key file: $seedFile"
            }
            $seed = New-RandomHex32
            [IO.File]::WriteAllText($seedFile, "$seed`n", [Text.Encoding]::ASCII)

            $prevSeed = $env:ADA_BRIDGE_SIGNING_SEED
            try {
                $env:ADA_BRIDGE_SIGNING_SEED = $seed
                $pub = (Invoke-AdaCoreBin -BinName "derive_manifest_public_key" | Select-Object -First 1).Trim()
            } finally {
                if ($null -eq $prevSeed) { Remove-Item Env:ADA_BRIDGE_SIGNING_SEED -ErrorAction SilentlyContinue }
                else { $env:ADA_BRIDGE_SIGNING_SEED = $prevSeed }
            }
            [IO.File]::WriteAllText($pubFile, "$pub`n", [Text.Encoding]::ASCII)
            $anchors.Add($pub)
            Write-Host "Operator #$i public key: $pub  (seed: $seedFile)" -ForegroundColor Green
        }

        [IO.File]::WriteAllText($anchorsPath, (($anchors -join "`n") + "`n"), [Text.Encoding]::ASCII)
        Write-Host ""
        Write-Host "Wrote $Count operator keys. Distribute each *.seed.hex to a DIFFERENT operator." -ForegroundColor Yellow
        Write-Host "Public trust anchors saved to: $anchorsPath" -ForegroundColor Cyan
    }

    "sign" {
        if (-not $Payload -or -not (Test-Path $Payload)) { throw "Payload JSON file not found: $Payload" }
        if (-not $Output) { throw "-Output path is required." }
        if ($SeedFiles.Count -lt $Threshold -or $Threshold -lt 1) {
            throw "Provide at least -Threshold ($Threshold) seed files in -SeedFiles."
        }
        $seeds = foreach ($sf in $SeedFiles) {
            if (-not (Test-Path $sf)) { throw "Seed file not found: $sf" }
            ([IO.File]::ReadAllText((Resolve-Path $sf).Path, [Text.Encoding]::ASCII)).Trim()
        }
        $prevSeeds = $env:ADA_BRIDGE_SIGNING_SEEDS
        $prevThr   = $env:ADA_BRIDGE_THRESHOLD
        try {
            $env:ADA_BRIDGE_SIGNING_SEEDS = ($seeds -join ",")
            $env:ADA_BRIDGE_THRESHOLD     = "$Threshold"
            Invoke-AdaCoreBin -BinName "sign_manifest" -BinArgs @($Payload, $Output) | Out-Null
        } finally {
            if ($null -eq $prevSeeds) { Remove-Item Env:ADA_BRIDGE_SIGNING_SEEDS -ErrorAction SilentlyContinue }
            else { $env:ADA_BRIDGE_SIGNING_SEEDS = $prevSeeds }
            if ($null -eq $prevThr) { Remove-Item Env:ADA_BRIDGE_THRESHOLD -ErrorAction SilentlyContinue }
            else { $env:ADA_BRIDGE_THRESHOLD = $prevThr }
        }
        Write-Host "Signed manifest written to: $Output (quorum $Threshold-of-$($SeedFiles.Count))" -ForegroundColor Green

        if ($AnchorsFile -or $AnchorsCsv) {
            $csv = if ($AnchorsFile) {
                ((Get-Content $AnchorsFile | Where-Object { $_.Trim() -ne "" }) -join ",")
            } else {
                $AnchorsCsv
            }
            Invoke-AdaCoreBin -BinName "verify_manifest" -BinArgs @($Output, $csv) | ForEach-Object { Write-Host $_ }
        }
    }

    "verify" {
        if (-not $SignedManifest -or -not (Test-Path $SignedManifest)) {
            throw "Signed manifest not found: $SignedManifest"
        }
        $csv = if ($AnchorsFile) {
            if (-not (Test-Path $AnchorsFile)) { throw "Anchors file not found: $AnchorsFile" }
            ((Get-Content $AnchorsFile | Where-Object { $_.Trim() -ne "" }) -join ",")
        } elseif ($AnchorsCsv) {
            $AnchorsCsv
        } else {
            throw "Provide -AnchorsFile or -AnchorsCsv."
        }
        Invoke-AdaCoreBin -BinName "verify_manifest" -BinArgs @($SignedManifest, $csv) | ForEach-Object { Write-Host $_ }
    }
}
