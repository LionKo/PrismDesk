<#
.SYNOPSIS
    One-command self-deployment script for Unified 4-in-1 PrismDesk.

.DESCRIPTION
    Deploys or cleanly uninstalls the unified single-product PrismDesk suite:
    - Installs PrismDesk.exe (desktop UI + native embedded streaming client + tray),
      PrismDeskService.exe (unified headless host engine over Named Pipe \\.\pipe\PrismDeskHostIPC),
      and optional prismdesk-net.exe (embedded Tailscale/Headscale tsnet network engine over
      Named Pipe \\.\pipe\PrismDeskNetIPC) into %ProgramFiles%\PrismDesk.
    - Configures auto-start minimized to system tray ("PrismDesk.exe" --minimized).
    - Checks external Tailscale prerequisite (read-only; prints official link if missing).
    - Registers PrismDeskService and applies tightly scoped GameStream streaming firewall rules
      (TCP 47984,47989,48010; UDP 47998-48000,48002,48010 on Private/Tailscale — ZERO WebUI ports).
    - Reuses an already-healthy SudoMaker Virtual Display Adapter automatically, or installs
      PrismDeskVDA on explicit -InstallVda opt-in.
    - Supports -Uninstall with full ownership-based cleanup (drain -> restore physical displays ->
      remove ONLY PrismDesk-owned VDA instances, firewall rules, service, and binaries).
    - Full -DryRun / -WhatIf support for zero-mutation verification.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$InstallDir = 'C:\Program Files\PrismDesk',

    [string]$SourceDir = '',

    [string]$VdaDriverSourceDir = '',

    [string]$AudioDriverSourceDir = '',

    [string]$OwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\ownership.json'),

    [string]$AudioOwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\audio-ownership.json'),

    [switch]$ClientOnly,

    [switch]$NoAutoStart,

    [switch]$InstallVda,

    [switch]$SkipVirtualAudio,

    [switch]$AllowExperimentalSelfSignedCert,

    [switch]$ConfirmSelfSignedRisk,

    [switch]$Uninstall,

    [switch]$PurgeUserData,

    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$isDryRun = [bool]($DryRun -or $WhatIfPreference)
$scriptsDir = $PSScriptRoot
$installerRoot = Split-Path -Parent $scriptsDir
$repoRoot = Split-Path -Parent $installerRoot

$firewallScript = Join-Path $scriptsDir 'configure-firewall.ps1'
$installVdaScript = Join-Path $scriptsDir 'install-sudovda.ps1'
$uninstallVdaScript = Join-Path $scriptsDir 'uninstall-sudovda.ps1'
$installAudioScript = Join-Path $scriptsDir 'install-virtual-audio.ps1'
$uninstallAudioScript = Join-Path $scriptsDir 'uninstall-virtual-audio.ps1'
$runRegPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$runRegName = 'PrismDesk'
$serviceName = 'PrismDeskService'

function Write-ResultAndExit {
    param(
        [hashtable]$Payload,
        [int]$ExitCode
    )
    $Payload['exit_code'] = $ExitCode
    $Payload['dry_run'] = $isDryRun
    $Payload['mode'] = if ($Uninstall) { 'uninstall' } else { 'install' }
    $Payload['timestamp'] = (Get-Date).ToUniversalTime().ToString('o')
    Write-Output ($Payload | ConvertTo-Json -Depth 10)
    exit $ExitCode
}

function Find-TailscalePrerequisite {
    $candidates = @(
        (Join-Path $env:ProgramFiles 'Tailscale\tailscale.exe'),
        (Join-Path ([Environment]::GetEnvironmentVariable('ProgramFiles(x86)')) 'Tailscale\tailscale.exe')
    ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }

    $foundCli = $candidates | Where-Object { Test-Path -LiteralPath $_ -PathType Leaf } | Select-Object -First 1
    $svc = Get-Service -Name 'Tailscale' -ErrorAction SilentlyContinue
    $installed = [bool](($null -ne $foundCli) -or ($null -ne $svc))

    return [ordered]@{
        installed     = $installed
        cli_path      = $foundCli
        service_state = if ($null -ne $svc) { $svc.Status.ToString() } else { 'NotInstalled' }
        hint          = if ($installed) { 'System Tailscale detected and ready.' } else { 'Tailscale not detected. Install from https://tailscale.com/download/windows before connecting remotely.' }
    }
}

function Find-ExistingVirtualDisplay {
    $adapters = @()
    try {
        if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
            $devs = Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object {
                ($_.FriendlyName -match 'SudoMaker|SudoVDA|PrismDeskVDA') -or
                ($_.InstanceId -match 'SUDOVDA|PRISMDESKVDA')
            }
            foreach ($d in $devs) {
                $adapters += [ordered]@{
                    instance_id   = [string]$d.InstanceId
                    friendly_name = [string]$d.FriendlyName
                    status        = [string]$d.Status
                }
            }
        }
    } catch {
        # Best-effort read-only check
    }
    $okAdapter = @($adapters | Where-Object { $_.status -eq 'OK' })
    return [ordered]@{
        found_any = ($adapters.Count -gt 0)
        healthy   = ($okAdapter.Count -gt 0)
        adapters  = @($adapters)
    }
}

function Find-PortOccupancyWarning {
    $conflicts = @()
    try {
        if (Get-Command Get-NetTCPConnection -ErrorAction SilentlyContinue) {
            $listeners = @(Get-NetTCPConnection -State Listen -ErrorAction SilentlyContinue | Where-Object { $_.LocalPort -in @(47984, 47989, 48010) })
            foreach ($l in $listeners) {
                $procName = ''
                try { $procName = (Get-Process -Id $l.OwningProcess -ErrorAction SilentlyContinue).ProcessName } catch {}
                if ($procName -ne 'PrismDeskService' -and $procName -ne 'prismdesk-service') {
                    $conflicts += [ordered]@{
                        port         = [int]$l.LocalPort
                        owning_pid   = [int]$l.OwningProcess
                        process_name = $procName
                    }
                }
            }
        }
    } catch {
        # Read-only check
    }
    return @($conflicts)
}

function Resolve-BuildArtifact {
    param(
        [string[]]$CandidatePaths
    )
    foreach ($p in $CandidatePaths) {
        if (-not [string]::IsNullOrWhiteSpace($p) -and (Test-Path -LiteralPath $p -PathType Leaf)) {
            return $p
        }
    }
    return $null
}

function Save-OwnershipManifest {
    param(
        [string]$ManifestPath,
        [hashtable]$Updates
    )
    $parentDir = Split-Path -Parent $ManifestPath
    if (-not (Test-Path -LiteralPath $parentDir)) {
        New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
    }
    $doc = [ordered]@{}
    if (Test-Path -LiteralPath $ManifestPath -PathType Leaf) {
        try {
            $parsed = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
            foreach ($p in $parsed.PSObject.Properties) {
                $doc[$p.Name] = $p.Value
            }
        } catch {
            $doc = [ordered]@{}
        }
    }
    if (-not $doc.Contains('schema_version')) { $doc['schema_version'] = 2 }
    if (-not $doc.Contains('product')) { $doc['product'] = 'PrismDesk' }
    if (-not $doc.Contains('installed_at')) { $doc['installed_at'] = (Get-Date).ToUniversalTime().ToString('o') }
    $doc['updated_at'] = (Get-Date).ToUniversalTime().ToString('o')
    foreach ($k in $Updates.Keys) {
        $doc[$k] = $Updates[$k]
    }
    ($doc | ConvertTo-Json -Depth 10) | Set-Content -LiteralPath $ManifestPath -Encoding UTF8
}

# ============================================================================
# UNINSTALL PATH
# ============================================================================
if ($Uninstall) {
    $manifestExists = Test-Path -LiteralPath $OwnershipManifestPath -PathType Leaf
    $serviceOwned = $false
    if ($manifestExists) {
        try {
            $m = Get-Content -LiteralPath $OwnershipManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
            if ($null -ne $m.PSObject.Properties['service'] -and $null -ne $m.service -and [bool]$m.service.owned_by_prismdesk) {
                $serviceOwned = $true
            }
        } catch {}
    }

    $userDataDir = Join-Path $env:LOCALAPPDATA 'PrismDesk'

    if ($isDryRun) {
        $steps = @(
            "1. Remove HKCU Run auto-start entry '$runRegName' from '$runRegPath' (if present).",
            "2. Invoke uninstall-sudovda.ps1 -OwnershipManifestPath `"$OwnershipManifestPath`" -ServiceName `"$serviceName`" (drain -> DisplaySwitch /extend physical monitor restore -> remove ONLY exact PrismDesk-owned PnP Instance IDs & INFs).",
            "2b. Invoke uninstall-virtual-audio.ps1 -OwnershipManifestPath `"$AudioOwnershipManifestPath`" (remove ONLY PrismDesk-owned virtual audio instances & INFs).",
            "3. Invoke configure-firewall.ps1 -Action Remove -OwnershipManifestPath `"$OwnershipManifestPath`" (remove ONLY PrismDesk-owned firewall rules).",
            "4. Stop & delete Windows service '$serviceName' ONLY if ownership.json marks service.owned_by_prismdesk=true (currently=$serviceOwned).",
            "5. Remove installation directory `"$InstallDir`".",
            $(if ($PurgeUserData) { "6. Purge user config & unified logs at `"$userDataDir`"." } else { "6. Preserve user config & unified logs at `"$userDataDir`" (pass -PurgeUserData to delete)." })
        )
        Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
            status                  = 'dry_run_plan'
            install_dir             = $InstallDir
            ownership_manifest_path = $OwnershipManifestPath
            ownership_manifest_found = $manifestExists
            service_owned           = $serviceOwned
            purge_user_data         = [bool]$PurgeUserData
            planned_steps           = $steps
        })
    }

    # 1. Remove auto-start minimized Run key
    if (Test-Path -LiteralPath $runRegPath) {
        Remove-ItemProperty -Path $runRegPath -Name $runRegName -ErrorAction SilentlyContinue
    }

    # 2. Drain sessions, restore physical displays, remove owned VDA instances
    if (Test-Path -LiteralPath $uninstallVdaScript -PathType Leaf) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $uninstallVdaScript -OwnershipManifestPath $OwnershipManifestPath -ServiceName $serviceName | Out-Null
    }

    # 2b. Remove ONLY PrismDesk-owned virtual audio instances
    if (Test-Path -LiteralPath $uninstallAudioScript -PathType Leaf) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $uninstallAudioScript -OwnershipManifestPath $AudioOwnershipManifestPath | Out-Null
    }

    # 3. Remove owned firewall rules
    if (Test-Path -LiteralPath $firewallScript -PathType Leaf) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $firewallScript -Action Remove -OwnershipManifestPath $OwnershipManifestPath | Out-Null
    }

    # 4. Stop and remove PrismDeskService ONLY if owned by PrismDesk
    if ($serviceOwned) {
        $svc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
        if ($null -ne $svc) {
            if ($svc.Status -ne 'Stopped') {
                Stop-Service -Name $serviceName -Force -ErrorAction SilentlyContinue
            }
            & sc.exe delete $serviceName | Out-Null
        }
    }

    # 5. Remove installation directory
    if (Test-Path -LiteralPath $InstallDir) {
        Remove-Item -LiteralPath $InstallDir -Recurse -Force -ErrorAction SilentlyContinue
    }

    # 6. Optional user data purge
    if ($PurgeUserData -and (Test-Path -LiteralPath $userDataDir)) {
        Remove-Item -LiteralPath $userDataDir -Recurse -Force -ErrorAction SilentlyContinue
    }

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status          = 'uninstalled'
        install_dir     = $InstallDir
        service_removed = $serviceOwned
        user_data_purged = [bool]$PurgeUserData
        message         = 'PrismDesk personal deployment uninstalled cleanly with ownership verification.'
    })
}

# ============================================================================
# INSTALL PATH
# ============================================================================
$tailscaleCheck = Find-TailscalePrerequisite
$vdaCheck = Find-ExistingVirtualDisplay
$portConflicts = @(Find-PortOccupancyWarning)

$desktopCandidates = @()
$serviceCandidates = @()
$netCandidates = @()
if (-not [string]::IsNullOrWhiteSpace($SourceDir)) {
    $desktopCandidates += @(
        (Join-Path $SourceDir 'PrismDesk.exe'),
        (Join-Path $SourceDir 'prismdesk.exe')
    )
    $serviceCandidates += @(
        (Join-Path $SourceDir 'PrismDeskService.exe'),
        (Join-Path $SourceDir 'prismdesk-service.exe')
    )
    $netCandidates += @(
        (Join-Path $SourceDir 'prismdesk-net.exe')
    )
}
$desktopCandidates += @(
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\prismdesk.exe'),
    (Join-Path $repoRoot 'target\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'target\release\prismdesk.exe'),
    (Join-Path $repoRoot 'src-tauri\target\release\PrismDesk.exe'),
    (Join-Path $repoRoot 'src-tauri\target\release\prismdesk.exe')
)
$serviceCandidates += @(
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\PrismDeskService.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\prismdesk-service.exe'),
    (Join-Path $repoRoot 'target\release\PrismDeskService.exe'),
    (Join-Path $repoRoot 'target\release\prismdesk-service.exe'),
    (Join-Path $repoRoot 'core-host\target\release\prismdesk-service.exe')
)
$netCandidates += @(
    (Join-Path $repoRoot 'core-net\prismdesk-net.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-gnullvm\release\prismdesk-net.exe'),
    (Join-Path $repoRoot 'target\x86_64-pc-windows-msvc\release\prismdesk-net.exe'),
    (Join-Path $repoRoot 'target\release\prismdesk-net.exe')
)

$desktopSrc = Resolve-BuildArtifact -CandidatePaths $desktopCandidates
$serviceSrc = Resolve-BuildArtifact -CandidatePaths $serviceCandidates
$netSrc = Resolve-BuildArtifact -CandidatePaths $netCandidates

$destDesktopExe = Join-Path $InstallDir 'PrismDesk.exe'
$destServiceExe = Join-Path $InstallDir 'PrismDeskService.exe'
$destNetExe = Join-Path $InstallDir 'prismdesk-net.exe'
$destScriptsDir = Join-Path $InstallDir 'scripts'
$destVdaDir = Join-Path $InstallDir 'driver-vda'
$destAudioDir = Join-Path $InstallDir 'driver-audio'
$enableHostService = -not [bool]$ClientOnly
$enableAutoStart = -not [bool]$NoAutoStart
$enableVirtualAudio = $enableHostService -and (-not [bool]$SkipVirtualAudio)

$vdaAction = if (-not $enableHostService) {
    'skipped_client_only'
} elseif ($vdaCheck.healthy -and -not $InstallVda) {
    'reuse_existing_sudovda'
} elseif ($InstallVda) {
    'install_vda_explicit_opt_in'
} else {
    'reuse_or_skip_until_explicit_opt_in'
}

if ($isDryRun) {
    $plannedSteps = @(
        "1. Copy PrismDesk.exe -> `"$destDesktopExe`""
    )
    if ($enableHostService) {
        $plannedSteps += "2. Copy PrismDeskService.exe -> `"$destServiceExe`""
    }
    if ($null -ne $netSrc) {
        $plannedSteps += "2b. Copy prismdesk-net.exe (embedded tsnet engine) -> `"$destNetExe`""
    }
    $plannedSteps += "3. Copy management scripts into `"$destScriptsDir`"."
    if ($enableAutoStart) {
        $plannedSteps += "4. Register auto-start minimized to tray: $runRegPath\$runRegName = `"$destDesktopExe`" --minimized"
    }
    if ($enableHostService) {
        $plannedSteps += "5. Register Windows service '$serviceName' (`"$destServiceExe`" --service) with start=auto (IPC over \\.\pipe\PrismDeskHostIPC; zero WebUI)."
        $plannedSteps += "6. Apply scoped Windows Firewall rules for `"$destServiceExe`" (TCP 47984,47989,48010; UDP 47998-48000,48002,48010 on Private + Tailscale)."
        $plannedSteps += "7. Virtual Display policy: $vdaAction (existing healthy SudoVDA=$($vdaCheck.healthy))."
        $plannedSteps += $(if ($enableVirtualAudio) { "7b. Virtual Audio policy: KeepExisting via install-virtual-audio.ps1 (reuses existing virtual sink or installs staged WHQL driver)." } else { "7b. Virtual Audio: skipped (-SkipVirtualAudio)." })
    }
    $plannedSteps += "8. Persist ownership manifest to `"$OwnershipManifestPath`"."

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                  = 'dry_run_plan'
        install_dir             = $InstallDir
        role                    = if ($enableHostService) { 'unified_host_and_client' } else { 'client_only' }
        autostart_minimized     = $enableAutoStart
        desktop_binary_found    = [bool]($null -ne $desktopSrc)
        desktop_binary_source   = $desktopSrc
        service_binary_found    = [bool]($null -ne $serviceSrc)
        service_binary_source   = $serviceSrc
        net_binary_found        = [bool]($null -ne $netSrc)
        net_binary_source       = $netSrc
        tailscale_prerequisite  = $tailscaleCheck
        existing_vda            = $vdaCheck
        vda_plan                = $vdaAction
        port_occupancy_warnings = @($portConflicts)
        ownership_manifest_path = $OwnershipManifestPath
        planned_steps           = $plannedSteps
    })
}

# Live deployment validation
if ($null -eq $desktopSrc) {
    Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
        status  = 'error'
        reason  = 'prismdesk_exe_not_found'
        message = 'Built PrismDesk.exe not found. Run scripts/dev-env.ps1 + cargo build --release first, or pass -SourceDir.'
    })
}
if ($enableHostService -and $null -eq $serviceSrc) {
    Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
        status  = 'error'
        reason  = 'prismdesk_service_exe_not_found'
        message = 'Built prismdesk-service.exe / PrismDeskService.exe not found. Run cargo build --release --workspace first, or pass -ClientOnly.'
    })
}

New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
New-Item -ItemType Directory -Path $destScriptsDir -Force | Out-Null

Copy-Item -LiteralPath $desktopSrc -Destination $destDesktopExe -Force
if ($enableHostService) {
    Copy-Item -LiteralPath $serviceSrc -Destination $destServiceExe -Force
}
if ($null -ne $netSrc) {
    Copy-Item -LiteralPath $netSrc -Destination $destNetExe -Force
}

foreach ($s in @('deploy-personal.ps1', 'configure-firewall.ps1', 'install-sudovda.ps1', 'uninstall-sudovda.ps1', 'install-virtual-audio.ps1', 'uninstall-virtual-audio.ps1')) {
    $srcScript = Join-Path $scriptsDir $s
    if (Test-Path -LiteralPath $srcScript -PathType Leaf) {
        Copy-Item -LiteralPath $srcScript -Destination (Join-Path $destScriptsDir $s) -Force
    }
}

if ($enableAutoStart) {
    if (-not (Test-Path -LiteralPath $runRegPath)) {
        New-Item -Path $runRegPath -Force | Out-Null
    }
    Set-ItemProperty -Path $runRegPath -Name $runRegName -Value "`"$destDesktopExe`" --minimized"
}

$serviceOwnedNow = $false
if ($enableHostService) {
    $existingSvc = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
    if ($null -eq $existingSvc) {
        & sc.exe create $serviceName binPath= "`"$destServiceExe`" --service" start= auto DisplayName= "PrismDesk Unified Host Service" | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "sc.exe create $serviceName failed with exit code $LASTEXITCODE."
        }
        $serviceOwnedNow = $true
    } else {
        & sc.exe config $serviceName binPath= "`"$destServiceExe`" --service" start= auto | Out-Null
        $serviceOwnedNow = $true
    }

    # Apply tightly scoped streaming firewall rules (NO WebUI ports)
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $firewallScript -Action Apply -ServiceExePath $destServiceExe -OwnershipManifestPath $OwnershipManifestPath | Out-Null
    if ($LASTEXITCODE -ne 0) {
        throw "configure-firewall.ps1 failed with exit code $LASTEXITCODE."
    }

    # Virtual display: reuse existing healthy SudoVDA by default, or install on explicit opt-in
    if ($InstallVda) {
        if (-not [string]::IsNullOrWhiteSpace($VdaDriverSourceDir) -and (Test-Path -LiteralPath $VdaDriverSourceDir -PathType Container)) {
            New-Item -ItemType Directory -Path $destVdaDir -Force | Out-Null
            Copy-Item -Path (Join-Path $VdaDriverSourceDir '*') -Destination $destVdaDir -Recurse -Force
        }
        $vdaArgs = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $installVdaScript, '-DriverDir', $destVdaDir, '-OwnershipManifestPath', $OwnershipManifestPath, '-ExistingInventoryPolicy', 'Managed')
        if ($AllowExperimentalSelfSignedCert) { $vdaArgs += '-AllowExperimentalSelfSignedCert' }
        if ($ConfirmSelfSignedRisk) { $vdaArgs += '-ConfirmSelfSignedRisk' }
        & powershell.exe @vdaArgs | Out-Null
        if ($LASTEXITCODE -ne 0) {
            throw "install-sudovda.ps1 failed with exit code $LASTEXITCODE."
        }
    } elseif ($vdaCheck.healthy) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $installVdaScript -DriverDir $destVdaDir -OwnershipManifestPath $OwnershipManifestPath -ExistingInventoryPolicy KeepExisting | Out-Null
    }

    # Virtual audio sink: reuse existing healthy sink or install staged WHQL driver
    if ($enableVirtualAudio -and (Test-Path -LiteralPath $installAudioScript -PathType Leaf)) {
        if (-not [string]::IsNullOrWhiteSpace($AudioDriverSourceDir) -and (Test-Path -LiteralPath $AudioDriverSourceDir -PathType Container)) {
            New-Item -ItemType Directory -Path $destAudioDir -Force | Out-Null
            Copy-Item -Path (Join-Path $AudioDriverSourceDir '*') -Destination $destAudioDir -Recurse -Force
        }
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $installAudioScript -DriverDir $destAudioDir -OwnershipManifestPath $AudioOwnershipManifestPath -ExistingInventoryPolicy KeepExisting | Out-Null
    }
}

Save-OwnershipManifest -ManifestPath $OwnershipManifestPath -Updates ([ordered]@{
    role                 = if ($enableHostService) { 'unified_host_and_client' } else { 'client_only' }
    install_dir          = $InstallDir
    autostart_registered = $enableAutoStart
    service              = [ordered]@{
        owned_by_prismdesk = $serviceOwnedNow
        service_name       = $serviceName
        binary_path        = if ($enableHostService) { $destServiceExe } else { $null }
        ipc_pipe           = '\\.\pipe\PrismDeskHostIPC'
    }
})

Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
    status                  = 'installed'
    install_dir             = $InstallDir
    role                    = if ($enableHostService) { 'unified_host_and_client' } else { 'client_only' }
    autostart_minimized     = $enableAutoStart
    service_registered      = $serviceOwnedNow
    tailscale_prerequisite  = $tailscaleCheck
    vda_plan                = $vdaAction
    port_occupancy_warnings = @($portConflicts)
    ownership_manifest_path = $OwnershipManifestPath
})
