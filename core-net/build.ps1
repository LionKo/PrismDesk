param(
    [switch]$Full
)

$ErrorActionPreference = "Stop"

$GoBin = Join-Path $env:LOCALAPPDATA "PrismDesk-Toolchain\go\bin"
if (Test-Path (Join-Path $GoBin "go.exe")) {
    $env:PATH = "$GoBin;$env:PATH"
}
if (-not (Get-Command go -ErrorAction SilentlyContinue)) {
    throw "Go toolchain not found. Expected portable Go at $GoBin or on PATH."
}

function Ensure-SignedWintunDll {
    param([string]$DestPath)

    $verifyDll = {
        param([string]$p)
        if (-not (Test-Path -LiteralPath $p -PathType Leaf)) { return $false }
        $sig = Get-AuthenticodeSignature -FilePath $p -ErrorAction SilentlyContinue
        if ($null -eq $sig -or $sig.Status.ToString() -ne "Valid") { return $false }
        $subj = if ($null -ne $sig.SignerCertificate) { [string]$sig.SignerCertificate.Subject } else { "" }
        return ($subj -match "WireGuard LLC")
    }

    if (& $verifyDll $DestPath) {
        return $DestPath
    }

    $cacheDir = Join-Path $env:LOCALAPPDATA "PrismDesk-Toolchain\wintun"
    $cachedDll = Join-Path $cacheDir "wintun.dll"
    foreach ($candidate in @(
        $cachedDll,
        "C:\Program Files\Tailscale\wintun.dll"
    )) {
        if (& $verifyDll $candidate) {
            Copy-Item -LiteralPath $candidate -Destination $DestPath -Force
            return $DestPath
        }
    }

    # Download official WireGuard Wintun 0.14.1 (SHA-256 verified + Authenticode verified)
    $zipUrl = "https://www.wintun.net/builds/wintun-0.14.1.zip"
    $expectedZipSha256 = "07C256185D6EE3652E09FA55C0B673E2624B565E02C4B9091C79CA7D2F24EF51"
    New-Item -ItemType Directory -Force -Path $cacheDir | Out-Null
    $zipPath = Join-Path $cacheDir "wintun-0.14.1.zip"
    $extractDir = Join-Path $cacheDir "extract"

    Write-Host "[core-net] Downloading official WireGuard Wintun 0.14.1..." -ForegroundColor Cyan
    $ProgressPreference = "SilentlyContinue"
    Invoke-WebRequest -Uri $zipUrl -OutFile $zipPath -TimeoutSec 60 -UseBasicParsing
    $actualHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToUpperInvariant()
    if ($actualHash -ne $expectedZipSha256) {
        Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue
        throw "Wintun zip SHA-256 mismatch! Expected $expectedZipSha256, got $actualHash"
    }

    if (Test-Path -LiteralPath $extractDir) { Remove-Item -LiteralPath $extractDir -Recurse -Force }
    Expand-Archive -LiteralPath $zipPath -DestinationPath $extractDir -Force
    $amd64Dll = Join-Path $extractDir "wintun\bin\amd64\wintun.dll"
    if (-not (& $verifyDll $amd64Dll)) {
        throw "Extracted wintun.dll failed WireGuard LLC Authenticode verification."
    }
    Copy-Item -LiteralPath $amd64Dll -Destination $cachedDll -Force
    Copy-Item -LiteralPath $amd64Dll -Destination $DestPath -Force
    Remove-Item -LiteralPath $extractDir -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath $zipPath -Force -ErrorAction SilentlyContinue
    return $DestPath
}

Push-Location $PSScriptRoot
try {
    $out = Join-Path $PSScriptRoot "prismdesk-net.exe"
    if ($Full) {
        Write-Host "[core-net] Building full prismdesk-net.exe..." -ForegroundColor Cyan
        & go build -ldflags="-s -w" -o $out .
    } else {
        $tags = "ts_omit_aws,ts_omit_bird,ts_omit_capture,ts_omit_cloud,ts_omit_completion,ts_omit_debugportmapper,ts_omit_drive,ts_omit_kube,ts_omit_portlist,ts_omit_relayserver,ts_omit_serve,ts_omit_ssh,ts_omit_syspolicy,ts_omit_taildrop,ts_omit_tap,ts_omit_tpm,ts_omit_wakeonlan,ts_omit_webclient"
        Write-Host "[core-net] Building size-trimmed prismdesk-net.exe (ts_omit_*)..." -ForegroundColor Cyan
        & go build -tags "$tags" -ldflags="-s -w" -o $out .
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $item = Get-Item $out
    $mb = [math]::Round($item.Length / 1MB, 2)
    Write-Host "[core-net] Built: $out ($mb MB)" -ForegroundColor Green

    $wintunOut = Join-Path $PSScriptRoot "wintun.dll"
    $wintunReady = $false
    try {
        [void](Ensure-SignedWintunDll -DestPath $wintunOut)
        $wintunReady = $true
        Write-Host "[core-net] Verified signed wintun.dll -> $wintunOut" -ForegroundColor Green
    } catch {
        Write-Warning "[core-net] Could not stage wintun.dll (Wintun TUN mode will be unavailable until present): $_"
    }

    # Copy sibling binaries into Rust target output directories if they exist
    $repoRoot = Split-Path -Parent $PSScriptRoot
    foreach ($dir in @(
        (Join-Path $repoRoot "target\x86_64-pc-windows-gnullvm\debug"),
        (Join-Path $repoRoot "target\x86_64-pc-windows-gnullvm\release"),
        (Join-Path $repoRoot "target\debug"),
        (Join-Path $repoRoot "target\release")
    )) {
        if (Test-Path $dir) {
            Copy-Item $out (Join-Path $dir "prismdesk-net.exe") -Force
            if ($wintunReady) {
                Copy-Item $wintunOut (Join-Path $dir "wintun.dll") -Force
            }
            Write-Host "[core-net] Synced sibling -> $dir\prismdesk-net.exe" -ForegroundColor DarkGray
        }
    }
} finally {
    Pop-Location
}
