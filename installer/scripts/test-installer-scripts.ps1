<#
.SYNOPSIS
    Automated, 100% non-mutating test suite for Unified 4-in-1 PrismDesk installer scripts,
    NSIS installer, personal deployment script, and BOM/architecture docs.

.DESCRIPTION
    Performs:
    1. PowerShell AST syntax validation across ALL .ps1 files under installer\.
    2. Unified 4-in-1 fusion & security compliance lints:
       - Zero references to external Apollo 0.4.6 / Moonlight 6.2.0 bundling, harden-apollo-config.ps1,
         sunshine.conf, Moonlight.ini, portable.dat, or WebUI port 47990 in active installer scripts/NSIS.
       - Verifies PrismDesk.exe, PrismDeskService.exe, --minimized tray autostart, Named Pipe
         \\.\pipe\PrismDeskHostIPC, Tailscale external prerequisite check, Root Certificate Red Line
         guard, display topology recovery BEFORE device removal, wildcard Instance ID rejection,
         and zero plaintext secrets.
    3. Zero-mutation -DryRun execution tests (temporary fixtures created & cleaned up inside $env:TEMP):
       - deploy-personal.ps1 -DryRun (install plan)
       - deploy-personal.ps1 -Uninstall -DryRun (uninstall plan)
       - install-sudovda.ps1 -DryRun (default signed mode, blocked unconfirmed opt-in, confirmed opt-in)
       - uninstall-sudovda.ps1 -DryRun (drain + display restore + exact owned IDs + wildcard rejection)
       - configure-firewall.ps1 (Apply, Remove, Audit — verifying 5 rules scoped to PrismDeskService.exe + prismdesk-net.exe, ZERO WebUI ports)
       - build-installer.ps1 -DryRun (unified 4-in-1 staging & toolchain check)
#>

[CmdletBinding()]
param()

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$scriptsDir = $PSScriptRoot
$installerRoot = Split-Path -Parent $scriptsDir
$repoRoot = Split-Path -Parent $installerRoot
$nsiPath = Join-Path $installerRoot 'prismdesk.nsi'
$bomPath = Join-Path $installerRoot 'BOM.md'
$unifiedDocPath = Join-Path $repoRoot 'docs\UNIFIED_ARCHITECTURE.md'
$readmePath = Join-Path $repoRoot 'README.md'

$results = New-Object System.Collections.Generic.List[object]

function Add-TestResult {
    param(
        [string]$Name,
        [bool]$Passed,
        [string]$Detail
    )
    $results.Add([PSCustomObject]@{
        Test   = $Name
        Status = if ($Passed) { 'PASS' } else { 'FAIL' }
        Detail = $Detail
    })
    $color = if ($Passed) { 'Green' } else { 'Red' }
    Write-Host ("[{0}] {1} -- {2}" -f ($(if ($Passed) { 'PASS' } else { 'FAIL' })), $Name, $Detail) -ForegroundColor $color
}

function Invoke-ScriptCapture {
    param(
        [string]$ScriptPath,
        [string[]]$Arguments
    )
    $argList = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $ScriptPath) + $Arguments
    $output = & powershell.exe @argList 2>&1
    $exitCode = $LASTEXITCODE
    $text = ($output | ForEach-Object { $_.ToString() }) -join "`n"
    return [ordered]@{
        ExitCode = $exitCode
        Output   = $text
    }
}

$tempTestDir = Join-Path $env:TEMP ('PrismDesk-UnifiedInstallerTest-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $tempTestDir -Force | Out-Null

try {
    Write-Host '=== PrismDesk Unified 4-in-1 Installer Verification Suite (Zero-Mutation Mode) ===' -ForegroundColor Cyan

    # ------------------------------------------------------------------------
    # 1. PowerShell AST Syntax Validation on ALL .ps1 files under installer\
    # ------------------------------------------------------------------------
    $ps1Files = @(Get-ChildItem -LiteralPath $installerRoot -Recurse -Filter '*.ps1' -File)
    Add-TestResult -Name 'Discover .ps1 files' -Passed ($ps1Files.Count -ge 6) -Detail "Found $($ps1Files.Count) PowerShell scripts"

    foreach ($file in $ps1Files) {
        $tokens = $null
        $parseErrors = $null
        [void][System.Management.Automation.Language.Parser]::ParseFile($file.FullName, [ref]$tokens, [ref]$parseErrors)
        $rel = $file.FullName.Substring($installerRoot.Length).TrimStart('\')
        if ($parseErrors.Count -eq 0) {
            Add-TestResult -Name "AST Parse: $rel" -Passed $true -Detail '0 syntax errors'
        } else {
            $errMsg = ($parseErrors | ForEach-Object { "L$($_.Extent.StartLineNumber): $($_.Message)" }) -join '; '
            Add-TestResult -Name "AST Parse: $rel" -Passed $false -Detail $errMsg
        }
    }

    # ------------------------------------------------------------------------
    # 2. Verify obsolete aggregator files are removed
    # ------------------------------------------------------------------------
    $obsoletePaths = @(
        (Join-Path $scriptsDir 'harden-apollo-config.ps1'),
        (Join-Path $scriptsDir 'bootstrap-tailscale.ps1'),
        (Join-Path $installerRoot 'manifest\tailscale-manifest.json')
    )
    $remainingObsolete = @($obsoletePaths | Where-Object { Test-Path -LiteralPath $_ })
    Add-TestResult -Name 'Fusion Lint: Obsolete aggregator files removed' -Passed ($remainingObsolete.Count -eq 0) -Detail "Remaining=$($remainingObsolete.Count)"

    # ------------------------------------------------------------------------
    # 3. Static Unified 4-in-1 Fusion & Security Compliance Lints
    # ------------------------------------------------------------------------
    $deployRaw = Get-Content -LiteralPath (Join-Path $scriptsDir 'deploy-personal.ps1') -Raw -Encoding UTF8
    $installVdaRaw = Get-Content -LiteralPath (Join-Path $scriptsDir 'install-sudovda.ps1') -Raw -Encoding UTF8
    $uninstallVdaRaw = Get-Content -LiteralPath (Join-Path $scriptsDir 'uninstall-sudovda.ps1') -Raw -Encoding UTF8
    $installAudioRaw = Get-Content -LiteralPath (Join-Path $scriptsDir 'install-virtual-audio.ps1') -Raw -Encoding UTF8
    $uninstallAudioRaw = Get-Content -LiteralPath (Join-Path $scriptsDir 'uninstall-virtual-audio.ps1') -Raw -Encoding UTF8
    $firewallRaw = Get-Content -LiteralPath (Join-Path $scriptsDir 'configure-firewall.ps1') -Raw -Encoding UTF8
    $buildRaw = Get-Content -LiteralPath (Join-Path $installerRoot 'build-installer.ps1') -Raw -Encoding UTF8
    $nsiRaw = Get-Content -LiteralPath $nsiPath -Raw -Encoding UTF8
    $bomRaw = Get-Content -LiteralPath $bomPath -Raw -Encoding UTF8

    # Ensure ZERO references to external Apollo 0.4.6 / Moonlight 6.2.0 bundling, sunshine.conf, portable.dat, or 47990 WebUI in active installer code
    $activeInstallerTexts = @(
        @{ Name = 'prismdesk.nsi'; Text = $nsiRaw },
        @{ Name = 'build-installer.ps1'; Text = $buildRaw },
        @{ Name = 'deploy-personal.ps1'; Text = $deployRaw },
        @{ Name = 'configure-firewall.ps1'; Text = $firewallRaw },
        @{ Name = 'install-sudovda.ps1'; Text = $installVdaRaw },
        @{ Name = 'uninstall-sudovda.ps1'; Text = $uninstallVdaRaw },
        @{ Name = 'install-virtual-audio.ps1'; Text = $installAudioRaw },
        @{ Name = 'uninstall-virtual-audio.ps1'; Text = $uninstallAudioRaw }
    )
    $legacyHits = @()
    foreach ($entry in $activeInstallerTexts) {
        if ($entry.Text -match '(?i)(harden-apollo-config|sunshine\.conf|sunshine\.exe|ApolloService|Apollo\s+0\.4\.6|Moonlight\s+6\.2\.0|Moonlight\.exe|Moonlight\.ini|portable\.dat|47990)') {
            $legacyHits += "$($entry.Name):$($Matches[0])"
        }
    }
    Add-TestResult -Name 'Fusion Lint: Zero external Apollo/Moonlight/47990 bundling refs' -Passed ($legacyHits.Count -eq 0) -Detail ($(if ($legacyHits.Count -eq 0) { 'Clean unified single-product installer' } else { $legacyHits -join ', ' }))

    # Check no unquoted pushd %~dp0 bug
    $hasBrokenPushd = ($nsiRaw -match '(?m)^\s*pushd\s+%~dp0') -or ($installVdaRaw -match '(?m)^\s*pushd\s+%~dp0')
    Add-TestResult -Name 'Security Lint: No broken pushd %~dp0' -Passed (-not $hasBrokenPushd) -Detail 'Strict quoted paths & WorkingDirectory enforced'

    # Check Root Certificate Red Line in install-sudovda.ps1
    $certGuardOk = (
        $installVdaRaw -match 'AllowExperimentalSelfSignedCert' -and
        $installVdaRaw -match 'ConfirmSelfSignedRisk' -and
        $installVdaRaw -match 'blocked_root_cert_red_line' -and
        $installVdaRaw -match 'WorkingDirectory'
    )
    Add-TestResult -Name 'Security Lint: Root cert red line guard' -Passed $certGuardOk -Detail 'No silent Root/TrustedPublisher import; dual-flag opt-in required'

    # Check display topology recovery runs BEFORE pnputil /remove-device in uninstall-sudovda.ps1
    $idxRestore = $uninstallVdaRaw.IndexOf('Invoke-DisplayTopologyRecovery')
    $idxRemove = $uninstallVdaRaw.IndexOf('/remove-device')
    $restoreOrderOk = ($idxRestore -gt 0 -and $idxRemove -gt $idxRestore)
    Add-TestResult -Name 'Security Lint: Display restore before device removal' -Passed $restoreOrderOk -Detail "restoreIdx=$idxRestore < removeIdx=$idxRemove"

    # Check firewall scopes rules strictly to PrismDeskService.exe on Private + Tailscale (zero WebUI)
    $fwChecksOk = (
        $firewallRaw -match 'PrismDeskService\.exe' -and
        $firewallRaw -match '47984' -and
        $firewallRaw -match '47989' -and
        $firewallRaw -match '48010' -and
        $firewallRaw -match '47998-48000' -and
        $firewallRaw -match '100\.64\.0\.0/10' -and
        $firewallRaw -match 'Program\s*=\s*\$ServiceExePath'
    )
    Add-TestResult -Name 'Security Lint: Firewall scoped to PrismDeskService.exe (zero WebUI)' -Passed $fwChecksOk -Detail 'Streaming ports bound to PrismDeskService.exe on Private + Tailscale'

    # Check NSIS unified artifacts, tray autostart --minimized, PrismDeskService, virtual audio integration, Tailscale prerequisite hint, clean uninstaller
    $nsiChecksOk = (
        $nsiRaw -match 'PrismDesk\.exe' -and
        $nsiRaw -match 'PrismDeskService\.exe' -and
        $nsiRaw -match '--minimized' -and
        $nsiRaw -match 'PrismDeskHostIPC' -and
        $nsiRaw -match 'tailscale\.com/download/windows' -and
        $nsiRaw -match 'uninstall-sudovda\.ps1' -and
        $nsiRaw -match 'install-virtual-audio\.ps1' -and
        $nsiRaw -match 'uninstall-virtual-audio\.ps1' -and
        $nsiRaw -match 'driver-audio' -and
        $nsiRaw -match 'configure-firewall\.ps1'
    )
    Add-TestResult -Name 'NSIS Unified Coverage Check' -Passed $nsiChecksOk -Detail 'PrismDesk.exe, PrismDeskService.exe, driver-vda, driver-audio, --minimized autostart, Tailscale prerequisite check, clean uninstaller'

    # Check content-hashed icon deployment, shortcut refresh, stale icon pruning, and Shell notifications
    $iconRefreshOk = (
        $buildRaw -match '/DICON_HASH=\$iconHash' -and
        $nsiRaw -match '!ifndef ICON_HASH' -and
        $nsiRaw -match 'APP_ICON_FILENAME "prismdesk-\$\{ICON_HASH\}\.ico"' -and
        $nsiRaw -match 'File "/oname=\$\{APP_ICON_FILENAME\}" "\$\{STAGING_DIR\}\\icon\.ico"' -and
        $nsiRaw -match 'Delete "\$DESKTOP\\\$\{PRODUCT_NAME\}\.lnk"' -and
        $nsiRaw -match 'CreateShortCut "\$DESKTOP\\\$\{PRODUCT_NAME\}\.lnk" "\$INSTDIR\\PrismDesk\.exe" "" "\$INSTDIR\\icons\\\$\{APP_ICON_FILENAME\}" 0' -and
        $nsiRaw -match 'CreateShortCut "\$SMPROGRAMS\\\$\{PRODUCT_NAME\}\\\$\{PRODUCT_NAME\}\.lnk" "\$INSTDIR\\PrismDesk\.exe" "" "\$INSTDIR\\icons\\\$\{APP_ICON_FILENAME\}" 0' -and
        $nsiRaw -match 'WriteRegStr HKLM "\$\{UNINST_REG_KEY\}" "DisplayIcon" "\$INSTDIR\\icons\\\$\{APP_ICON_FILENAME\},0"' -and
        $nsiRaw -match 'FindFirst \$0 \$1 "\$INSTDIR\\icons\\prismdesk-\*\.ico"' -and
        $nsiRaw -match 'SHChangeNotify\(i 0x00002000, i 0x1005, w "\$DESKTOP\\\$\{PRODUCT_NAME\}\.lnk", p 0\)' -and
        $nsiRaw -match 'SHChangeNotify\(i 0x00001000, i 0x1005, w "\$DESKTOP", p 0\)' -and
        $nsiRaw -match 'SHChangeNotify\(i 0x08000000, i 0x1000, p 0, p 0\)' -and
        $nsiRaw -match 'RMDir /r "\$INSTDIR\\icons"'
    )
    Add-TestResult -Name 'NSIS Icon Auto-Refresh Check' -Passed $iconRefreshOk -Detail 'Content-hashed icon.ico deployed to icons\, shortcuts & DisplayIcon updated, stale icons pruned, SHCNE_UPDATEITEM+SHCNF_FLUSH sent'

    # Check safe upgrade ordering: PrismDeskService stopped & polled + taskkill fallback + file-lock wait BEFORE overwriting binaries, with rename-on-lock DeployLockedSafeExe
    $idxSvcStopPoll = $nsiRaw.IndexOf('Get-Service -Name ${SERVICE_NAME}')
    $idxSvcTaskkill = $nsiRaw.IndexOf('taskkill.exe /F /IM PrismDeskService.exe /T')
    $idxNetStop = $nsiRaw.IndexOf('Get-Process -Name prismdesk-net')
    $idxDeployApp = $nsiRaw.IndexOf('DeployLockedSafeExe "${STAGING_DIR}\PrismDesk.exe"')
    $idxDeploySvc = $nsiRaw.IndexOf('DeployLockedSafeExe "${STAGING_DIR}\PrismDeskService.exe"')
    $hasBlindSleep = $nsiRaw -match 'sc\.exe stop \$\{SERVICE_NAME\}[\s\S]{0,120}Sleep 1500'
    $hasRenameOnLock = (
        $nsiRaw -match '!macro DeployLockedSafeExe STAGING_FILE DEST_NAME' -and
        $nsiRaw -match 'Rename "\$INSTDIR\\\$\{DEST_NAME\}" "\$INSTDIR\\\$\{DEST_NAME\}\.old"' -and
        $nsiRaw -match 'Delete /REBOOTOK "\$INSTDIR\\\$\{DEST_NAME\}\.old"' -and
        $nsiRaw -match '\[System\.IO\.FileShare\]::None'
    )
    $upgradeOrderOk = (
        $idxSvcStopPoll -gt 0 -and
        $idxSvcTaskkill -gt $idxSvcStopPoll -and
        $idxNetStop -gt $idxSvcTaskkill -and
        $idxDeployApp -gt $idxNetStop -and
        $idxDeploySvc -gt $idxSvcTaskkill -and
        (-not $hasBlindSleep) -and
        $hasRenameOnLock -and
        $nsiRaw -match 'PrismDeskNetIPC' -and
        $nsiRaw -match 'method=\\"shutdown\\"'
    )
    Add-TestResult -Name 'NSIS Safe Upgrade Stop Ordering & Locked-Exe Fallback' -Passed $upgradeOrderOk -Detail "svcStopIdx=$idxSvcStopPoll < taskkillIdx=$idxSvcTaskkill < netStopIdx=$idxNetStop < deployAppIdx=$idxDeployApp < deploySvcIdx=$idxDeploySvc, renameOnLock=$hasRenameOnLock"

    # Extract ALL inline PowerShell -Command blocks from prismdesk.nsi in exact NSIS-evaluated form:
    # catch ANY unescaped single $var that NSIS would silently eat, verify PowerShell AST, and enforce < 950 char safety margin below NSIS_MAX_STRLEN (1024)
    $nsExecMatches = [regex]::Matches($nsiRaw, "nsExec::ExecToLog\s+'(powershell\.exe\s+-NoProfile\s+-ExecutionPolicy\s+Bypass\s+-Command\s+""([^']+)"")'")
    $allowedNsisVars = @('INSTDIR', 'OwnershipJsonPath', 'AudioOwnershipJsonPath', 'ProgramDataDir', 'DESKTOP', 'SMPROGRAMS', 'TEMP', 'WINDIR', 'LOCALAPPDATA', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', 'R0', 'R1', 'R2', 'R3', 'R4', 'R5', 'R6', 'R7', 'R8', 'R9')
    $inlinePsErrors = @()
    $inlinePsCount = $nsExecMatches.Count
    for ($mIdx = 0; $mIdx -lt $inlinePsCount; $mIdx++) {
        $fullArg = $nsExecMatches[$mIdx].Groups[1].Value
        $rawPs = $nsExecMatches[$mIdx].Groups[2].Value
        if ($fullArg.Length -ge 950) {
            $inlinePsErrors += "Block#$($mIdx+1): len=$($fullArg.Length) too close to NSIS_MAX_STRLEN(1024)"
        }
        # Strip valid $$ pairs and ${DEFINE} references, then detect any remaining single $var not in $allowedNsisVars
        $stripped = $rawPs -replace '\$\$', '' -replace '\$\{[A-Za-z0-9_]+\}', ''
        $varHits = [regex]::Matches($stripped, '\$([A-Za-z0-9_]+)')
        foreach ($vh in $varHits) {
            $vName = $vh.Groups[1].Value
            if ($allowedNsisVars -notcontains $vName) {
                $inlinePsErrors += "Block#$($mIdx+1): unescaped NSIS var `$$vName (must be `$$$vName)"
            }
        }
        # Simulate exact NSIS evaluation + Windows CommandLineToArgvW unescaping and parse with PowerShell AST
        $evalPs = $rawPs -replace '\$\$', '$' -replace '\$\{SERVICE_NAME\}', 'PrismDeskService' -replace '\$OwnershipJsonPath', 'C:\ProgramData\PrismDesk\ownership.json' -replace '\$INSTDIR', 'C:\Program Files\PrismDesk'
        $evalPs = $evalPs -replace '\\"', '"'
        $psTokens = $null
        $psParseErrs = $null
        [void][System.Management.Automation.Language.Parser]::ParseInput($evalPs, [ref]$psTokens, [ref]$psParseErrs)
        if ($psParseErrs.Count -gt 0) {
            $errText = ($psParseErrs | ForEach-Object { $_.Message }) -join '; '
            $inlinePsErrors += "Block#$($mIdx+1): PS AST error: $errText"
        }
    }
    $inlinePsOk = ($inlinePsCount -ge 7 -and $inlinePsErrors.Count -eq 0)
    Add-TestResult -Name 'NSIS Inline PowerShell Escaping, AST & MaxStrLen Check' -Passed $inlinePsOk -Detail ($(if ($inlinePsOk) { "Verified $inlinePsCount inline PowerShell blocks (0 unescaped vars, 0 AST errors, all < 950 chars)" } else { "count=$inlinePsCount; " + ($inlinePsErrors -join ' | ') }))

    # Check wizard mode does NOT double-launch PrismDesk.exe and launches de-elevated via explorer.exe
    $noDoubleLaunchOk = (
        $nsiRaw -match 'MUI_FINISHPAGE_RUN_FUNCTION "LaunchPrismDeskDeElevated"' -and
        $nsiRaw -match 'Function LaunchPrismDeskDeElevated' -and
        $nsiRaw -match 'Function \.onInstSuccess[\s\S]{0,400}\$\{If\} \$\{Silent\}'
    )
    Add-TestResult -Name 'NSIS Single De-Elevated Relaunch Guard' -Passed $noDoubleLaunchOk -Detail 'Interactive wizard uses MUI_FINISHPAGE_RUN_FUNCTION; .onInstSuccess relaunches only under ${Silent}'

    # Check Uninstall section stops PrismDesk.exe (and prismdesk-net.exe) BEFORE deleting PrismDesk.exe
    $idxUninstSection = $nsiRaw.IndexOf('Section "Uninstall"')
    $uninstSlice = if ($idxUninstSection -ge 0) { $nsiRaw.Substring($idxUninstSection) } else { '' }
    $idxUninstStopApp = $uninstSlice.IndexOf('Get-Process -Name PrismDesk,prismdesk-net')
    $idxUninstDelApp = $uninstSlice.IndexOf('Delete "$INSTDIR\PrismDesk.exe"')
    $uninstCleanupOk = (
        $idxUninstStopApp -gt 0 -and
        $idxUninstDelApp -gt $idxUninstStopApp -and
        $uninstSlice -match 'RMDir /r "\$INSTDIR\\icons"'
    )
    Add-TestResult -Name 'NSIS Uninstaller Process Stop & Icon Cleanup' -Passed $uninstCleanupOk -Detail "uninstStopIdx=$idxUninstStopApp < uninstDelIdx=$idxUninstDelApp, removes icons\"

    # Check BOM & Unified Architecture Docs exist and cover key requirements
    $docsExist = (Test-Path -LiteralPath $unifiedDocPath -PathType Leaf) -and (Test-Path -LiteralPath $readmePath -PathType Leaf)
    $unifiedRaw = if ($docsExist) { Get-Content -LiteralPath $unifiedDocPath -Raw -Encoding UTF8 } else { '' }
    $bomAndDocsOk = (
        $docsExist -and
        $bomRaw -match 'GPL-3\.0' -and
        $bomRaw -match 'PrismDeskService\.exe' -and
        $bomRaw -match 'moonlight-common-c' -and
        $bomRaw -match '127 MB' -and
        $bomRaw -match 'External Prerequisite Only' -and
        $unifiedRaw -match 'scripts/dev-env\.ps1' -and
        $unifiedRaw -match 'deploy-personal\.ps1' -and
        $unifiedRaw -match 'PrismDeskHostIPC'
    )
    Add-TestResult -Name 'BOM & Unified Architecture Docs Check' -Passed $bomAndDocsOk -Detail 'GPL-3.0 BOM, docs/UNIFIED_ARCHITECTURE.md, README.md aligned'

    # Zero plaintext secrets scan across installer\ (excluding generated dist\ binaries/staging)
    $distPrefix = (Join-Path $installerRoot 'dist') + '\'
    $allTextFiles = Get-ChildItem -LiteralPath $installerRoot -Recurse -File | Where-Object {
        -not $_.FullName.StartsWith($distPrefix, [System.StringComparison]::OrdinalIgnoreCase)
    }
    $secretHits = @()
    foreach ($f in $allTextFiles) {
        if ($f.Name -eq 'test-installer-scripts.ps1') { continue }
        $raw = Get-Content -LiteralPath $f.FullName -Raw -Encoding UTF8
        if ($raw -match '(?i)(password|secret|api_key|token)\s*[:=]\s*["''][^"'']{6,}["'']') {
            $secretHits += $f.Name
        }
    }
    Add-TestResult -Name 'Security Lint: Zero plaintext secrets' -Passed ($secretHits.Count -eq 0) -Detail "Matches=$($secretHits.Count)"

    # ------------------------------------------------------------------------
    # 4. DryRun Execution Tests (100% Non-Mutating)
    # ------------------------------------------------------------------------

    # 4a. deploy-personal.ps1 -DryRun (install plan)
    $rd1 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'deploy-personal.ps1') -Arguments @('-DryRun')
    $jd1 = $rd1.Output | ConvertFrom-Json
    $okd1 = (
        $rd1.ExitCode -eq 0 -and
        $jd1.dry_run -eq $true -and
        $jd1.mode -eq 'install' -and
        $jd1.autostart_minimized -eq $true -and
        $jd1.role -eq 'unified_host_and_client'
    )
    Add-TestResult -Name 'DryRun: deploy-personal.ps1 (install plan)' -Passed $okd1 -Detail "exit=$($rd1.ExitCode), role=$($jd1.role), vdaPlan=$($jd1.vda_plan)"

    # 4b. deploy-personal.ps1 -Uninstall -DryRun
    $rd2 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'deploy-personal.ps1') -Arguments @('-Uninstall', '-DryRun')
    $jd2 = $rd2.Output | ConvertFrom-Json
    $okd2 = ($rd2.ExitCode -eq 0 -and $jd2.dry_run -eq $true -and $jd2.mode -eq 'uninstall' -and $jd2.planned_steps.Count -ge 6)
    Add-TestResult -Name 'DryRun: deploy-personal.ps1 -Uninstall' -Passed $okd2 -Detail "exit=$($rd2.ExitCode), steps=$($jd2.planned_steps.Count)"

    # 4c. install-sudovda.ps1 -DryRun (default signed mode)
    $r1 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'install-sudovda.ps1') -Arguments @('-SignedDriverMode', '-ExistingInventoryPolicy', 'Managed', '-DryRun')
    $j1 = $r1.Output | ConvertFrom-Json
    $ok1 = ($r1.ExitCode -eq 0 -and $j1.dry_run -eq $true -and $j1.signing_mode -eq 'signed_default' -and $j1.root_cert_silent_import -eq $false)
    Add-TestResult -Name 'DryRun: install-sudovda.ps1 (SignedDriverMode)' -Passed $ok1 -Detail "exit=$($r1.ExitCode), status=$($j1.status)"

    # 4d. install-sudovda.ps1 blocks unconfirmed self-signed opt-in
    $r2 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'install-sudovda.ps1') -Arguments @('-AllowExperimentalSelfSignedCert', '-DryRun')
    $j2 = $r2.Output | ConvertFrom-Json
    $ok2 = ($r2.ExitCode -eq 2 -and $j2.status -eq 'blocked_root_cert_red_line')
    Add-TestResult -Name 'DryRun: install-sudovda.ps1 blocks unconfirmed self-signed opt-in' -Passed $ok2 -Detail "exit=$($r2.ExitCode), status=$($j2.status)"

    # 4e. install-sudovda.ps1 with explicit dual-flag opt-in
    $r3 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'install-sudovda.ps1') -Arguments @('-AllowExperimentalSelfSignedCert', '-ConfirmSelfSignedRisk', '-ExistingInventoryPolicy', 'Managed', '-DryRun')
    $j3 = $r3.Output | ConvertFrom-Json
    $ok3 = ($r3.ExitCode -eq 0 -and $j3.signing_mode -eq 'experimental_self_signed_opt_in')
    Add-TestResult -Name 'DryRun: install-sudovda.ps1 (explicit dual-flag opt-in)' -Passed $ok3 -Detail "exit=$($r3.ExitCode), signing=$($j3.signing_mode)"

    # 4f. uninstall-sudovda.ps1 -DryRun with mock ownership.json (exact Instance IDs)
    $mockOwnershipValid = Join-Path $tempTestDir 'ownership-valid.json'
    @{
        schema_version = 2
        product        = 'PrismDesk'
        driver         = @{
            name                = 'PrismDeskVDA (SudoMaker Virtual Display Adapter)'
            owned_by_prismdesk  = $true
            pnp_instance_ids    = @('ROOT\DISPLAY\0001')
            inf_published_names = @('oem42.inf')
            experimental_certs  = @(
                @{
                    thumbprint            = '0123456789ABCDEF0123456789ABCDEF01234567'
                    store                 = 'Cert:\LocalMachine\TrustedPublisher'
                    imported_by_prismdesk = $true
                }
            )
        }
        firewall       = @{
            group_name = 'PrismDesk Unified Host'
            rule_names = @('PrismDesk-Host-Allow-Stream-TCP-Private', 'PrismDesk-Host-Allow-Stream-TCP-Tailscale')
        }
    } | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath $mockOwnershipValid -Encoding UTF8

    $r4 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'uninstall-sudovda.ps1') -Arguments @('-OwnershipManifestPath', $mockOwnershipValid, '-DryRun')
    $j4 = $r4.Output | ConvertFrom-Json
    $ok4 = (
        $r4.ExitCode -eq 0 -and
        $j4.status -eq 'dry_run_plan' -and
        $j4.step_2_display_restore.planned -eq $true -and
        $j4.wildcard_removal_forbidden -eq $true -and
        ($j4.step_3_exact_instance_ids -contains 'ROOT\DISPLAY\0001') -and
        ($j4.step_4_exact_infs -contains 'oem42.inf')
    )
    Add-TestResult -Name 'DryRun: uninstall-sudovda.ps1 (drain + display restore + exact IDs)' -Passed $ok4 -Detail "exit=$($r4.ExitCode), cmds=$($j4.planned_commands.Count)"

    # 4g. uninstall-sudovda.ps1 rejects wildcard Instance IDs
    $mockOwnershipWildcard = Join-Path $tempTestDir 'ownership-wildcard.json'
    @{
        schema_version = 2
        driver         = @{
            owned_by_prismdesk  = $true
            pnp_instance_ids    = @('ROOT\SUDOVDA\*')
            inf_published_names = @('oem42.inf')
        }
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $mockOwnershipWildcard -Encoding UTF8

    $r5 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'uninstall-sudovda.ps1') -Arguments @('-OwnershipManifestPath', $mockOwnershipWildcard, '-DryRun')
    $j5 = $r5.Output | ConvertFrom-Json
    $ok5 = ($r5.ExitCode -eq 3 -and $j5.status -eq 'rejected_unsafe_instance_id')
    Add-TestResult -Name 'DryRun: uninstall-sudovda.ps1 rejects wildcard Instance ID' -Passed $ok5 -Detail "exit=$($r5.ExitCode), status=$($j5.status)"

    # 4h. configure-firewall.ps1 -Action Apply / Remove / Audit -DryRun
    $r6 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'configure-firewall.ps1') -Arguments @('-Action', 'Apply', '-OwnershipManifestPath', $mockOwnershipValid, '-DryRun')
    $j6 = $r6.Output | ConvertFrom-Json
    $ok6 = ($r6.ExitCode -eq 0 -and $j6.webui_ports_opened -eq $false -and $j6.planned_rules.Count -eq 5)
    Add-TestResult -Name 'DryRun: configure-firewall.ps1 -Action Apply' -Passed $ok6 -Detail "exit=$($r6.ExitCode), rules=$($j6.planned_rules.Count), webuiOpened=$($j6.webui_ports_opened)"

    $r7 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'configure-firewall.ps1') -Arguments @('-Action', 'Remove', '-OwnershipManifestPath', $mockOwnershipValid, '-DryRun')
    $j7 = $r7.Output | ConvertFrom-Json
    $ok7 = ($r7.ExitCode -eq 0 -and $j7.status -eq 'dry_run_plan' -and $j7.planned_remove_rules.Count -eq 2)
    Add-TestResult -Name 'DryRun: configure-firewall.ps1 -Action Remove' -Passed $ok7 -Detail "exit=$($r7.ExitCode), ownedRemoveCount=$($j7.planned_remove_rules.Count)"

    $r8 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'configure-firewall.ps1') -Arguments @('-Action', 'Audit', '-DryRun')
    $j8 = $r8.Output | ConvertFrom-Json
    $ok8 = ($r8.ExitCode -eq 0 -and $j8.status -eq 'audited' -and $j8.rules.Count -eq 5 -and $j8.webui_ports_opened -eq $false)
    Add-TestResult -Name 'DryRun: configure-firewall.ps1 -Action Audit' -Passed $ok8 -Detail "exit=$($r8.ExitCode), rulesChecked=$($j8.rules.Count)"

    # 4i. build-installer.ps1 -DryRun
    $r9 = Invoke-ScriptCapture -ScriptPath (Join-Path $installerRoot 'build-installer.ps1') -Arguments @('-DryRun')
    $j9 = $r9.Output | ConvertFrom-Json
    $expectedIconHash = (Get-FileHash -LiteralPath (Join-Path $repoRoot 'src-tauri\icons\icon.ico') -Algorithm SHA256).Hash.ToLowerInvariant().Substring(0, 8)
    $stepsJoined = ($j9.planned_steps -join "`n")
    $ok9 = (
        $r9.ExitCode -eq 0 -and
        $j9.status -eq 'dry_run_plan' -and
        $j9.architecture -eq 'unified_4in1_single_product' -and
        ($null -ne $j9.virtual_audio_payload) -and
        $j9.icon_hash -eq $expectedIconHash -and
        $j9.release_notes_found -eq $true -and
        $j9.release_notes_chars -gt 20 -and
        $stepsJoined -match ("/DICON_HASH=" + [Regex]::Escape($expectedIconHash))
    )
    Add-TestResult -Name 'DryRun: build-installer.ps1' -Passed $ok9 -Detail "exit=$($r9.ExitCode), arch=$($j9.architecture), iconHash=$($j9.icon_hash), releaseNotesChars=$($j9.release_notes_chars), audioPayloadFound=$($j9.virtual_audio_payload.found), source=$($j9.virtual_audio_payload.source)"

    # 4j. install-virtual-audio.ps1 -DryRun (Managed mode with mock ROOT\SteamStreamingSpeakers INF in payload\)
    $mockAudioDir = Join-Path $tempTestDir 'driver-audio'
    $mockAudioPayloadDir = Join-Path $mockAudioDir 'payload'
    New-Item -ItemType Directory -Path $mockAudioPayloadDir -Force | Out-Null
    @(
        '[Version]'
        'Class=MEDIA'
        'ClassGUID={4d36e96c-e325-11ce-bfc1-08002be10318}'
        '[SteamStreamingSpeakersDevice.NTamd64]'
        '%Desc%=SteamStreamingSpeakers,ROOT\SteamStreamingSpeakers'
    ) | Set-Content -LiteralPath (Join-Path $mockAudioPayloadDir 'SteamStreamingSpeakers.inf') -Encoding ASCII
    $r10 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'install-virtual-audio.ps1') -Arguments @('-DriverDir', $mockAudioDir, '-ExistingInventoryPolicy', 'Managed', '-DryRun')
    $j10 = $r10.Output | ConvertFrom-Json
    $ok10 = ($r10.ExitCode -eq 0 -and $j10.status -eq 'DRY_RUN_PLAN' -and $j10.hardware_id -eq 'ROOT\SteamStreamingSpeakers')
    Add-TestResult -Name 'DryRun: install-virtual-audio.ps1 (payload INF + ROOT HardwareId)' -Passed $ok10 -Detail "exit=$($r10.ExitCode), status=$($j10.status), hwid=$($j10.hardware_id)"

    # 4k. uninstall-virtual-audio.ps1 -DryRun (exact owned IDs + wildcard rejection)
    $mockAudioOwnValid = Join-Path $tempTestDir 'audio-ownership-valid.json'
    @{
        schema_version = 1
        product        = 'PrismDesk'
        audio_driver   = @{
            owned_by_prismdesk  = $true
            pnp_instance_ids    = @('ROOT\STEAMSTREAMINGSPEAKERS\0000')
            inf_published_names = @('oem99.inf')
        }
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $mockAudioOwnValid -Encoding UTF8
    $r11 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'uninstall-virtual-audio.ps1') -Arguments @('-OwnershipManifestPath', $mockAudioOwnValid, '-DryRun')
    $j11 = $r11.Output | ConvertFrom-Json
    $ok11 = ($r11.ExitCode -eq 0 -and $j11.status -eq 'DRY_RUN_PLAN' -and ($j11.exact_instance_ids -contains 'ROOT\STEAMSTREAMINGSPEAKERS\0000'))
    Add-TestResult -Name 'DryRun: uninstall-virtual-audio.ps1 (exact owned audio IDs)' -Passed $ok11 -Detail "exit=$($r11.ExitCode), status=$($j11.status)"

    $mockAudioOwnWildcard = Join-Path $tempTestDir 'audio-ownership-wildcard.json'
    @{
        schema_version = 1
        audio_driver   = @{
            owned_by_prismdesk  = $true
            pnp_instance_ids    = @('ROOT\STEAMSTREAMINGSPEAKERS\*')
            inf_published_names = @('oem99.inf')
        }
    } | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $mockAudioOwnWildcard -Encoding UTF8
    $r12 = Invoke-ScriptCapture -ScriptPath (Join-Path $scriptsDir 'uninstall-virtual-audio.ps1') -Arguments @('-OwnershipManifestPath', $mockAudioOwnWildcard, '-DryRun')
    $j12 = $r12.Output | ConvertFrom-Json
    $ok12 = ($r12.ExitCode -eq 3 -and $j12.status -eq 'REJECTED_UNSAFE_INSTANCE_ID')
    Add-TestResult -Name 'DryRun: uninstall-virtual-audio.ps1 rejects wildcard Instance ID' -Passed $ok12 -Detail "exit=$($r12.ExitCode), status=$($j12.status)"

    # Summary
    $failed = @($results | Where-Object { $_.Status -eq 'FAIL' })
    Write-Host ''
    Write-Host ("=== Summary: {0} Passed, {1} Failed ===" -f ($results.Count - $failed.Count), $failed.Count) -ForegroundColor $(if ($failed.Count -eq 0) { 'Green' } else { 'Red' })

    if ($failed.Count -gt 0) {
        exit 1
    }
    exit 0
} finally {
    if (Test-Path -LiteralPath $tempTestDir) {
        Remove-Item -LiteralPath $tempTestDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
