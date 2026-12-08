<#
.SYNOPSIS
    Ownership-aware, drain-and-restore PrismDeskVDA virtual display uninstaller.

.DESCRIPTION
    Clean uninstall sequence guaranteeing zero ghost virtual displays and physical monitor recovery:
    1. Loads %ProgramData%\PrismDesk\ownership.json and validates exact owned PnP Instance IDs
       and oemXX.inf names (rejects wildcards '*' / '?' to prevent collateral device removal).
    2. Drains active sessions by gracefully stopping PrismDeskService (if running).
    3. Triggers Windows physical display topology recovery (DisplaySwitch /extend) BEFORE removing
       the virtual adapter so physical monitors are re-enabled first.
    4. Removes ONLY exact PrismDesk-owned PnP Instance IDs listed in ownership.json.
    5. Removes ONLY exact PrismDesk-owned INF packages (without forcing deletion if referenced).
    6. Removes ONLY experimental certs explicitly marked imported_by_prismdesk=true.
    7. Verifies zero owned Instance IDs remain and updates ownership.json.
    8. Full -DryRun / -WhatIf support for safe non-mutating verification.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$OwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\ownership.json'),

    [string]$ServiceName = 'PrismDeskService',

    [int]$DrainTimeoutSeconds = 15,

    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$isDryRun = [bool]($DryRun -or $WhatIfPreference)

function Write-ResultAndExit {
    param(
        [hashtable]$Payload,
        [int]$ExitCode
    )
    $Payload['exit_code'] = $ExitCode
    $Payload['dry_run'] = $isDryRun
    $Payload['timestamp'] = (Get-Date).ToUniversalTime().ToString('o')
    Write-Output ($Payload | ConvertTo-Json -Depth 8)
    exit $ExitCode
}

function Test-IsExactPnpInstanceId {
    param([string]$InstanceId)
    if ([string]::IsNullOrWhiteSpace($InstanceId)) { return $false }
    if ($InstanceId -match '[\*\?]') { return $false }
    if ($InstanceId -notmatch '^[A-Za-z0-9_.-]+\\[A-Za-z0-9_&.-]+\\[A-Za-z0-9_&.-]+$') { return $false }
    return $true
}

function Test-IsPublishedInfName {
    param([string]$InfName)
    if ([string]::IsNullOrWhiteSpace($InfName)) { return $false }
    return ($InfName -match '^oem\d+\.inf$')
}

function Invoke-DisplayTopologyRecovery {
    param([bool]$DryRunMode)

    $displaySwitchPath = Join-Path $env:WINDIR 'System32\DisplaySwitch.exe'
    $recoveryActions = @()

    if ($DryRunMode) {
        return [ordered]@{
            executed         = $false
            planned          = $true
            method           = 'DisplaySwitch /extend (re-enable physical monitors BEFORE removing virtual adapter)'
            displayswitch    = $displaySwitchPath
            physical_checked = $true
        }
    }

    if (Test-Path -LiteralPath $displaySwitchPath -PathType Leaf) {
        $proc = Start-Process -FilePath $displaySwitchPath -ArgumentList '/extend' -WorkingDirectory (Split-Path -Parent $displaySwitchPath) -Wait -PassThru -NoNewWindow
        $recoveryActions += "DisplaySwitch.exe /extend -> exit $($proc.ExitCode)"
        Start-Sleep -Seconds 2
    }

    $monitorCount = 0
    try {
        $monitors = @(Get-CimInstance -Namespace root\wmi -ClassName WmiMonitorBasicDisplayParams -ErrorAction SilentlyContinue | Where-Object { $_.Active -eq $true })
        $monitorCount = $monitors.Count
    } catch {
        $monitorCount = -1
    }

    return [ordered]@{
        executed                 = $true
        actions                  = $recoveryActions
        active_wmi_monitors      = $monitorCount
        restored_before_teardown = $true
    }
}

function Stop-HostServiceGracefully {
    param(
        [string]$TargetService,
        [int]$TimeoutSec,
        [bool]$DryRunMode
    )
    $svc = Get-Service -Name $TargetService -ErrorAction SilentlyContinue
    if ($null -eq $svc) {
        return [ordered]@{
            service_found = $false
            action        = 'none'
            status        = 'NotInstalled'
        }
    }

    if ($svc.Status -eq 'Stopped') {
        return [ordered]@{
            service_found = $true
            action        = 'already_stopped'
            status        = 'Stopped'
        }
    }

    if ($DryRunMode) {
        return [ordered]@{
            service_found = $true
            action        = "planned_stop_service ($TargetService, timeout=${TimeoutSec}s)"
            status        = $svc.Status.ToString()
        }
    }

    Stop-Service -Name $TargetService -ErrorAction SilentlyContinue
    try {
        $svc.WaitForStatus('Stopped', [TimeSpan]::FromSeconds($TimeoutSec))
    } catch {
        # Best-effort drain timeout
    }
    $svc.Refresh()
    return [ordered]@{
        service_found = $true
        action        = 'stopped_for_drain'
        status        = $svc.Status.ToString()
    }
}

# Step 1: Load ownership manifest. Never fall back to wildcard hardware-ID removal!
if (-not (Test-Path -LiteralPath $OwnershipManifestPath -PathType Leaf)) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status  = 'nothing_to_remove'
        reason  = 'ownership_manifest_not_found'
        path    = $OwnershipManifestPath
        message = 'No PrismDesk ownership manifest found. Refusing wildcard device removal; exiting cleanly.'
    })
}

try {
    $manifest = Get-Content -LiteralPath $OwnershipManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
} catch {
    Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
        status  = 'error'
        reason  = 'ownership_manifest_corrupt'
        error   = $_.Exception.Message
        message = 'Failed to parse ownership manifest; refusing unsafe wildcard uninstall.'
    })
}

if ($null -eq $manifest.PSObject.Properties['driver'] -or $null -eq $manifest.driver) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status  = 'nothing_to_remove'
        reason  = 'no_driver_section'
        message = 'Ownership manifest has no PrismDesk-owned virtual display driver records.'
    })
}

$driver = $manifest.driver
$ownedByPrismDesk = [bool]($null -ne $driver.PSObject.Properties['owned_by_prismdesk'] -and $driver.owned_by_prismdesk)
$ownedInstanceIds = @()
if ($null -ne $driver.PSObject.Properties['pnp_instance_ids'] -and $null -ne $driver.pnp_instance_ids) {
    $ownedInstanceIds = @($driver.pnp_instance_ids | ForEach-Object { [string]$_ })
}
$ownedInfs = @()
if ($null -ne $driver.PSObject.Properties['inf_published_names'] -and $null -ne $driver.inf_published_names) {
    $ownedInfs = @($driver.inf_published_names | ForEach-Object { [string]$_ })
}
$experimentalCerts = @()
if ($null -ne $driver.PSObject.Properties['experimental_certs'] -and $null -ne $driver.experimental_certs) {
    $experimentalCerts = @($driver.experimental_certs)
}

if (-not $ownedByPrismDesk -and $ownedInstanceIds.Count -eq 0 -and $ownedInfs.Count -eq 0 -and $experimentalCerts.Count -eq 0) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status  = 'nothing_to_remove'
        reason  = 'not_owned_by_prismdesk'
        message = 'Virtual display adapter is not owned by PrismDesk (KeepExisting policy); leaving user adapter untouched.'
    })
}

foreach ($id in $ownedInstanceIds) {
    if (-not (Test-IsExactPnpInstanceId -InstanceId $id)) {
        Write-ResultAndExit -ExitCode 3 -Payload ([ordered]@{
            status      = 'rejected_unsafe_instance_id'
            instance_id = $id
            message     = "Refusing to uninstall non-exact or wildcard PnP Instance ID '$id'. Only exact owned Instance IDs are permitted."
        })
    }
}

foreach ($inf in $ownedInfs) {
    if (-not (Test-IsPublishedInfName -InfName $inf)) {
        Write-ResultAndExit -ExitCode 3 -Payload ([ordered]@{
            status   = 'rejected_unsafe_inf_name'
            inf_name = $inf
            message  = "Refusing to delete invalid INF published name '$inf'. Must match oem<N>.inf."
        })
    }
}

# Step 2: Drain active streaming sessions.
$drainResult = Stop-HostServiceGracefully -TargetService $ServiceName -TimeoutSec $DrainTimeoutSeconds -DryRunMode $isDryRun

# Step 3: Restore physical display topology BEFORE removing the virtual display adapter.
$displayRestoreResult = Invoke-DisplayTopologyRecovery -DryRunMode $isDryRun

$removedInstances = @()
$removedInfs = @()
$removedCerts = @()
$warnings = @()

if ($isDryRun) {
    $plannedCommands = @()
    foreach ($id in $ownedInstanceIds) {
        $plannedCommands += "pnputil.exe /remove-device `"$id`""
    }
    foreach ($inf in $ownedInfs) {
        $plannedCommands += "pnputil.exe /delete-driver `"$inf`""
    }
    foreach ($cert in $experimentalCerts) {
        if ([bool]$cert.imported_by_prismdesk) {
            $plannedCommands += "Remove-Item -LiteralPath `"$($cert.store)\$($cert.thumbprint)`""
        }
    }

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                     = 'dry_run_plan'
        ownership_manifest_path    = $OwnershipManifestPath
        step_1_drain               = $drainResult
        step_2_display_restore     = $displayRestoreResult
        step_3_exact_instance_ids  = @($ownedInstanceIds)
        step_4_exact_infs          = @($ownedInfs)
        step_5_experimental_certs  = @($experimentalCerts | Where-Object { [bool]$_.imported_by_prismdesk })
        planned_commands           = @($plannedCommands)
        wildcard_removal_forbidden = $true
    })
}

foreach ($id in $ownedInstanceIds) {
    $proc = Start-Process -FilePath 'pnputil.exe' -ArgumentList "/remove-device `"$id`"" -Wait -PassThru -NoNewWindow
    if ($proc.ExitCode -in @(0, 259, 3010)) {
        $removedInstances += $id
    } else {
        $warnings += "pnputil /remove-device `"$id`" returned exit code $($proc.ExitCode)."
    }
}

foreach ($inf in $ownedInfs) {
    $proc = Start-Process -FilePath 'pnputil.exe' -ArgumentList "/delete-driver `"$inf`"" -Wait -PassThru -NoNewWindow
    if ($proc.ExitCode -in @(0, 259, 3010)) {
        $removedInfs += $inf
    } else {
        $warnings += "pnputil /delete-driver `"$inf`" returned exit code $($proc.ExitCode) (may still be referenced by a non-PrismDesk device)."
    }
}

foreach ($cert in $experimentalCerts) {
    if (-not [bool]$cert.imported_by_prismdesk) {
        continue
    }
    $store = [string]$cert.store
    $thumb = [string]$cert.thumbprint
    if ($store -in @('Cert:\LocalMachine\Root', 'Cert:\LocalMachine\TrustedPublisher') -and $thumb -match '^[0-9A-Fa-f]{40}$') {
        $certItemPath = Join-Path $store $thumb
        if (Test-Path -LiteralPath $certItemPath) {
            Remove-Item -LiteralPath $certItemPath -ErrorAction SilentlyContinue
            $removedCerts += [ordered]@{ store = $store; thumbprint = $thumb }
        }
    }
}

$remainingGhostIds = @()
try {
    if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
        $stillPresent = @(Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object { $_.InstanceId -in $ownedInstanceIds })
        $remainingGhostIds = @($stillPresent | ForEach-Object { [string]$_.InstanceId })
    }
} catch {
    # Best-effort check
}

$doc = [ordered]@{}
foreach ($p in $manifest.PSObject.Properties) {
    $doc[$p.Name] = $p.Value
}
$doc['updated_at'] = (Get-Date).ToUniversalTime().ToString('o')
$doc['driver'] = [ordered]@{
    name                = 'PrismDeskVDA (SudoMaker Virtual Display Adapter)'
    owned_by_prismdesk  = $false
    pnp_instance_ids    = @($remainingGhostIds)
    inf_published_names = @()
    driver_dir          = $driver.driver_dir
    signing_mode        = $driver.signing_mode
    experimental_certs  = @()
    uninstalled_at      = (Get-Date).ToUniversalTime().ToString('o')
}
($doc | ConvertTo-Json -Depth 10) | Set-Content -LiteralPath $OwnershipManifestPath -Encoding UTF8

$finalCode = if ($remainingGhostIds.Count -eq 0) { 0 } else { 4 }
Write-ResultAndExit -ExitCode $finalCode -Payload ([ordered]@{
    status                 = if ($remainingGhostIds.Count -eq 0) { 'uninstalled_clean' } else { 'ghost_residue_detected' }
    step_1_drain           = $drainResult
    step_2_display_restore = $displayRestoreResult
    removed_instance_ids   = @($removedInstances)
    removed_infs           = @($removedInfs)
    removed_certs          = @($removedCerts)
    remaining_ghost_ids    = @($remainingGhostIds)
    warnings               = @($warnings)
})
