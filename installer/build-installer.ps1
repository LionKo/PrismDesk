<#
.SYNOPSIS
    Build & packaging orchestrator for the Unified 4-in-1 PrismDesk single-EXE NSIS installer.

.DESCRIPTION
    Packages ONLY PrismDesk's own unified monorepo artifacts:
      - PrismDesk.exe        (src-tauri + embedded native core-client + tray)
      - PrismDeskService.exe (core-host headless Windows service)
      - driver-vda\          (optional integrated PrismDeskVDA driver files)
      - driver-audio\        (integrated WHQL-signed virtual audio sink for host-mute privacy)
      - scripts\             (deploy-personal.ps1, configure-firewall.ps1, install/uninstall-sudovda.ps1, install/uninstall-virtual-audio.ps1)
      - LICENSE & BOM.md

    Supports BOTH local user-space LLVM-MinGW builds (target\x86_64-pc-windows-gnullvm\release\)
    and GitHub Actions MSVC builds (target\release\ or target\x86_64-pc-windows-msvc\release\).

    Orchestrates:
    1. Installer script safety & dry-run verification gate (installer/scripts/test-installer-scripts.ps1).
    2. Native Windows workspace build via scripts/dev-env.ps1 (if present) + Vite frontend build +
       Cargo release build for PrismDesk & PrismDeskService (unless -SkipTauriBuild / -SkipNativeBuild is passed).
    3. Staging into installer/dist/staging/ (verifying ZERO external standalone engines or Tailscale MSI).
    4. Optional Authenticode code signing (-SignThumbprint) with RFC 3161 timestamping.
    5. NSIS compilation via makensis.exe (checks user-space %LOCALAPPDATA%\PrismDesk-Toolchain\nsis,
       Chocolatey default C:\Program Files (x86)\NSIS, C:\Program Files\NSIS, and PATH).
    6. SHA256SUMS.txt generation (UTF-8 without BOM) for GPL-3.0 release verification.

    Supports -DryRun / -WhatIf for zero-mutation validation.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$Version = '',

    [string]$ReleaseRepo = 'LionKo/PrismDesk',

    [ValidateSet('Online', 'Offline')]
    [string]$WebView2Mode = 'Online',

    [string]$VdaPayloadDir = '',

    [string]$AudioPayloadDir = '',

    [switch]$NoAutoHarvestAudioDriver,

    [string]$WebView2InstallerPath = '',

    [string]$SignThumbprint = '',

    [string]$TimestampServer = 'http://timestamp.digicert.com',

    [switch]$SkipTests,

    [Alias('SkipTauriBuild')]
    [switch]$SkipNativeBuild,

    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$isDryRun = [bool]($DryRun -or $WhatIfPreference)
$installerRoot = $PSScriptRoot
$repoRoot = Split-Path -Parent $installerRoot
if ([string]::IsNullOrWhiteSpace($Version)) {
    $tauriConfPath = Join-Path $repoRoot 'src-tauri\tauri.conf.json'
    if (Test-Path -LiteralPath $tauriConfPath -PathType Leaf) {
        try {
            $tauriConf = Get-Content -LiteralPath $tauriConfPath -Raw -Encoding UTF8 | ConvertFrom-Json
            if (-not [string]::IsNullOrWhiteSpace($tauriConf.version)) {
                $Version = [string]$tauriConf.version
            }
        } catch {
            # fallback below
        }
    }
    if ([string]::IsNullOrWhiteSpace($Version)) {
        $Version = '0.1.12'
    }
}
$distDir = Join-Path $installerRoot 'dist'
$stagingDir = Join-Path $distDir 'staging'
$nsiPath = Join-Path $installerRoot 'prismdesk.nsi'
$testScriptPath = Join-Path $installerRoot 'scripts\test-installer-scripts.ps1'
$devEnvScript = Join-Path $repoRoot 'scripts\dev-env.ps1'
$outputExe = Join-Path $distDir "PrismDesk-Setup-$Version-x64.exe"

function Find-MakeNsis {
    # 1. User-space portable NSIS toolchain (zero-UAC local build)
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $portableRoot = Join-Path $env:LOCALAPPDATA 'PrismDesk-Toolchain\nsis'
        $portableDirect = Join-Path $portableRoot 'makensis.exe'
        if (Test-Path -LiteralPath $portableDirect -PathType Leaf) {
            return $portableDirect
        }
        if (Test-Path -LiteralPath $portableRoot -PathType Container) {
            $nested = Get-ChildItem -LiteralPath $portableRoot -Filter 'makensis.exe' -Recurse -File -ErrorAction SilentlyContinue | Select-Object -First 1
            if ($null -ne $nested) {
                return $nested.FullName
            }
        }
    }

    # 2. PATH lookup
    $cmd = Get-Command 'makensis.exe' -ErrorAction SilentlyContinue
    if ($null -ne $cmd) {
        return $cmd.Source
    }

    # 3. Standard & Chocolatey NSIS install paths
    $pf86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
    $commonPaths = @(
        'C:\Program Files (x86)\NSIS\makensis.exe',
        (Join-Path $pf86 'NSIS\makensis.exe'),
        (Join-Path $env:ProgramFiles 'NSIS\makensis.exe')
    ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) } | Select-Object -Unique

    foreach ($p in $commonPaths) {
        if (Test-Path -LiteralPath $p -PathType Leaf) {
            return $p
        }
    }
    return $null
}

function Find-SignTool {
    $cmd = Get-Command 'signtool.exe' -ErrorAction SilentlyContinue
    if ($null -ne $cmd) {
        return $cmd.Source
    }
    return $null
}

function Select-NewestExistingBinary {
    param([string[]]$Candidates)
    $existing = @()
    foreach ($p in ($Candidates | Select-Object -Unique)) {
        if (-not [string]::IsNullOrWhiteSpace($p) -and (Test-Path -LiteralPath $p -PathType Leaf)) {
            $existing += (Get-Item -LiteralPath $p)
        }
    }
    if ($existing.Count -eq 0) {
        return $null
    }
    $newest = $existing | Sort-Object -Property LastWriteTimeUtc -Descending | Select-Object -First 1
    return $newest.FullName
}

function Find-SignedVirtualAudioPayload {
    param(
        [string]$ExplicitDir,
        [string]$DefaultPayloadDir,
        [bool]$AllowDriverStoreHarvest
    )
    $candidates = @()
    if (-not [string]::IsNullOrWhiteSpace($ExplicitDir)) {
        $candidates += @{ Source = 'explicit_param'; Dir = $ExplicitDir }
    }
    if (-not [string]::IsNullOrWhiteSpace($DefaultPayloadDir)) {
        $candidates += @{ Source = 'repo_local_payload'; Dir = $DefaultPayloadDir }
    }
    if ($AllowDriverStoreHarvest) {
        $driverStoreRepo = Join-Path $env:SystemRoot 'System32\DriverStore\FileRepository'
        if (Test-Path -LiteralPath $driverStoreRepo -PathType Container) {
            $storeDirs = @(
                Get-ChildItem -LiteralPath $driverStoreRepo -Directory -Filter 'steamstreamingspeakers.inf_*' -ErrorAction SilentlyContinue |
                    Sort-Object -Property LastWriteTimeUtc -Descending
            )
            foreach ($sd in $storeDirs) {
                $candidates += @{ Source = 'windows_driverstore_whql'; Dir = $sd.FullName }
            }
        }
    }

    foreach ($c in $candidates) {
        $dir = $c.Dir
        if ([string]::IsNullOrWhiteSpace($dir) -or -not (Test-Path -LiteralPath $dir -PathType Container)) {
            continue
        }
        $inf = Get-ChildItem -LiteralPath $dir -Filter '*.inf' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        $cat = Get-ChildItem -LiteralPath $dir -Filter '*.cat' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        $sys = Get-ChildItem -LiteralPath $dir -Filter '*.sys' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -eq $inf -or $null -eq $cat -or $null -eq $sys) {
            continue
        }
        $sig = Get-AuthenticodeSignature -FilePath $cat.FullName -ErrorAction SilentlyContinue
        $status = if ($null -ne $sig) { $sig.Status.ToString() } else { 'Unknown' }
        $subject = if ($null -ne $sig -and $null -ne $sig.SignerCertificate) { [string]$sig.SignerCertificate.Subject } else { '' }
        $issuer = if ($null -ne $sig -and $null -ne $sig.SignerCertificate) { [string]$sig.SignerCertificate.Issuer } else { '' }
        $isSelfSigned = (-not [string]::IsNullOrWhiteSpace($subject)) -and ($subject -eq $issuer)
        if ($status -eq 'Valid' -and (-not $isSelfSigned)) {
            return [ordered]@{
                found          = $true
                source         = $c.Source
                dir            = $dir
                inf_file       = $inf.Name
                cat_file       = $cat.Name
                sys_file       = $sys.Name
                signer_subject = $subject
            }
        }
    }

    return [ordered]@{
        found          = $false
        source         = 'none'
        dir            = $null
        inf_file       = $null
        cat_file       = $null
        sys_file       = $null
        signer_subject = $null
    }
}

function Get-ChangelogSectionForVersion {
    param(
        [string]$ChangelogPath,
        [string]$Version
    )
    if ([string]::IsNullOrWhiteSpace($ChangelogPath) -or [string]::IsNullOrWhiteSpace($Version)) {
        return ''
    }
    if (-not (Test-Path -LiteralPath $ChangelogPath -PathType Leaf)) {
        return ''
    }
    $normVer = $Version.Trim().TrimStart('v', 'V')
    if ([string]::IsNullOrWhiteSpace($normVer)) {
        return ''
    }
    $escapedVer = [Regex]::Escape($normVer)
    $headingPattern = "^##\s+\[v?$escapedVer\]"
    $lines = [System.IO.File]::ReadAllLines($ChangelogPath, [System.Text.Encoding]::UTF8)
    $capturing = $false
    $collected = New-Object System.Collections.Generic.List[string]

    foreach ($line in $lines) {
        if (-not $capturing) {
            if ($line -imatch $headingPattern) {
                $capturing = $true
            }
            continue
        }
        if ($line -match '^##\s+\[' -or $line.Trim() -eq '---') {
            break
        }
        $collected.Add($line)
    }

    while ($collected.Count -gt 0 -and [string]::IsNullOrWhiteSpace($collected[0])) {
        $collected.RemoveAt(0)
    }
    while ($collected.Count -gt 0 -and [string]::IsNullOrWhiteSpace($collected[$collected.Count - 1])) {
        $collected.RemoveAt($collected.Count - 1)
    }

    return ($collected -join "`n").Trim()
}

$makeNsisPath = Find-MakeNsis
$signToolPath = Find-SignTool
$npmCmd = Get-Command 'npm.cmd' -ErrorAction SilentlyContinue
$cargoCmd = Get-Command 'cargo.exe' -ErrorAction SilentlyContinue
$devEnvExists = Test-Path -LiteralPath $devEnvScript -PathType Leaf
$defaultAudioDir = Join-Path $repoRoot 'core-host\driver-audio'
$defaultAudioPayloadDir = Join-Path $defaultAudioDir 'payload'
$audioPayloadInfo = Find-SignedVirtualAudioPayload -ExplicitDir $AudioPayloadDir -DefaultPayloadDir $defaultAudioPayloadDir -AllowDriverStoreHarvest (-not [bool]$NoAutoHarvestAudioDriver)
$iconSrc = Join-Path $repoRoot 'src-tauri\icons\icon.ico'
$iconHash = $Version
if (Test-Path -LiteralPath $iconSrc -PathType Leaf) {
    $iconHash = (Get-FileHash -LiteralPath $iconSrc -Algorithm SHA256).Hash.ToLowerInvariant().Substring(0, 8)
}
$changelogPath = Join-Path $repoRoot 'CHANGELOG.md'
$releaseNotes = Get-ChangelogSectionForVersion -ChangelogPath $changelogPath -Version $Version

$expectedSizeNote = if ($WebView2Mode -eq 'Offline') {
    'Offline WebView2 Standalone adds ~127 MB (total unified installer ~145-165 MB).'
} else {
    'Online WebView2 Evergreen Bootstrapper adds ~2 MB (total unified installer ~15-30 MB; Windows 11 already includes WebView2).'
}

if ($isDryRun) {
    $summary = [ordered]@{
        status                = 'dry_run_plan'
        architecture          = 'unified_4in1_single_product'
        version               = $Version
        icon_hash             = $iconHash
        release_notes_found   = (-not [string]::IsNullOrWhiteSpace($releaseNotes))
        release_notes_chars   = $releaseNotes.Length
        webview2_mode         = $WebView2Mode
        size_transparency     = $expectedSizeNote
        repo_root             = $repoRoot
        dev_env_script_found  = $devEnvExists
        nsi_script            = $nsiPath
        staging_dir           = $stagingDir
        output_exe            = $outputExe
        packaged_artifacts    = @('PrismDesk.exe', 'PrismDeskService.exe', 'prismdesk-net.exe (embedded tsnet)', 'driver-vda (optional)', 'driver-audio (WHQL signed)', 'scripts\*', 'LICENSE', 'BOM.md')
        virtual_audio_payload = $audioPayloadInfo
        toolchain             = [ordered]@{
            npm_found      = [bool]($null -ne $npmCmd)
            cargo_found    = [bool]($null -ne $cargoCmd)
            makensis_found = [bool]($null -ne $makeNsisPath)
            makensis_path  = $makeNsisPath
            signtool_found = [bool]($null -ne $signToolPath)
        }
        makensis_install_hint = if ($null -eq $makeNsisPath) { 'NSIS not installed. Extract portable NSIS 3.x to %LOCALAPPDATA%\PrismDesk-Toolchain\nsis or install via "choco install nsis" / "winget install NSIS.NSIS".' } else { 'Ready' }
        planned_steps         = @(
            '1. Run installer/scripts/test-installer-scripts.ps1 (AST + unified compliance lint + zero-mutation dry-run tests).',
            '2. Build frontend (npm run build) + workspace release binaries (PrismDesk.exe + prismdesk-service.exe) unless -SkipTauriBuild / -SkipNativeBuild is set.',
            '3. Stage ONLY PrismDesk.exe, PrismDeskService.exe, icon.ico (deployed as icons\prismdesk-<hash>.ico), optional driver-vda, scripts, LICENSE, and BOM.md.',
            '4. Optionally Authenticode sign PrismDesk.exe and PrismDeskService.exe with RFC 3161 timestamp.',
            "5. Run makensis.exe /DPRODUCT_VERSION=$Version /DICON_HASH=$iconHash /DWEBVIEW2_MODE=$WebView2Mode /DSTAGING_DIR=`"$stagingDir`" /DOUTPUT_EXE=`"$outputExe`" `"$nsiPath`".",
            '6. Generate SHA256SUMS.txt alongside final installer.'
        )
    }
    Write-Output ($summary | ConvertTo-Json -Depth 6)
    exit 0
}

Write-Host "=== PrismDesk Unified 4-in-1 Installer Build ($Version | WebView2=$WebView2Mode) ===" -ForegroundColor Cyan
Write-Host "Size expectation: $expectedSizeNote"

# Step 1: Run automated script verification gate
if (-not $SkipTests) {
    Write-Host '[1/6] Running installer script AST & dry-run verification suite...'
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $testScriptPath
    if ($LASTEXITCODE -ne 0) {
        throw "Installer script test suite failed with exit code $LASTEXITCODE."
    }
}

# Step 2: Check makensis.exe availability early
if ($null -eq $makeNsisPath) {
    Write-Error 'makensis.exe (NSIS 3.x) was not found in %LOCALAPPDATA%\PrismDesk-Toolchain\nsis, PATH, or Program Files (x86)\NSIS. Install portable NSIS 3.x or run "choco install nsis -y".'
    exit 10
}

# Step 3: Build frontend & native Rust workspace binaries
if (-not $SkipNativeBuild) {
    Write-Host '[2/6] Building PrismDesk frontend & unified Rust workspace (PrismDesk.exe + PrismDeskService.exe)...'
    Push-Location $repoRoot
    try {
        if ($devEnvExists -and (Test-Path -LiteralPath (Join-Path $env:LOCALAPPDATA 'PrismDesk-Toolchain\llvm-mingw\bin\x86_64-w64-mingw32-clang.exe'))) {
            . $devEnvScript
        }
        & npm.cmd run tauri build -- --no-bundle
        if ($LASTEXITCODE -ne 0) { throw "Tauri release build failed ($LASTEXITCODE)." }

        & cargo build --release -p prismdesk-host --bin prismdesk-service
        if ($LASTEXITCODE -ne 0) { throw "Host service release build failed ($LASTEXITCODE)." }

        $coreNetBuild = Join-Path $repoRoot 'core-net\build.ps1'
        if (Test-Path -LiteralPath $coreNetBuild -PathType Leaf) {
            & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $coreNetBuild
            if ($LASTEXITCODE -ne 0) { throw "Embedded network engine (core-net) build failed ($LASTEXITCODE)." }
        }
    } finally {
        Pop-Location
    }
}

# Step 4: Stage ONLY our unified monorepo artifacts
Write-Host "[3/6] Staging unified PrismDesk artifacts into $stagingDir ..."
if (Test-Path -LiteralPath $stagingDir) {
    Remove-Item -LiteralPath $stagingDir -Recurse -Force
}
New-Item -ItemType Directory -Path $stagingDir -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $stagingDir 'runtime\webview2') -Force | Out-Null

# Support BOTH local LLVM-MinGW (target\x86_64-pc-windows-gnullvm\release\) and GitHub Actions MSVC (target\release\ / target\x86_64-pc-windows-msvc\release\)
$desktopCandidates = @(
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\prismdesk.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\prismdesk.exe'),
    (Join-Path $repoRoot 'target\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'target\release\prismdesk.exe'),
    (Join-Path $repoRoot 'src-tauri\target\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'src-tauri\target\release\prismdesk.exe')
)
$serviceCandidates = @(
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\PrismDeskService.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\prismdesk-service.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\PrismDeskService.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\prismdesk-service.exe'),
    (Join-Path $repoRoot 'target\release\PrismDeskService.exe'),
    (Join-Path $repoRoot 'target\release\prismdesk-service.exe'),
    (Join-Path $repoRoot 'core-host\target\release\prismdesk-service.exe')
)

$netCandidates = @(
    (Join-Path $repoRoot 'core-net\prismdesk-net.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\prismdesk-net.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\prismdesk-net.exe'),
    (Join-Path $repoRoot 'target\release\prismdesk-net.exe')
)

$desktopExe = Select-NewestExistingBinary -Candidates $desktopCandidates
$serviceExe = Select-NewestExistingBinary -Candidates $serviceCandidates
$netExe = Select-NewestExistingBinary -Candidates $netCandidates

if ($null -eq $desktopExe) { throw 'Built PrismDesk.exe not found under target\x86_64-pc-windows-gnullvm\release\, target\release\, or src-tauri\target\release\.' }
if ($null -eq $serviceExe) { throw 'Built prismdesk-service.exe / PrismDeskService.exe not found under target\x86_64-pc-windows-gnullvm\release\ or target\release\.' }

Write-Host "  Desktop binary : $desktopExe"
Write-Host "  Service binary : $serviceExe"
Copy-Item -LiteralPath $desktopExe -Destination (Join-Path $stagingDir 'PrismDesk.exe') -Force
Copy-Item -LiteralPath $serviceExe -Destination (Join-Path $stagingDir 'PrismDeskService.exe') -Force
if ($null -ne $netExe) {
    Write-Host "  Network engine : $netExe"
    Copy-Item -LiteralPath $netExe -Destination (Join-Path $stagingDir 'prismdesk-net.exe') -Force
    $wintunCandidates = @(
        (Join-Path (Split-Path -Parent $netExe) 'wintun.dll'),
        (Join-Path $repoRoot 'core-net\wintun.dll'),
        (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\wintun.dll')
    )
    $wintunDll = Select-NewestExistingBinary -Candidates $wintunCandidates
    if ($null -ne $wintunDll) {
        Write-Host "  Wintun driver  : $wintunDll"
        Copy-Item -LiteralPath $wintunDll -Destination (Join-Path $stagingDir 'wintun.dll') -Force
    }
} else {
    Write-Host '  Network engine : not found (embedded tsnet login will require system Tailscale fallback)' -ForegroundColor Yellow
}

# Stage WebView2Loader.dll alongside PrismDesk.exe when present (required for gnullvm/GNU builds)
$webview2LoaderSrc = Join-Path (Split-Path -Parent $desktopExe) 'WebView2Loader.dll'
if (Test-Path -LiteralPath $webview2LoaderSrc -PathType Leaf) {
    Write-Host "  WebView2Loader : $webview2LoaderSrc"
    Copy-Item -LiteralPath $webview2LoaderSrc -Destination (Join-Path $stagingDir 'WebView2Loader.dll') -Force
}

# Stage LICENSE, BOM.md, and application icon into staging dir so NSIS resolves everything cleanly
$licenseSrc = Join-Path $repoRoot 'LICENSE'
if (-not (Test-Path -LiteralPath $licenseSrc -PathType Leaf)) {
    throw "LICENSE file not found at $licenseSrc"
}
Copy-Item -LiteralPath $licenseSrc -Destination (Join-Path $stagingDir 'LICENSE') -Force
Copy-Item -LiteralPath (Join-Path $installerRoot 'BOM.md') -Destination (Join-Path $stagingDir 'BOM.md') -Force

if (Test-Path -LiteralPath $iconSrc -PathType Leaf) {
    Write-Host "  App icon       : $iconSrc (hash=$iconHash)"
    Copy-Item -LiteralPath $iconSrc -Destination (Join-Path $stagingDir 'icon.ico') -Force
}

$defaultVdaDir = Join-Path $repoRoot 'core-host\driver-vda'
$resolvedVdaDir = if (-not [string]::IsNullOrWhiteSpace($VdaPayloadDir)) { $VdaPayloadDir } elseif (Test-Path -LiteralPath $defaultVdaDir -PathType Container) { $defaultVdaDir } else { '' }
if (-not [string]::IsNullOrWhiteSpace($resolvedVdaDir) -and (Test-Path -LiteralPath $resolvedVdaDir -PathType Container)) {
    New-Item -ItemType Directory -Path (Join-Path $stagingDir 'driver-vda') -Force | Out-Null
    Copy-Item -Path (Join-Path $resolvedVdaDir '*') -Destination (Join-Path $stagingDir 'driver-vda') -Recurse -Force
}

# Stage integrated virtual audio metadata + Microsoft WHQL-signed driver payload
if (Test-Path -LiteralPath $defaultAudioDir -PathType Container) {
    $stagedAudioDir = Join-Path $stagingDir 'driver-audio'
    New-Item -ItemType Directory -Path $stagedAudioDir -Force | Out-Null
    foreach ($metaFile in @('README.md', 'audio-manifest.json')) {
        $srcMeta = Join-Path $defaultAudioDir $metaFile
        if (Test-Path -LiteralPath $srcMeta -PathType Leaf) {
            Copy-Item -LiteralPath $srcMeta -Destination (Join-Path $stagedAudioDir $metaFile) -Force
        }
    }
    if ($audioPayloadInfo.found) {
        $stagedAudioPayloadDir = Join-Path $stagedAudioDir 'payload'
        New-Item -ItemType Directory -Path $stagedAudioPayloadDir -Force | Out-Null
        foreach ($f in @($audioPayloadInfo.inf_file, $audioPayloadInfo.cat_file, $audioPayloadInfo.sys_file)) {
            Copy-Item -LiteralPath (Join-Path $audioPayloadInfo.dir $f) -Destination (Join-Path $stagedAudioPayloadDir $f) -Force
        }
        Write-Host "  Virtual audio  : $($audioPayloadInfo.inf_file) (source=$($audioPayloadInfo.source), WHQL Valid)"
    } else {
        Write-Host '  Virtual audio  : metadata only (no WHQL payload found; installer will reuse existing virtual sink or guide user)' -ForegroundColor Yellow
    }
}

if (-not [string]::IsNullOrWhiteSpace($WebView2InstallerPath) -and (Test-Path -LiteralPath $WebView2InstallerPath -PathType Leaf)) {
    Copy-Item -LiteralPath $WebView2InstallerPath -Destination (Join-Path $stagingDir 'runtime\webview2') -Force
}

# Compliance guard: ensure NO Tailscale MSI is accidentally bundled
$bundledTailscale = @(Get-ChildItem -LiteralPath $stagingDir -Recurse -Filter '*tailscale*.msi' -ErrorAction SilentlyContinue)
if ($bundledTailscale.Count -gt 0) {
    throw 'COMPLIANCE VIOLATION: Found Tailscale MSI in staging tree. Tailscale is strictly an external prerequisite.'
}

# Step 5: Optional Authenticode signing
if (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) {
    if ($null -eq $signToolPath) { throw 'signtool.exe not found while -SignThumbprint was specified.' }
    Write-Host '[4/6] Signing PrismDesk.exe and PrismDeskService.exe...'
    foreach ($bin in @((Join-Path $stagingDir 'PrismDesk.exe'), (Join-Path $stagingDir 'PrismDeskService.exe'))) {
        & $signToolPath sign /sha1 $SignThumbprint /fd SHA256 /tr $TimestampServer /td SHA256 $bin
        if ($LASTEXITCODE -ne 0) { throw "signtool failed on $bin ($LASTEXITCODE)." }
    }
}

# Step 6: Compile NSIS installer
Write-Host "[5/6] Compiling NSIS single-EXE installer via $makeNsisPath ..."
$nsisArgs = @(
    '/INPUTCHARSET', 'UTF8',
    "/DPRODUCT_VERSION=$Version",
    "/DICON_HASH=$iconHash",
    "/DWEBVIEW2_MODE=$WebView2Mode",
    "/DSTAGING_DIR=$stagingDir",
    "/DOUTPUT_EXE=$outputExe",
    $nsiPath
)
& $makeNsisPath @nsisArgs
if ($LASTEXITCODE -ne 0) { throw "makensis.exe failed with exit code $LASTEXITCODE." }

if (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) {
    Write-Host 'Signing final installer executable...'
    & $signToolPath sign /sha1 $SignThumbprint /fd SHA256 /tr $TimestampServer /td SHA256 $outputExe
    if ($LASTEXITCODE -ne 0) { throw "signtool failed on installer ($LASTEXITCODE)." }
}

Write-Host '[6/6] Generating SHA256SUMS.txt (UTF-8 without BOM)...'
$installerHash = (Get-FileHash -LiteralPath $outputExe -Algorithm SHA256).Hash.ToLowerInvariant()
$desktopHash = (Get-FileHash -LiteralPath (Join-Path $stagingDir 'PrismDesk.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
$serviceHash = (Get-FileHash -LiteralPath (Join-Path $stagingDir 'PrismDeskService.exe') -Algorithm SHA256).Hash.ToLowerInvariant()
$exeLeaf = Split-Path -Leaf $outputExe
$sumsArray = @(
    "$installerHash  $exeLeaf",
    "$desktopHash  PrismDesk.exe",
    "$serviceHash  PrismDeskService.exe"
)
$stagedNetExe = Join-Path $stagingDir 'prismdesk-net.exe'
if (Test-Path -LiteralPath $stagedNetExe -PathType Leaf) {
    $netHash = (Get-FileHash -LiteralPath $stagedNetExe -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumsArray += "$netHash  prismdesk-net.exe"
}
$stagedWintunDll = Join-Path $stagingDir 'wintun.dll'
if (Test-Path -LiteralPath $stagedWintunDll -PathType Leaf) {
    $wintunHash = (Get-FileHash -LiteralPath $stagedWintunDll -Algorithm SHA256).Hash.ToLowerInvariant()
    $sumsArray += "$wintunHash  wintun.dll"
}
$sumsLines = $sumsArray -join "`n"
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText((Join-Path $distDir 'SHA256SUMS.txt'), ($sumsLines + "`n"), $utf8NoBom)

$exeItem = Get-Item -LiteralPath $outputExe
$tagName = "v$Version"
$releaseNotesFile = Join-Path $distDir 'release-notes.md'
$releaseNotesBody = if ([string]::IsNullOrWhiteSpace($releaseNotes)) {
    "PrismDesk $tagName"
} else {
    $releaseNotes
}
[System.IO.File]::WriteAllText($releaseNotesFile, ($releaseNotesBody + "`n"), $utf8NoBom)

$latestManifest = [ordered]@{
    version        = $Version
    tag            = $tagName
    published_at   = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    release_name   = "PrismDesk $tagName"
    release_notes  = $releaseNotes
    release_url    = "https://github.com/$ReleaseRepo/releases/tag/$tagName"
    installer_name = $exeLeaf
    installer_url  = "https://github.com/$ReleaseRepo/releases/download/$tagName/$exeLeaf"
    installer_size = [int64]$exeItem.Length
    sha256         = $installerHash
}
$latestManifestJson = ($latestManifest | ConvertTo-Json -Depth 4) + "`n"
[System.IO.File]::WriteAllText((Join-Path $distDir 'latest.json'), $latestManifestJson, $utf8NoBom)

$exeSizeMb = [Math]::Round($exeItem.Length / 1MB, 2)
Write-Host "Build complete: $outputExe ($exeSizeMb MB)" -ForegroundColor Green
Write-Host "SHA-256: $installerHash"
Write-Host "Update manifest: $(Join-Path $distDir 'latest.json') (release_notes=$($releaseNotes.Length) chars)"
Write-Host "Release notes  : $releaseNotesFile"
