<#
.SYNOPSIS
    Activates the portable user-space Rust (gnullvm) + LLVM-MinGW (ucrt-x86_64) build environment for PrismDesk.
.DESCRIPTION
    Prepends %USERPROFILE%\.cargo\bin and %LOCALAPPDATA%\PrismDesk-Toolchain\llvm-mingw\bin to PATH,
    selects stable-x86_64-pc-windows-gnullvm, and configures Clang/AR/Windres env vars for cc-rs and tauri-build.
    Requires ZERO Administrator/UAC privileges and makes ZERO system-wide PATH modifications.
.EXAMPLE
    . .\scripts\dev-env.ps1
    cargo test --workspace
    cargo build --workspace
.EXAMPLE
    .\scripts\dev-env.ps1 -Run "cargo build --workspace"
#>
param(
    [string]$Run = ""
)

$ErrorActionPreference = "Stop"

$CargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
$LlvmMingwBin = Join-Path $env:LOCALAPPDATA "PrismDesk-Toolchain\llvm-mingw\bin"

if (-not (Test-Path (Join-Path $CargoBin "cargo.exe"))) {
    throw "Cargo not found at $CargoBin. Install Rust user-space toolchain first."
}
if (-not (Test-Path (Join-Path $LlvmMingwBin "x86_64-w64-mingw32-clang.exe"))) {
    throw "Portable LLVM-MinGW not found at $LlvmMingwBin. Expected x86_64-w64-mingw32-clang.exe."
}

$env:PATH = "$CargoBin;$LlvmMingwBin;$env:PATH"
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnullvm"
$env:CARGO_BUILD_TARGET = "x86_64-pc-windows-gnullvm"

$env:CC = "x86_64-w64-mingw32-clang.exe"
$env:CXX = "x86_64-w64-mingw32-clang++.exe"
$env:AR = "x86_64-w64-mingw32-ar.exe"
$env:CC_x86_64_pc_windows_gnullvm = "x86_64-w64-mingw32-clang.exe"
$env:CXX_x86_64_pc_windows_gnullvm = "x86_64-w64-mingw32-clang++.exe"
$env:AR_x86_64_pc_windows_gnullvm = "x86_64-w64-mingw32-ar.exe"
$env:RC = "x86_64-w64-mingw32-windres.exe"
$env:WINDRES = "x86_64-w64-mingw32-windres.exe"

Write-Host "[PrismDesk dev-env] RUSTUP_TOOLCHAIN=$env:RUSTUP_TOOLCHAIN" -ForegroundColor Cyan
Write-Host "[PrismDesk dev-env] LLVM-MinGW=$LlvmMingwBin" -ForegroundColor Cyan

if ($Run -ne "") {
    Invoke-Expression $Run
    exit $LASTEXITCODE
}
