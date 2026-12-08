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
    $out = Join-Path $PSScriptRoot "tsnet-relay.exe"
    if ($Full) {
        Write-Host "[tsnet-relay] Building full binary..." -ForegroundColor Cyan
        & go build -ldflags="-s -w" -o $out .
    } else {
        $tags = "ts_omit_aws,ts_omit_bird,ts_omit_capture,ts_omit_cloud,ts_omit_completion,ts_omit_debugportmapper,ts_omit_drive,ts_omit_kube,ts_omit_portlist,ts_omit_relayserver,ts_omit_serve,ts_omit_ssh,ts_omit_syspolicy,ts_omit_taildrop,ts_omit_tap,ts_omit_tpm,ts_omit_wakeonlan,ts_omit_webclient"
        Write-Host "[tsnet-relay] Building size-trimmed binary (ts_omit_*)..." -ForegroundColor Cyan
        & go build -tags "$tags" -ldflags="-s -w" -o $out .
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    $item = Get-Item $out
    $mb = [math]::Round($item.Length / 1MB, 2)
    Write-Host "[tsnet-relay] Built: $out ($mb MB)" -ForegroundColor Green
} finally {
    Pop-Location
}
