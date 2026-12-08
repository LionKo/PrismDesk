<#
.SYNOPSIS
    Ownership-scoped virtual audio driver uninstaller for PrismDesk.

.DESCRIPTION
    Safely uninstalls ONLY virtual audio devices and INF driver packages explicitly recorded as
    PrismDesk-owned in %ProgramData%\PrismDesk\audio-ownership.json:
    - Never touches pre-existing user virtual audio devices (VB-Cable, Steam Streaming Speakers,
      VoiceMeeter, etc.).
    - Rejects wildcards ('*' / '?') in PnP Instance IDs and validates oem<N>.inf names.
    - Supports full -DryRun / -WhatIf verification without mutating the system.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$OwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\audio-ownership.json'),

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
    if ($InstanceId -notmatch '^[A-Za-z0-9_.-]+\\[A-Za-z0-9_&.{}-]+\\[A-Za-z0-9_&.{}-]+$') { return $false }
    return $true
}

function Test-IsPublishedInfName {
    param([string]$InfName)
    if ([string]::IsNullOrWhiteSpace($InfName)) { return $false }
    return ($InfName -match '^oem\d+\.inf$')
}

# Step 1: Load audio ownership manifest. Never fall back to wildcard removal.
if (-not (Test-Path -LiteralPath $OwnershipManifestPath -PathType Leaf)) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status  = 'NOTHING_TO_REMOVE'
        reason  = 'audio_ownership_manifest_not_found'
        path    = $OwnershipManifestPath
        message = 'No PrismDesk audio-ownership.json found. User virtual audio drivers (VB-Cable / Steam / VoiceMeeter) are left untouched.'
    })
}

try {
    $manifest = Get-Content -LiteralPath $OwnershipManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
} catch {
    Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
        status  = 'ERROR'
        reason  = 'audio_ownership_manifest_corrupt'
        error   = $_.Exception.Message
        message = 'Failed to parse audio-ownership.json; refusing unsafe wildcard uninstall.'
    })
}

if ($null -eq $manifest.PSObject.Properties['audio_driver'] -or $null -eq $manifest.audio_driver) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status  = 'NOTHING_TO_REMOVE'
        reason  = 'no_audio_driver_section'
        message = 'Ownership manifest has no PrismDesk-owned virtual audio driver records.'
    })
}

$audioDriver = $manifest.audio_driver
$ownedByPrismDesk = [bool]($null -ne $audioDriver.PSObject.Properties['owned_by_prismdesk'] -and $audioDriver.owned_by_prismdesk)

$ownedInstanceIds = @()
if ($null -ne $audioDriver.PSObject.Properties['pnp_instance_ids'] -and $null -ne $audioDriver.pnp_instance_ids) {
    $ownedInstanceIds = @($audioDriver.pnp_instance_ids | ForEach-Object { [string]$_ })
}

$ownedInfs = @()
if ($null -ne $audioDriver.PSObject.Properties['inf_published_names'] -and $null -ne $audioDriver.inf_published_names) {
    $ownedInfs = @($audioDriver.inf_published_names | ForEach-Object { [string]$_ })
}

if (-not $ownedByPrismDesk -and $ownedInstanceIds.Count -eq 0 -and $ownedInfs.Count -eq 0) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status  = 'NOTHING_TO_REMOVE'
        reason  = 'not_owned_by_prismdesk'
        message = 'Virtual audio device is not owned by PrismDesk; leaving user pre-existing audio drivers untouched.'
    })
}

foreach ($id in $ownedInstanceIds) {
    if (-not (Test-IsExactPnpInstanceId -InstanceId $id)) {
        Write-ResultAndExit -ExitCode 3 -Payload ([ordered]@{
            status      = 'REJECTED_UNSAFE_INSTANCE_ID'
            instance_id = $id
            message     = "Refusing to uninstall non-exact or wildcard PnP Instance ID '$id'."
        })
    }
}

foreach ($inf in $ownedInfs) {
    if (-not (Test-IsPublishedInfName -InfName $inf)) {
        Write-ResultAndExit -ExitCode 3 -Payload ([ordered]@{
            status   = 'REJECTED_UNSAFE_INF_NAME'
            inf_name = $inf
            message  = "Refusing to delete invalid INF published name '$inf'. Must match oem<N>.inf."
        })
    }
}

if ($isDryRun) {
    $plannedCommands = @()
    foreach ($id in $ownedInstanceIds) {
        $plannedCommands += "pnputil.exe /remove-device `"$id`""
    }
    foreach ($inf in $ownedInfs) {
        $plannedCommands += "pnputil.exe /delete-driver `"$inf`""
    }

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                     = 'DRY_RUN_PLAN'
        ownership_manifest_path    = $OwnershipManifestPath
        exact_instance_ids         = @($ownedInstanceIds)
        exact_infs                 = @($ownedInfs)
        planned_commands           = @($plannedCommands)
        wildcard_removal_forbidden = $true
    })
}

$removedInstances = @()
$removedInfs = @()
$warnings = @()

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

$remainingIds = @()
try {
    if ($ownedInstanceIds.Count -gt 0 -and (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue)) {
        $stillPresent = @(Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object { $_.InstanceId -in $ownedInstanceIds })
        $remainingIds = @($stillPresent | ForEach-Object { [string]$_.InstanceId })
    }
} catch {
    # Best-effort post-uninstall check
}

$doc = [ordered]@{}
foreach ($p in $manifest.PSObject.Properties) {
    $doc[$p.Name] = $p.Value
}
$doc['updated_at'] = (Get-Date).ToUniversalTime().ToString('o')
$doc['audio_driver'] = [ordered]@{
    name                = 'PrismDesk Virtual Audio Sink'
    owned_by_prismdesk  = $false
    pnp_instance_ids    = @($remainingIds)
    inf_published_names = @()
    driver_dir          = if ($null -ne $audioDriver.PSObject.Properties['driver_dir']) { $audioDriver.driver_dir } else { '' }
    uninstalled_at      = (Get-Date).ToUniversalTime().ToString('o')
}
($doc | ConvertTo-Json -Depth 10) | Set-Content -LiteralPath $OwnershipManifestPath -Encoding UTF8

$finalCode = if ($remainingIds.Count -eq 0) { 0 } else { 4 }
Write-ResultAndExit -ExitCode $finalCode -Payload ([ordered]@{
    status               = if ($remainingIds.Count -eq 0) { 'UNINSTALLED_CLEAN' } else { 'RESIDUE_DETECTED' }
    removed_instance_ids = @($removedInstances)
    removed_infs         = @($removedInfs)
    remaining_ids        = @($remainingIds)
    warnings             = @($warnings)
})
