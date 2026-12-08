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

    # Copy sibling binary into Rust target output directories if they exist
    $repoRoot = Split-Path -Parent $PSScriptRoot
    foreach ($dir in @(
        (Join-Path $repoRoot "target\x86_64-pc-windows-gnullvm\debug"),
        (Join-Path $repoRoot "target\x86_64-pc-windows-gnullvm\release"),
        (Join-Path $repoRoot "target\debug"),
        (Join-Path $repoRoot "target\release")
    )) {
        if (Test-Path $dir) {
            Copy-Item $out (Join-Path $dir "prismdesk-net.exe") -Force
            Write-Host "[core-net] Synced sibling -> $dir\prismdesk-net.exe" -ForegroundColor DarkGray
        }
    }
} finally {
    Pop-Location
}
