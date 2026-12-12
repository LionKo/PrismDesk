<#
.SYNOPSIS
    One-click local build, NSIS packaging, and GitHub Release publisher for PrismDesk.

.DESCRIPTION
    Builds PrismDesk locally using the portable user-space toolchain (Node + Go + LLVM-MinGW + Rust gnullvm + NSIS)
    with warm incremental caches — typically finishing in 1-2 minutes instead of waiting on cold cloud CI runners,
    while also bundling the local WHQL-signed virtual audio driver when present in Windows DriverStore.

    Pipeline:
      1. Resolve/bump SemVer version across all 8 project manifests (when -Version or -Bump is given).
      2. Verify CHANGELOG.md contains a release-notes section for v<Version>.
      3. Run verification tests (TypeScript + Rust workspace unit tests, unless -SkipTests).
      4. Build Vite frontend, Go core-net (prismdesk-net.exe + wintun.dll), and Rust release binaries
         (prismdesk.exe + prismdesk-service.exe in a single Cargo graph).
      5. Package single-EXE NSIS installer + SHA256SUMS.txt + latest.json + release-notes.md.
      6. Unless -BuildOnly: commit & push to origin, upload all release assets as a draft GitHub Release,
         then atomically publish it (preventing tag-triggered GitHub Actions from racing/overwriting assets)
         and fetch the new tag locally.

.EXAMPLE
    # Publish the version currently declared in src-tauri/tauri.conf.json
    .\scripts\release-local.ps1

.EXAMPLE
    # Auto-bump patch version (e.g. 0.1.13 -> 0.1.14), build, and publish GitHub Release
    .\scripts\release-local.ps1 -Bump patch

.EXAMPLE
    # Build installer locally without git commit/push or GitHub upload
    .\scripts\release-local.ps1 -BuildOnly

.EXAMPLE
    # Fast rebuild & publish, skipping Go rebuild and installing locally afterwards
    .\scripts\release-local.ps1 -SkipGoBuild -InstallLocal
#>

[CmdletBinding()]
param(
    [string]$Version = '',

    [ValidateSet('', 'patch', 'minor', 'major')]
    [string]$Bump = '',

    [string]$ReleaseRepo = 'LionKo/PrismDesk',

    [string]$CommitMessage = '',

    [switch]$SkipTests,

    [switch]$SkipGoBuild,

    [switch]$BuildOnly,

    [switch]$NoCommit,

    [switch]$InstallLocal,

    [switch]$AllowEmptyNotes,

    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$totalSw = [System.Diagnostics.Stopwatch]::StartNew()
$repoRoot = Split-Path -Parent $PSScriptRoot
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-Step {
    param([string]$Message)
    $elapsed = [Math]::Round($totalSw.Elapsed.TotalSeconds, 1)
    Write-Host "`n[$elapsed s] ==> $Message" -ForegroundColor Cyan
}

function Get-GhReleaseState {
    param(
        [string]$Tag,
        [string]$Repo
    )
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $raw = & gh release view $Tag --repo $Repo --json isDraft 2>$null
        if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace(($raw -join ''))) {
            return 'none'
        }
        $obj = ($raw -join "`n") | ConvertFrom-Json
        if ($obj.isDraft) { return 'draft' }
        return 'published'
    } finally {
        $ErrorActionPreference = $prevEap
    }
}

function Invoke-NativeQuiet {
    param(
        [string]$FilePath,
        [string[]]$Arguments = @()
    )
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $FilePath @Arguments 2>&1 | Out-Null
        return $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
}

function Invoke-Checked {
    param(
        [string]$FilePath,
        [string[]]$Arguments = @(),
        [string]$Description = ''
    )
    if (-not [string]::IsNullOrWhiteSpace($Description)) {
        Write-Host "  $Description" -ForegroundColor DarkGray
    }
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & $FilePath @Arguments
        $code = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    if ($code -ne 0) {
        throw "Command failed (exit=$code): $FilePath $($Arguments -join ' ')"
    }
}

function Get-CurrentVersion {
    $tauriConfPath = Join-Path $repoRoot 'src-tauri\tauri.conf.json'
    $conf = Get-Content -LiteralPath $tauriConfPath -Raw -Encoding UTF8 | ConvertFrom-Json
    return ([string]$conf.version).Trim()
}

function Step-SemVer {
    param(
        [string]$BaseVersion,
        [string]$Kind
    )
    if ($BaseVersion -notmatch '^(\d+)\.(\d+)\.(\d+)$') {
        throw "Cannot bump non-numeric SemVer '$BaseVersion'. Specify -Version explicitly."
    }
    $maj = [int]$Matches[1]
    $min = [int]$Matches[2]
    $pat = [int]$Matches[3]
    switch ($Kind) {
        'major' { return "$($maj + 1).0.0" }
        'minor' { return "$maj.$($min + 1).0" }
        'patch' { return "$maj.$min.$($pat + 1)" }
        default { return $BaseVersion }
    }
}

function Update-ProjectVersionFiles {
    param([string]$TargetVersion)

    $targets = @(
        @{ Path = 'package.json'; Pattern = '("version"\s*:\s*")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'src-tauri\tauri.conf.json'; Pattern = '("version"\s*:\s*")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'src-tauri\Cargo.toml'; Pattern = '(?m)^(version\s*=\s*")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'core-client\Cargo.toml'; Pattern = '(?m)^(version\s*=\s*")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'core-host\Cargo.toml'; Pattern = '(?m)^(version\s*=\s*")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'core-opus\Cargo.toml'; Pattern = '(?m)^(version\s*=\s*")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'installer\build-installer.ps1'; Pattern = "(\`$Version\s*=\s*')[^']+(')"; Replacement = "`${1}$TargetVersion`${2}" },
        @{ Path = 'installer\prismdesk.nsi'; Pattern = '(!define\s+PRODUCT_VERSION\s+")[^"]+(")'; Replacement = "`${1}$TargetVersion`${2}" }
    )

    foreach ($t in $targets) {
        $fullPath = Join-Path $repoRoot $t.Path
        if (-not (Test-Path -LiteralPath $fullPath -PathType Leaf)) {
            throw "Expected version file not found: $fullPath"
        }
        $orig = [System.IO.File]::ReadAllText($fullPath, [System.Text.Encoding]::UTF8)
        $updated = [Regex]::Replace($orig, $t.Pattern, $t.Replacement, 1)
        if ($updated -ne $orig) {
            [System.IO.File]::WriteAllText($fullPath, $updated, $utf8NoBom)
            Write-Host "  Updated $($t.Path) -> $TargetVersion" -ForegroundColor Green
        }
    }
}

function Test-ChangelogHasVersion {
    param([string]$TargetVersion)
    $changelogPath = Join-Path $repoRoot 'CHANGELOG.md'
    if (-not (Test-Path -LiteralPath $changelogPath -PathType Leaf)) {
        return $false
    }
    $escaped = [Regex]::Escape($TargetVersion)
    $lines = [System.IO.File]::ReadAllLines($changelogPath, [System.Text.Encoding]::UTF8)
    foreach ($line in $lines) {
        if ($line -imatch "^##\s+\[v?$escaped\]") {
            return $true
        }
    }
    return $false
}

Push-Location $repoRoot
try {
    # 1. Resolve target version
    $currentVersion = Get-CurrentVersion
    if (-not [string]::IsNullOrWhiteSpace($Version) -and -not [string]::IsNullOrWhiteSpace($Bump)) {
        throw 'Specify either -Version or -Bump, not both.'
    }

    if (-not [string]::IsNullOrWhiteSpace($Version)) {
        $targetVersion = $Version.Trim().TrimStart('v', 'V')
    } elseif (-not [string]::IsNullOrWhiteSpace($Bump)) {
        $targetVersion = Step-SemVer -BaseVersion $currentVersion -Kind $Bump
    } else {
        $targetVersion = $currentVersion
    }

    if ($targetVersion -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') {
        throw "Invalid SemVer version: '$targetVersion'"
    }
    $tagName = "v$targetVersion"
    $isPrerelease = $targetVersion.Contains('-')

    Write-Host "==========================================================" -ForegroundColor Cyan
    Write-Host "  PrismDesk Local One-Click Release ($tagName)" -ForegroundColor Cyan
    Write-Host "  Current: v$currentVersion -> Target: $tagName | Repo: $ReleaseRepo" -ForegroundColor Cyan
    Write-Host "  Mode   : $(if ($BuildOnly) { 'BuildOnly (no git push / release)' } else { 'Build + Commit/Push + GitHub Release' })" -ForegroundColor Cyan
    Write-Host "==========================================================" -ForegroundColor Cyan

    if ($DryRun) {
        $hasNotes = Test-ChangelogHasVersion -TargetVersion $targetVersion
        $plan = [ordered]@{
            status             = 'dry_run'
            current_version    = $currentVersion
            target_version     = $targetVersion
            tag                = $tagName
            prerelease         = $isPrerelease
            changelog_ready    = $hasNotes
            skip_tests         = [bool]$SkipTests
            skip_go_build      = [bool]$SkipGoBuild
            build_only         = [bool]$BuildOnly
            no_commit          = [bool]$NoCommit
            install_local      = [bool]$InstallLocal
            release_repo       = $ReleaseRepo
        }
        Write-Output ($plan | ConvertTo-Json -Depth 4)
        exit 0
    }

    # 2. Check CHANGELOG.md before spending build time
    if (-not $AllowEmptyNotes -and -not (Test-ChangelogHasVersion -TargetVersion $targetVersion)) {
        throw "CHANGELOG.md does not contain a '## [$tagName]' section. Add release notes first or pass -AllowEmptyNotes."
    }

    # 3. Pre-flight check gh auth & release uniqueness (when publishing)
    if (-not $BuildOnly) {
        Write-Step "Pre-flight checking GitHub CLI auth and existing release $tagName..."
        if (-not (Get-Command gh -ErrorAction SilentlyContinue)) {
            throw 'GitHub CLI (gh) not found on PATH. Install gh or pass -BuildOnly.'
        }
        if ((Invoke-NativeQuiet -FilePath 'gh' -Arguments @('auth', 'status')) -ne 0) {
            throw 'GitHub CLI is not authenticated. Run "gh auth login" first.'
        }
        $existingState = Get-GhReleaseState -Tag $tagName -Repo $ReleaseRepo
        if ($existingState -eq 'published') {
            throw "Release $tagName is already published on $ReleaseRepo! Bump the version (e.g. -Bump patch) instead."
        } elseif ($existingState -eq 'draft') {
            Write-Host "  Found leftover draft release for $tagName; will replace it after build." -ForegroundColor Yellow
        }
    }

    # 4. Sync version files if needed
    if ($targetVersion -ne $currentVersion) {
        Write-Step "Bumping project manifests from $currentVersion to $targetVersion..."
        Update-ProjectVersionFiles -TargetVersion $targetVersion
    }

    # 5. Activate portable local toolchain
    Write-Step 'Activating portable local build toolchain (dev-env.ps1 + Go + NSIS)...'
    $devEnvScript = Join-Path $repoRoot 'scripts\dev-env.ps1'
    if (Test-Path -LiteralPath $devEnvScript -PathType Leaf) {
        . $devEnvScript
    }
    $goBin = Join-Path $env:LOCALAPPDATA 'PrismDesk-Toolchain\go\bin'
    if (Test-Path -LiteralPath (Join-Path $goBin 'go.exe') -PathType Leaf) {
        $env:PATH = "$goBin;$env:PATH"
    }

    # 6. Run automated tests
    if (-not $SkipTests) {
        Write-Step 'Running frontend typecheck & Rust workspace unit tests...'
        Invoke-Checked -FilePath 'npm.cmd' -Arguments @('run', 'typecheck') -Description 'TypeScript check (tsc --noEmit)'
        Invoke-Checked -FilePath 'cargo.exe' -Arguments @(
            'test', '--workspace', '--lib',
            '--target', 'x86_64-pc-windows-gnullvm'
        ) -Description 'Rust workspace library unit tests'
    } else {
        Write-Host '  Skipping unit tests (-SkipTests).' -ForegroundColor Yellow
    }

    # 7. Build frontend bundle (Vite)
    Write-Step 'Building Vite frontend bundle (npm run build)...'
    Invoke-Checked -FilePath 'npm.cmd' -Arguments @('run', 'build')

    # 8. Build Go embedded network engine (core-net)
    $netExePath = Join-Path $repoRoot 'core-net\prismdesk-net.exe'
    $wintunPath = Join-Path $repoRoot 'core-net\wintun.dll'
    if ($SkipGoBuild -and (Test-Path -LiteralPath $netExePath -PathType Leaf) -and (Test-Path -LiteralPath $wintunPath -PathType Leaf)) {
        Write-Step 'Reusing existing core-net/prismdesk-net.exe and core-net/wintun.dll (-SkipGoBuild)...'
    } else {
        Write-Step 'Building embedded Go network engine (core-net/build.ps1)...'
        Invoke-Checked -FilePath 'powershell.exe' -Arguments @(
            '-NoProfile', '-ExecutionPolicy', 'Bypass',
            '-File', (Join-Path $repoRoot 'core-net\build.ps1')
        )
    }

    # 9. Single-graph Cargo release build for PrismDesk.exe + prismdesk-service.exe
    Write-Step 'Building Rust release binaries (prismdesk.exe + prismdesk-service.exe in single Cargo graph)...'
    Invoke-Checked -FilePath 'cargo.exe' -Arguments @(
        'build', '--release',
        '--target', 'x86_64-pc-windows-gnullvm',
        '-p', 'prismdesk',
        '-p', 'prismdesk-host',
        '--bin', 'prismdesk',
        '--bin', 'prismdesk-service',
        '--features', 'tauri/custom-protocol'
    )

    $releaseDir = Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release'
    $desktopExe = Join-Path $releaseDir 'prismdesk.exe'
    $serviceExe = Join-Path $releaseDir 'prismdesk-service.exe'
    $webview2Dll = Join-Path $releaseDir 'WebView2Loader.dll'
    foreach ($reqBin in @($desktopExe, $serviceExe, $webview2Dll, $netExePath, $wintunPath)) {
        if (-not (Test-Path -LiteralPath $reqBin -PathType Leaf)) {
            throw "Required built artifact missing: $reqBin"
        }
    }

    # Sync core-net sibling binaries into release dir for local testing
    Copy-Item -LiteralPath $netExePath -Destination (Join-Path $releaseDir 'prismdesk-net.exe') -Force
    Copy-Item -LiteralPath $wintunPath -Destination (Join-Path $releaseDir 'wintun.dll') -Force

    # 10. Package single-EXE NSIS installer, SHA256SUMS.txt, latest.json, release-notes.md
    Write-Step "Packaging NSIS installer & update manifest for $tagName..."
    $installerArgs = @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass',
        '-File', (Join-Path $repoRoot 'installer\build-installer.ps1'),
        '-Version', $targetVersion,
        '-ReleaseRepo', $ReleaseRepo,
        '-SkipNativeBuild'
    )
    if ($SkipTests) {
        $installerArgs += '-SkipTests'
    }
    Invoke-Checked -FilePath 'powershell.exe' -Arguments $installerArgs

    $distDir = Join-Path $repoRoot 'installer\dist'
    $setupExe = Join-Path $distDir "PrismDesk-Setup-$targetVersion-x64.exe"
    $shaSums = Join-Path $distDir 'SHA256SUMS.txt'
    $latestJson = Join-Path $distDir 'latest.json'
    $releaseNotesFile = Join-Path $distDir 'release-notes.md'
    $bomFile = Join-Path $repoRoot 'installer\BOM.md'

    $releaseAssets = @(
        $setupExe,
        $shaSums,
        $latestJson,
        $desktopExe,
        $serviceExe,
        $netExePath,
        $wintunPath,
        $bomFile
    )
    if (-not $BuildOnly -or [Security.Cryptography.CngKey]::Exists('PrismDesk.Release.RSA.v1')) {
        & (Join-Path $repoRoot 'scripts\sign-release.ps1') -Installer $setupExe
        $releaseAssets += "$setupExe.sig"
    }
    foreach ($asset in $releaseAssets) {
        if (-not (Test-Path -LiteralPath $asset -PathType Leaf)) {
            throw "Expected release asset missing: $asset"
        }
    }

    # 11. Commit, push, and publish GitHub Release (unless -BuildOnly)
    if (-not $BuildOnly) {
        $branch = (& git branch --show-current).Trim()
        if ([string]::IsNullOrWhiteSpace($branch)) {
            throw 'Detached HEAD detected. Checkout a branch (e.g. main) before publishing.'
        }

        if (-not $NoCommit) {
            $porcelain = & git status --porcelain
            if (-not [string]::IsNullOrWhiteSpace(($porcelain -join ''))) {
                Write-Step "Committing release changes on branch '$branch'..."
                $msg = if ([string]::IsNullOrWhiteSpace($CommitMessage)) {
                    "release: PrismDesk $tagName"
                } else {
                    $CommitMessage
                }
                Invoke-Checked -FilePath 'git' -Arguments @('add', '-A')
                Invoke-Checked -FilePath 'git' -Arguments @('commit', '-m', $msg)
            } else {
                Write-Step "Working tree already clean on branch '$branch'; skipping commit."
            }
        }

        Write-Step "Pushing branch '$branch' to origin..."
        Invoke-Checked -FilePath 'git' -Arguments @('push', 'origin', $branch)
        $headSha = (& git rev-parse HEAD).Trim()

        # Remove any stale draft release for this tag before creating fresh draft
        if ((Get-GhReleaseState -Tag $tagName -Repo $ReleaseRepo) -eq 'draft') {
            Write-Host "  Cleaning up previous draft release $tagName..." -ForegroundColor Yellow
            Invoke-Checked -FilePath 'gh' -Arguments @('release', 'delete', $tagName, '--repo', $ReleaseRepo, '--yes')
        }

        Write-Step "Uploading 9 assets to draft GitHub Release $tagName (race-free against cloud CI)..."
        $ghCreateArgs = @(
            'release', 'create', $tagName
        ) + $releaseAssets + @(
            '--repo', $ReleaseRepo,
            '--draft',
            '--target', $headSha,
            '--title', "PrismDesk $tagName",
            '--notes-file', $releaseNotesFile
        )
        if ($isPrerelease) {
            $ghCreateArgs += '--prerelease'
        }
        Invoke-Checked -FilePath 'gh' -Arguments $ghCreateArgs

        Write-Step "Atomically publishing GitHub Release $tagName and syncing tag locally..."
        Invoke-Checked -FilePath 'gh' -Arguments @(
            'release', 'edit', $tagName,
            '--repo', $ReleaseRepo,
            '--draft=false'
        )
        [void](Invoke-NativeQuiet -FilePath 'git' -Arguments @('fetch', '--tags', 'origin'))

        $releaseUrl = "https://github.com/$ReleaseRepo/releases/tag/$tagName"
        Write-Host "`nPublished successfully: $releaseUrl" -ForegroundColor Green
    }

    # 12. Optional local install
    if ($InstallLocal) {
        Write-Step "Launching local installer $setupExe ..."
        Start-Process -FilePath $setupExe
    }

    $totalSecs = [Math]::Round($totalSw.Elapsed.TotalSeconds, 1)
    Write-Host "`n==========================================================" -ForegroundColor Green
    Write-Host "  PrismDesk $tagName local release finished in ${totalSecs}s!" -ForegroundColor Green
    Write-Host "  Installer : $setupExe" -ForegroundColor Green
    Write-Host "  Manifest  : $latestJson" -ForegroundColor Green
    Write-Host "==========================================================" -ForegroundColor Green
} finally {
    Pop-Location
}
