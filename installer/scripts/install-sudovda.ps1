<#
.SYNOPSIS
    Transactional, ownership-tracked PrismDeskVDA (SudoVDA) virtual display driver installer.

.DESCRIPTION
    Replaces legacy unquoted batch scripts with strict quoted paths, explicit -WorkingDirectory,
    ownership tracking, and root certificate safety:
    - Default -ExistingInventoryPolicy KeepExisting: if a healthy SudoMaker Virtual Display
      Adapter is already installed on the personal PC, PrismDesk reuses it untouched without
      claiming ownership of pre-existing PnP instances.
    - Root Certificate Red Line: NEVER silently imports self-signed certificates into
      Cert:\LocalMachine\Root or Cert:\LocalMachine\TrustedPublisher.
      * Default (-SignedDriverMode): verifies Windows-trusted Authenticode/catalog signature;
        aborts safely with clear guidance if the driver is self-signed or untrusted.
      * Personal-use dev opt-in: requires BOTH -AllowExperimentalSelfSignedCert AND
        -ConfirmSelfSignedRisk, recording exact imported thumbprints in ownership.json
        for clean removal on uninstall.
    - Snapshots Before/After PnP Instance IDs and published oemXX.inf names, rolls back ONLY
      newly created state on failure, and supports full -DryRun / -WhatIf testing.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$DriverDir = 'C:\Program Files\PrismDesk\driver-vda',

    [string]$InfFileName = 'SudoVDA.inf',

    [string]$CatalogFileName = 'SudoVDA.cat',

    [string]$NefconFileName = 'nefconc.exe',

    [string]$HardwareId = 'Root\SudoVDA',

    [string]$OwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\ownership.json'),

    [ValidateSet('KeepExisting', 'Managed')]
    [string]$ExistingInventoryPolicy = 'KeepExisting',

    [switch]$SignedDriverMode,

    [switch]$AllowExperimentalSelfSignedCert,

    [switch]$ConfirmSelfSignedRisk,

    [string]$ExperimentalCertPath = '',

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

function Get-SudoVdaPnpInstances {
    $instances = @()
    try {
        if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
            $devs = Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object {
                ($_.FriendlyName -match 'SudoMaker|SudoVDA|PrismDeskVDA') -or
                ($_.InstanceId -match 'SUDOVDA|PRISMDESKVDA')
            }
            foreach ($d in $devs) {
                if (-not [string]::IsNullOrWhiteSpace($d.InstanceId)) {
                    $instances += [ordered]@{
                        instance_id   = [string]$d.InstanceId
                        friendly_name = [string]$d.FriendlyName
                        status        = [string]$d.Status
                    }
                }
            }
        }
    } catch {
        # Best-effort read-only inventory
    }
    return $instances
}

function Get-PublishedSudoVdaInfs {
    $published = @()
    try {
        $output = & pnputil.exe /enum-drivers 2>$null
        $currentPublished = $null
        foreach ($line in $output) {
            if ($line -match '^\s*Published Name\s*:\s*(oem\d+\.inf)\s*$') {
                $currentPublished = $Matches[1].ToLowerInvariant()
            } elseif ($line -match '^\s*Original Name\s*:\s*(.+?)\s*$') {
                $orig = $Matches[1].Trim()
                if ($null -ne $currentPublished -and $orig -match '(sudovda|prismdeskvda)\.inf') {
                    $published += $currentPublished
                }
            }
        }
    } catch {
        # Best-effort read-only inventory
    }
    return @($published | Select-Object -Unique)
}

function Get-HostInventory {
    $prismSvc = Get-Service -Name 'PrismDeskService' -ErrorAction SilentlyContinue
    $pnp = @(Get-SudoVdaPnpInstances)
    $infs = @(Get-PublishedSudoVdaInfs)

    return [ordered]@{
        prismdesk_service_present = [bool]($null -ne $prismSvc)
        prismdesk_service_status  = if ($null -ne $prismSvc) { $prismSvc.Status.ToString() } else { 'NotInstalled' }
        vda_instances             = $pnp
        vda_infs                  = $infs
    }
}

function Test-DriverSigningPolicy {
    param(
        [string]$CatalogPath,
        [string]$DriverFolder
    )
    $targetFile = $CatalogPath
    if (-not (Test-Path -LiteralPath $targetFile -PathType Leaf)) {
        $sysCandidate = Get-ChildItem -LiteralPath $DriverFolder -Filter '*.sys' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $sysCandidate) {
            $targetFile = $sysCandidate.FullName
        } else {
            return [ordered]@{
                checked        = $false
                trusted_policy = $false
                is_self_signed = $false
                status         = 'ArtifactNotFound'
                target_file    = $targetFile
                reason         = 'No .cat or .sys file found to verify driver signature.'
            }
        }
    }

    $sig = Get-AuthenticodeSignature -FilePath $targetFile
    $status = if ($null -ne $sig) { $sig.Status.ToString() } else { 'Unknown' }
    $subject = if ($null -ne $sig -and $null -ne $sig.SignerCertificate) { [string]$sig.SignerCertificate.Subject } else { '' }
    $issuer = if ($null -ne $sig -and $null -ne $sig.SignerCertificate) { [string]$sig.SignerCertificate.Issuer } else { '' }
    $thumbprint = if ($null -ne $sig -and $null -ne $sig.SignerCertificate) { [string]$sig.SignerCertificate.Thumbprint } else { '' }
    $isSelfSigned = (-not [string]::IsNullOrWhiteSpace($subject)) -and ($subject -eq $issuer)
    $trusted = ($status -eq 'Valid') -and (-not $isSelfSigned)

    return [ordered]@{
        checked        = $true
        trusted_policy = $trusted
        is_self_signed = $isSelfSigned
        status         = $status
        subject        = $subject
        issuer         = $issuer
        thumbprint     = $thumbprint
        target_file    = $targetFile
        reason         = if ($trusted) { 'windows_trusted_signature' } elseif ($isSelfSigned) { 'self_signed_driver_rejected_by_default' } else { "untrusted_signature_status_$status" }
    }
}

function Save-OwnershipDriverSection {
    param(
        [string]$ManifestPath,
        [hashtable]$DriverSection,
        [string]$Policy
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
    $doc['inventory_policy'] = $Policy
    $doc['driver'] = $DriverSection

    ($doc | ConvertTo-Json -Depth 10) | Set-Content -LiteralPath $ManifestPath -Encoding UTF8
}

function Invoke-RollbackDriverInstall {
    param(
        [string[]]$CreatedInstanceIds,
        [string[]]$CreatedInfs
    )
    foreach ($id in $CreatedInstanceIds) {
        if (-not [string]::IsNullOrWhiteSpace($id) -and $id -notmatch '[\*\?]') {
            & pnputil.exe /remove-device "$id" 2>&1 | Out-Null
        }
    }
    foreach ($inf in $CreatedInfs) {
        if ($inf -match '^oem\d+\.inf$') {
            & pnputil.exe /delete-driver "$inf" 2>&1 | Out-Null
        }
    }
}

# Validate signing mode flags (Root Certificate Red Line).
if ($SignedDriverMode -and $AllowExperimentalSelfSignedCert) {
    Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
        status  = 'error'
        reason  = 'conflicting_signing_flags'
        message = 'Cannot combine -SignedDriverMode with -AllowExperimentalSelfSignedCert.'
    })
}

if ($AllowExperimentalSelfSignedCert -and -not $ConfirmSelfSignedRisk) {
    Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
        status  = 'blocked_root_cert_red_line'
        reason  = 'missing_explicit_confirmation'
        message = 'Refusing to import any self-signed root certificate without BOTH -AllowExperimentalSelfSignedCert AND -ConfirmSelfSignedRisk.'
    })
}

$effectiveSigningMode = if ($AllowExperimentalSelfSignedCert) { 'experimental_self_signed_opt_in' } else { 'signed_default' }

# Read-only inventory before any action.
$inventoryBefore = Get-HostInventory
$infPath = Join-Path $DriverDir $InfFileName
$catPath = Join-Path $DriverDir $CatalogFileName
$nefconPath = Join-Path $DriverDir $NefconFileName
$driverDirExists = Test-Path -LiteralPath $DriverDir -PathType Container
$infExists = Test-Path -LiteralPath $infPath -PathType Leaf
$nefconExists = Test-Path -LiteralPath $nefconPath -PathType Leaf

# Reuse existing virtual display adapter cleanly under KeepExisting policy.
$existingInstancesCount = @($inventoryBefore.vda_instances).Count
if ($existingInstancesCount -gt 0 -and $ExistingInventoryPolicy -eq 'KeepExisting') {
    $driverSection = [ordered]@{
        name                = 'PrismDeskVDA (Reused SudoMaker Virtual Display Adapter)'
        owned_by_prismdesk  = $false
        pnp_instance_ids    = @()
        inf_published_names = @()
        driver_dir          = $DriverDir
        signing_mode        = $effectiveSigningMode
        experimental_certs  = @()
        note                = 'Pre-existing SudoMaker Virtual Display Adapter reused untouched under KeepExisting policy.'
    }
    if (-not $isDryRun) {
        Save-OwnershipDriverSection -ManifestPath $OwnershipManifestPath -DriverSection $driverSection -Policy $ExistingInventoryPolicy
    }
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status             = 'reused_existing'
        signing_mode       = $effectiveSigningMode
        inventory_policy   = $ExistingInventoryPolicy
        existing_instances = $inventoryBefore.vda_instances
        ownership_manifest = $OwnershipManifestPath
        message            = 'Existing SudoMaker Virtual Display Adapter detected and reused untouched; PrismDesk did not claim ownership of pre-existing PnP instances.'
    })
}

$sigResult = if ($driverDirExists) {
    Test-DriverSigningPolicy -CatalogPath $catPath -DriverFolder $DriverDir
} else {
    [ordered]@{
        checked        = $false
        trusted_policy = $false
        is_self_signed = $false
        status         = 'DriverDirMissing'
        target_file    = $catPath
        reason         = 'Driver directory not staged on disk yet.'
    }
}

if ($isDryRun) {
    $plannedSteps = @(
        '1. Snapshot pre-existing VDA PnP Instance IDs and published oemXX.inf packages.',
        "2. Verify driver signing policy (mode=$effectiveSigningMode; NEVER silently import Root/TrustedPublisher certs)."
    )
    if ($AllowExperimentalSelfSignedCert -and $ConfirmSelfSignedRisk) {
        $plannedSteps += '2b. [EXPLICIT OPT-IN] Import user-confirmed personal-use cert into LocalMachine\Root & TrustedPublisher ONLY if absent, and record exact thumbprint in ownership.json.'
    }
    $plannedSteps += @(
        "3. Execute pnputil.exe /add-driver `"$infPath`" /install with WorkingDirectory=`"$DriverDir`" (strict quoted paths).",
        "4. If nefconc.exe is present, invoke `"$nefconPath`" with WorkingDirectory=`"$DriverDir`" and explicit quoted arguments for `"$HardwareId`" if no instance was created.",
        '5. Compute exact delta (After - Before) for PnP Instance IDs and published oemXX.inf names.',
        '6. Verify newly created virtual display adapter reaches Status=OK; rollback ONLY newly created Instance IDs and INF on failure.',
        "7. Persist ownership manifest to `"$OwnershipManifestPath`"."
    )

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                  = 'dry_run_plan'
        signing_mode            = $effectiveSigningMode
        root_cert_silent_import = $false
        inventory_policy        = $ExistingInventoryPolicy
        driver_dir              = $DriverDir
        driver_dir_exists       = $driverDirExists
        inf_path                = $infPath
        inf_exists              = $infExists
        nefcon_path             = $nefconPath
        nefcon_exists           = $nefconExists
        signature_check         = $sigResult
        inventory_before        = $inventoryBefore
        ownership_manifest_path = $OwnershipManifestPath
        planned_steps           = $plannedSteps
    })
}

if (-not $driverDirExists -or -not $infExists) {
    Write-ResultAndExit -ExitCode 3 -Payload ([ordered]@{
        status   = 'error'
        reason   = 'driver_files_missing'
        inf_path = $infPath
        message  = "PrismDeskVDA driver INF not found at '$infPath'."
    })
}

if (-not $AllowExperimentalSelfSignedCert) {
    if (-not $sigResult.trusted_policy) {
        Write-ResultAndExit -ExitCode 4 -Payload ([ordered]@{
            status          = 'blocked_untrusted_driver'
            reason          = $sigResult.reason
            signature_check = $sigResult
            message         = 'Driver failed Windows-trusted signing verification (self-signed or untrusted). PrismDesk refuses to silently import root certificates. Reuse an existing installed SudoVDA, provide a signed driver, or explicitly pass -AllowExperimentalSelfSignedCert -ConfirmSelfSignedRisk for personal-use self-signed installation.'
        })
    }
}

$importedCertRecords = @()
if ($AllowExperimentalSelfSignedCert -and $ConfirmSelfSignedRisk) {
    $certFile = $ExperimentalCertPath
    if ([string]::IsNullOrWhiteSpace($certFile)) {
        $cerCandidate = Get-ChildItem -LiteralPath $DriverDir -Filter '*.cer' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $cerCandidate) {
            $certFile = $cerCandidate.FullName
        }
    }
    if ([string]::IsNullOrWhiteSpace($certFile) -or -not (Test-Path -LiteralPath $certFile -PathType Leaf)) {
        Write-ResultAndExit -ExitCode 5 -Payload ([ordered]@{
            status  = 'error'
            reason  = 'experimental_cert_missing'
            message = 'Experimental self-signed mode enabled, but no .cer file was found or provided via -ExperimentalCertPath.'
        })
    }

    $certObj = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($certFile)
    $thumbprint = $certObj.Thumbprint
    foreach ($storePath in @('Cert:\LocalMachine\Root', 'Cert:\LocalMachine\TrustedPublisher')) {
        $alreadyPresent = Test-Path -LiteralPath (Join-Path $storePath $thumbprint)
        if (-not $alreadyPresent) {
            Import-Certificate -FilePath $certFile -CertStoreLocation $storePath | Out-Null
            $importedCertRecords += [ordered]@{
                thumbprint            = $thumbprint
                subject               = $certObj.Subject
                store                 = $storePath
                imported_by_prismdesk = $true
            }
        } else {
            $importedCertRecords += [ordered]@{
                thumbprint            = $thumbprint
                subject               = $certObj.Subject
                store                 = $storePath
                imported_by_prismdesk = $false
            }
        }
    }
}

$beforeInstanceIds = @($inventoryBefore.vda_instances | ForEach-Object { $_.instance_id })
$beforeInfs = @($inventoryBefore.vda_infs)

try {
    $pnpArgs = "/add-driver `"$infPath`" /install"
    $pnpProc = Start-Process -FilePath 'pnputil.exe' -ArgumentList $pnpArgs -WorkingDirectory $DriverDir -Wait -PassThru -NoNewWindow
    if ($pnpProc.ExitCode -notin @(0, 259, 3010)) {
        throw "pnputil.exe /add-driver failed with exit code $($pnpProc.ExitCode)."
    }

    $midInstances = @(Get-SudoVdaPnpInstances | ForEach-Object { $_.instance_id })
    $newMid = @($midInstances | Where-Object { $_ -notin $beforeInstanceIds })
    if ($newMid.Count -eq 0 -and $nefconExists) {
        $nefCreateArgs = "--create-device-node --hardware-id `"$HardwareId`" --class-name Display --class-guid 4d36e968-e325-11ce-bfc1-08002be10318"
        $nefCreateProc = Start-Process -FilePath $nefconPath -ArgumentList $nefCreateArgs -WorkingDirectory $DriverDir -Wait -PassThru -NoNewWindow
        if ($nefCreateProc.ExitCode -notin @(0, 3010)) {
            throw "nefconc.exe --create-device-node failed with exit code $($nefCreateProc.ExitCode)."
        }

        $nefInstallArgs = "--install-driver --inf-path `"$infPath`""
        $nefInstallProc = Start-Process -FilePath $nefconPath -ArgumentList $nefInstallArgs -WorkingDirectory $DriverDir -Wait -PassThru -NoNewWindow
        if ($nefInstallProc.ExitCode -notin @(0, 3010)) {
            throw "nefconc.exe --install-driver failed with exit code $($nefInstallProc.ExitCode)."
        }
    }

    $afterInstancesObj = @(Get-SudoVdaPnpInstances)
    $afterInstanceIds = @($afterInstancesObj | ForEach-Object { $_.instance_id })
    $afterInfs = @(Get-PublishedSudoVdaInfs)

    $createdInstanceIds = @($afterInstanceIds | Where-Object { $_ -notin $beforeInstanceIds })
    $createdInfs = @($afterInfs | Where-Object { $_ -notin $beforeInfs })

    $verifiedOk = $false
    foreach ($inst in $afterInstancesObj) {
        if ($inst.status -eq 'OK') {
            $verifiedOk = $true
            break
        }
    }
    if (-not $verifiedOk) {
        throw 'PrismDeskVDA installation completed but no adapter reported Status=OK.'
    }

    $driverSection = [ordered]@{
        name                = 'PrismDeskVDA (SudoMaker Virtual Display Adapter)'
        owned_by_prismdesk  = ($createdInstanceIds.Count -gt 0 -or $createdInfs.Count -gt 0)
        pnp_instance_ids    = @($createdInstanceIds)
        inf_published_names = @($createdInfs)
        driver_dir          = $DriverDir
        signing_mode        = $effectiveSigningMode
        experimental_certs  = @($importedCertRecords)
    }
    Save-OwnershipDriverSection -ManifestPath $OwnershipManifestPath -DriverSection $driverSection -Policy $ExistingInventoryPolicy

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status             = 'installed'
        signing_mode       = $effectiveSigningMode
        created_instances  = @($createdInstanceIds)
        created_infs       = @($createdInfs)
        experimental_certs = @($importedCertRecords)
        ownership_manifest = $OwnershipManifestPath
        reboot_required    = ($pnpProc.ExitCode -eq 3010)
    })
} catch {
    $afterInstancesRollback = @(Get-SudoVdaPnpInstances | ForEach-Object { $_.instance_id })
    $afterInfsRollback = @(Get-PublishedSudoVdaInfs)
    $rollbackInstances = @($afterInstancesRollback | Where-Object { $_ -notin $beforeInstanceIds })
    $rollbackInfs = @($afterInfsRollback | Where-Object { $_ -notin $beforeInfs })
    Invoke-RollbackDriverInstall -CreatedInstanceIds $rollbackInstances -CreatedInfs $rollbackInfs

    Write-ResultAndExit -ExitCode 6 -Payload ([ordered]@{
        status           = 'rolled_back'
        error            = $_.Exception.Message
        rolled_back_ids  = @($rollbackInstances)
        rolled_back_infs = @($rollbackInfs)
        message          = 'PrismDeskVDA driver installation failed and newly created artifacts were rolled back cleanly.'
    })
}
