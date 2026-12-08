<#
.SYNOPSIS
    Safe, read-only-first, ownership-tracked virtual audio sink helper for PrismDesk.

.DESCRIPTION
    Supports PrismDesk Remote Audio Privacy (local host mute while preserving remote client audio):
    - Read-only first: detects existing healthy virtual audio render devices via Get-PnpDevice
      (Steam Streaming Speakers, VB-Cable / VB-Audio, VoiceMeeter, Virtual Audio Driver).
    - If a healthy virtual audio device is already present on the PC, reports REUSED_EXISTING
      and exits 0 without modifying drivers, audio settings, or claiming ownership.
    - If -DriverDir contains a Windows-trusted signed .inf driver bundle, installs via
      pnputil.exe /add-driver with strict quoted paths, tracks exact Before/After PnP Instance IDs
      and published oemXX.inf names, rolls back newly created artifacts on failure, and persists
      %ProgramData%\PrismDesk\audio-ownership.json for clean, ownership-scoped uninstallation.
    - Root Certificate Red Line: NEVER imports self-signed or untrusted root certificates.
    - If no virtual audio device is present and no signed .inf bundle is staged in -DriverDir,
      prints clear non-destructive guidance and exits 0.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [string]$DriverDir = 'C:\Program Files\PrismDesk\driver-audio',

    [string]$OwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\audio-ownership.json'),

    [ValidateSet('KeepExisting', 'Managed')]
    [string]$ExistingInventoryPolicy = 'KeepExisting',

    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$isDryRun = [bool]($DryRun -or $WhatIfPreference)

$VirtualAudioNamePattern = '(Steam Streaming Speakers|VB-Audio|VB-Cable|CABLE Input|VoiceMeeter|Virtual Audio Driver|PrismDesk Virtual Audio)'
$VirtualAudioInfPattern = '(steamstreaming|vbaudio|vbcable|voicemeeter|virtualaudio|prismdeskaudio).*\.inf'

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

function Get-VirtualAudioPnpDevices {
    param(
        [switch]$HealthyOnly
    )
    $devices = @()
    try {
        if (Get-Command Get-PnpDevice -ErrorAction SilentlyContinue) {
            $candidates = Get-PnpDevice -ErrorAction SilentlyContinue | Where-Object {
                $className = if ($null -ne $_.Class) { [string]$_.Class } else { '' }
                $friendly = if ($null -ne $_.FriendlyName) { [string]$_.FriendlyName } else { '' }
                $instanceId = if ($null -ne $_.InstanceId) { [string]$_.InstanceId } else { '' }
                $status = if ($null -ne $_.Status) { [string]$_.Status } else { '' }

                $isAudioClass = ($className -in @('MEDIA', 'AudioEndpoint', 'Sound')) -or [string]::IsNullOrWhiteSpace($className)
                $isCaptureEndpoint = ($className -eq 'AudioEndpoint') -and ($instanceId -match '^SWD\\MMDEVAPI\\\{0\.0\.1\.')
                $matchesName = ($friendly -match $VirtualAudioNamePattern) -or ($instanceId -match $VirtualAudioNamePattern)
                $isHealthy = (-not $HealthyOnly) -or ($status -eq 'OK')

                $isAudioClass -and (-not $isCaptureEndpoint) -and $matchesName -and $isHealthy
            }
            foreach ($d in $candidates) {
                if (-not [string]::IsNullOrWhiteSpace($d.InstanceId)) {
                    $devices += [ordered]@{
                        instance_id   = [string]$d.InstanceId
                        friendly_name = [string]$d.FriendlyName
                        class         = [string]$d.Class
                        status        = [string]$d.Status
                    }
                }
            }
        }
    } catch {
        # Best-effort read-only inventory
    }
    return @($devices)
}

function Get-PublishedVirtualAudioInfs {
    param(
        [string]$ExtraInfFileName = ''
    )
    $published = @()
    $extraPattern = ''
    if (-not [string]::IsNullOrWhiteSpace($ExtraInfFileName)) {
        $extraPattern = '^' + [regex]::Escape($ExtraInfFileName.ToLowerInvariant()) + '$'
    }
    try {
        $output = & pnputil.exe /enum-drivers 2>$null
        $currentPublished = $null
        foreach ($line in $output) {
            if ($line -match '^\s*Published Name\s*:\s*(oem\d+\.inf)\s*$') {
                $currentPublished = $Matches[1].ToLowerInvariant()
            } elseif ($line -match '^\s*Original Name\s*:\s*(.+?)\s*$') {
                $orig = $Matches[1].Trim().ToLowerInvariant()
                if ($null -ne $currentPublished) {
                    $matched = ($orig -match $VirtualAudioInfPattern)
                    if (-not $matched -and -not [string]::IsNullOrWhiteSpace($extraPattern)) {
                        $matched = ($orig -match $extraPattern)
                    }
                    if ($matched) {
                        $published += $currentPublished
                    }
                }
            }
        }
    } catch {
        # Best-effort read-only inventory
    }
    return @($published | Select-Object -Unique)
}

function Test-AudioDriverSignature {
    param(
        [string]$DriverFolder,
        [string]$InfPath
    )
    $infBase = [System.IO.Path]::GetFileNameWithoutExtension($InfPath)
    $targetFile = Join-Path $DriverFolder "$infBase.cat"
    if (-not (Test-Path -LiteralPath $targetFile -PathType Leaf)) {
        $catCandidate = Get-ChildItem -LiteralPath $DriverFolder -Filter '*.cat' -File -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($null -ne $catCandidate) {
            $targetFile = $catCandidate.FullName
        } else {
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
                    reason         = 'No .cat or .sys file found alongside the .inf bundle to verify signature.'
                }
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
        reason         = if ($trusted) { 'windows_trusted_signature' } elseif ($isSelfSigned) { 'self_signed_driver_rejected' } else { "untrusted_signature_status_$status" }
    }
}

function Save-AudioOwnershipManifest {
    param(
        [string]$ManifestPath,
        [hashtable]$AudioDriverSection,
        [string]$Policy
    )
    $parentDir = Split-Path -Parent $ManifestPath
    if (-not (Test-Path -LiteralPath $parentDir)) {
        New-Item -ItemType Directory -Path $parentDir -Force | Out-Null
    }

    $doc = [ordered]@{
        schema_version   = 1
        product          = 'PrismDesk'
        component        = 'virtual_audio'
        installed_at     = (Get-Date).ToUniversalTime().ToString('o')
        updated_at       = (Get-Date).ToUniversalTime().ToString('o')
        inventory_policy = $Policy
        audio_driver     = $AudioDriverSection
    }

    ($doc | ConvertTo-Json -Depth 10) | Set-Content -LiteralPath $ManifestPath -Encoding UTF8
}

function Invoke-RollbackAudioDriverInstall {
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

function Resolve-StagedAudioInf {
    param([string]$RootDriverDir)
    if ([string]::IsNullOrWhiteSpace($RootDriverDir) -or -not (Test-Path -LiteralPath $RootDriverDir -PathType Container)) {
        return $null
    }
    $searchDirs = @(
        (Join-Path $RootDriverDir 'payload'),
        $RootDriverDir
    ) | Where-Object { Test-Path -LiteralPath $_ -PathType Container }

    foreach ($dir in $searchDirs) {
        $infs = @(Get-ChildItem -LiteralPath $dir -Filter '*.inf' -File -ErrorAction SilentlyContinue)
        if ($infs.Count -gt 0) {
            $preferred = $infs | Where-Object { $_.Name -match 'SteamStreamingSpeakers' } | Select-Object -First 1
            $chosen = if ($null -ne $preferred) { $preferred } else { $infs[0] }
            return [ordered]@{
                driver_folder = $dir
                inf_path      = $chosen.FullName
                inf_file_name = $chosen.Name
            }
        }
    }
    return $null
}

function Get-InfRootHardwareMetadata {
    param([string]$InfPath)
    $classGuid = '{4d36e96c-e325-11ce-bfc1-08002be10318}' # MEDIA default
    $className = 'MEDIA'
    $hardwareId = ''
    try {
        $lines = Get-Content -LiteralPath $InfPath -ErrorAction Stop
        foreach ($line in $lines) {
            $trimmed = $line.Trim()
            if ($trimmed -match '^;' -or [string]::IsNullOrWhiteSpace($trimmed)) { continue }
            if ($trimmed -match '^ClassGUID\s*=\s*(\{[0-9A-Fa-f\-]+\})') {
                $classGuid = $Matches[1]
            } elseif ($trimmed -match '^Class\s*=\s*([A-Za-z0-9_]+)') {
                $className = $Matches[1]
            } elseif ([string]::IsNullOrWhiteSpace($hardwareId) -and $trimmed -match ',\s*(ROOT\\[A-Za-z0-9_\.\-&]+)') {
                $hardwareId = $Matches[1]
            }
        }
    } catch {
        # Best-effort parse; caller handles empty hardwareId
    }
    return [ordered]@{
        class_name  = $className
        class_guid  = $classGuid
        hardware_id = $hardwareId
    }
}

function Install-RootEnumeratedAudioDevice {
    param(
        [string]$InfPath,
        [string]$HardwareId,
        [string]$ClassGuid,
        [string]$ClassName = 'MEDIA'
    )
    if ([string]::IsNullOrWhiteSpace($HardwareId)) {
        return [ordered]@{ invoked = $false; created = $false; reboot_required = $false; reason = 'no_root_hardware_id' }
    }

    if (-not ('PrismDesk.NativeSetupApiAudioInstaller' -as [type])) {
        $csharp = @'
using System;
using System.Runtime.InteropServices;
using System.Text;

namespace PrismDesk {
    public static class NativeSetupApiAudioInstaller {
        private const uint DICD_GENERATE_ID = 0x00000001;
        private const uint SPDRP_HARDWAREID = 0x00000001;
        private const uint DIF_REGISTERDEVICE = 0x00000019;
        private const uint INSTALLFLAG_FORCE = 0x00000001;

        [StructLayout(LayoutKind.Sequential)]
        private struct SP_DEVINFO_DATA {
            public uint cbSize;
            public Guid ClassGuid;
            public uint DevInst;
            public IntPtr Reserved;
        }

        [DllImport("setupapi.dll", SetLastError = true)]
        private static extern IntPtr SetupDiCreateDeviceInfoList(ref Guid ClassGuid, IntPtr hwndParent);

        [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool SetupDiCreateDeviceInfoW(
            IntPtr DeviceInfoSet,
            string DeviceName,
            ref Guid ClassGuid,
            string DeviceDescription,
            IntPtr hwndParent,
            uint CreationFlags,
            ref SP_DEVINFO_DATA DeviceInfoData);

        [DllImport("setupapi.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool SetupDiSetDeviceRegistryPropertyW(
            IntPtr DeviceInfoSet,
            ref SP_DEVINFO_DATA DeviceInfoData,
            uint Property,
            byte[] PropertyBuffer,
            uint PropertyBufferSize);

        [DllImport("setupapi.dll", SetLastError = true)]
        private static extern bool SetupDiCallClassInstaller(
            uint InstallFunction,
            IntPtr DeviceInfoSet,
            ref SP_DEVINFO_DATA DeviceInfoData);

        [DllImport("setupapi.dll", SetLastError = true)]
        private static extern bool SetupDiDestroyDeviceInfoList(IntPtr DeviceInfoSet);

        [DllImport("newdev.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        private static extern bool UpdateDriverForPlugAndPlayDevicesW(
            IntPtr hwndParent,
            string HardwareId,
            string FullInfPath,
            uint InstallFlags,
            out bool bRebootRequired);

        public static bool CreateRootAndInstall(string infPath, string hardwareId, string classGuidStr, string className, out bool rebootRequired, out string errorMessage) {
            rebootRequired = false;
            errorMessage = string.Empty;
            Guid classGuid = new Guid(classGuidStr);
            IntPtr devInfoSet = SetupDiCreateDeviceInfoList(ref classGuid, IntPtr.Zero);
            if (devInfoSet == IntPtr.Zero || devInfoSet == new IntPtr(-1)) {
                errorMessage = "SetupDiCreateDeviceInfoList failed: Win32=" + Marshal.GetLastWin32Error();
                return false;
            }
            try {
                SP_DEVINFO_DATA devInfoData = new SP_DEVINFO_DATA();
                devInfoData.cbSize = (uint)Marshal.SizeOf(typeof(SP_DEVINFO_DATA));
                if (!SetupDiCreateDeviceInfoW(devInfoSet, className, ref classGuid, null, IntPtr.Zero, DICD_GENERATE_ID, ref devInfoData)) {
                    errorMessage = "SetupDiCreateDeviceInfoW failed: Win32=" + Marshal.GetLastWin32Error();
                    return false;
                }
                // REG_MULTI_SZ requires double null terminator
                byte[] hwIdBytes = Encoding.Unicode.GetBytes(hardwareId + "\0\0");
                if (!SetupDiSetDeviceRegistryPropertyW(devInfoSet, ref devInfoData, SPDRP_HARDWAREID, hwIdBytes, (uint)hwIdBytes.Length)) {
                    errorMessage = "SetupDiSetDeviceRegistryPropertyW(SPDRP_HARDWAREID) failed: Win32=" + Marshal.GetLastWin32Error();
                    return false;
                }
                if (!SetupDiCallClassInstaller(DIF_REGISTERDEVICE, devInfoSet, ref devInfoData)) {
                    errorMessage = "SetupDiCallClassInstaller(DIF_REGISTERDEVICE) failed: Win32=" + Marshal.GetLastWin32Error();
                    return false;
                }
            } finally {
                SetupDiDestroyDeviceInfoList(devInfoSet);
            }

            if (!UpdateDriverForPlugAndPlayDevicesW(IntPtr.Zero, hardwareId, infPath, INSTALLFLAG_FORCE, out rebootRequired)) {
                errorMessage = "UpdateDriverForPlugAndPlayDevicesW failed: Win32=" + Marshal.GetLastWin32Error();
                return false;
            }
            return true;
        }
    }
}
'@
        Add-Type -TypeDefinition $csharp -Language CSharp -ErrorAction Stop
    }

    $rebootReq = $false
    $errMsg = ''
    $ok = [PrismDesk.NativeSetupApiAudioInstaller]::CreateRootAndInstall($InfPath, $HardwareId, $ClassGuid, $ClassName, [ref]$rebootReq, [ref]$errMsg)
    if (-not $ok) {
        throw "Root virtual audio node installation failed ($HardwareId): $errMsg"
    }
    return [ordered]@{
        invoked         = $true
        created         = $true
        reboot_required = $rebootReq
        hardware_id     = $HardwareId
    }
}

# Step 1: Read-only detection of existing healthy virtual audio render devices.
$healthyVirtualAudio = @(Get-VirtualAudioPnpDevices -HealthyOnly)

if ($healthyVirtualAudio.Count -gt 0 -and $ExistingInventoryPolicy -eq 'KeepExisting') {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status             = 'REUSED_EXISTING'
        inventory_policy   = $ExistingInventoryPolicy
        detected_devices   = $healthyVirtualAudio
        ownership_manifest = $OwnershipManifestPath
        touched_system     = $false
        message            = 'Healthy virtual audio render device already present; reused untouched without modifying drivers or claiming ownership.'
    })
}

# Step 2: Check for a staged .inf bundle in -DriverDir (supports flat or payload\ subfolder).
$resolvedInf = Resolve-StagedAudioInf -RootDriverDir $DriverDir

if ($null -eq $resolvedInf) {
    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status           = 'GUIDANCE_ONLY'
        inventory_policy = $ExistingInventoryPolicy
        driver_dir       = $DriverDir
        detected_devices = $healthyVirtualAudio
        touched_system   = $false
        message          = 'No healthy virtual audio device detected and no signed .inf driver bundle found in -DriverDir. PrismDesk will safely fall back to physical endpoint mute until a virtual audio sink is installed.'
        guidance         = @(
            'Option 1 (Recommended): Install VB-Audio Virtual Cable (VB-Cable) or enable Steam Streaming Speakers so local host speakers stay silent while the remote client preserves audio.',
            'Option 2 (VoiceMeeter): If you already use VoiceMeeter, ensure its virtual audio device is enabled and Status=OK in Device Manager.',
            "Option 3 (Bundled Signed INF): Place a Windows-signed virtual audio .inf/.cat/.sys driver package inside '$DriverDir\payload' and re-run install-virtual-audio.ps1 as Administrator."
        )
    })
}

$effectiveDriverDir = $resolvedInf.driver_folder
$infPath = $resolvedInf.inf_path
$infFileName = $resolvedInf.inf_file_name
$infMeta = Get-InfRootHardwareMetadata -InfPath $infPath
$sigResult = Test-AudioDriverSignature -DriverFolder $effectiveDriverDir -InfPath $infPath

$beforeDevices = @(Get-VirtualAudioPnpDevices)
$beforeDriverDevices = @($beforeDevices | Where-Object { $_.class -ne 'AudioEndpoint' -and $_.instance_id -notmatch '^SWD\\MMDEVAPI\\' })
$beforeInstanceIds = @($beforeDriverDevices | ForEach-Object { $_.instance_id })
$beforeInfs = @(Get-PublishedVirtualAudioInfs -ExtraInfFileName $infFileName)

if ($isDryRun) {
    $plannedSteps = @(
        '1. Snapshot pre-existing virtual audio PnP Instance IDs and published oemXX.inf packages.',
        '2. Verify Windows-trusted Authenticode signature on the staged virtual audio .cat/.sys package (NEVER import self-signed root certificates).',
        "3. Execute pnputil.exe /add-driver `"$infPath`" /install with WorkingDirectory=`"$effectiveDriverDir`".",
        $(if (-not [string]::IsNullOrWhiteSpace($infMeta.hardware_id)) { "4. If no root device node exists yet, create root-enumerated MEDIA device '$($infMeta.hardware_id)' via native SetupAPI + UpdateDriverForPlugAndPlayDevicesW." } else { '4. Enumerate attached virtual audio PnP device nodes.' }),
        '5. Compute exact delta (After - Before) for newly created PnP Instance IDs and published oemXX.inf names.',
        "6. Persist ownership manifest to `"$OwnershipManifestPath`" so uninstall-virtual-audio.ps1 only removes PrismDesk-owned artifacts."
    )

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                  = 'DRY_RUN_PLAN'
        inventory_policy        = $ExistingInventoryPolicy
        driver_dir              = $effectiveDriverDir
        inf_path                = $infPath
        hardware_id             = $infMeta.hardware_id
        class_guid              = $infMeta.class_guid
        signature_check         = $sigResult
        before_devices          = $beforeDevices
        before_infs             = $beforeInfs
        ownership_manifest_path = $OwnershipManifestPath
        planned_steps           = $plannedSteps
    })
}

if (-not $sigResult.trusted_policy) {
    Write-ResultAndExit -ExitCode 4 -Payload ([ordered]@{
        status          = 'BLOCKED_UNTRUSTED_DRIVER'
        reason          = $sigResult.reason
        inf_path        = $infPath
        signature_check = $sigResult
        touched_system  = $false
        message         = 'Virtual audio driver failed Windows-trusted signature verification. PrismDesk refuses to install untrusted/self-signed audio drivers or import root certificates.'
    })
}

try {
    $pnpArgs = "/add-driver `"$infPath`" /install"
    $pnpProc = Start-Process -FilePath 'pnputil.exe' -ArgumentList $pnpArgs -WorkingDirectory $effectiveDriverDir -Wait -PassThru -NoNewWindow
    if ($pnpProc.ExitCode -notin @(0, 259, 3010)) {
        throw "pnputil.exe /add-driver failed with exit code $($pnpProc.ExitCode)."
    }

    $rebootRequired = ($pnpProc.ExitCode -eq 3010)

    # Check whether pnputil attached a virtual audio driver device; if this is a fresh PC with a
    # ROOT\* hardware ID (e.g. ROOT\SteamStreamingSpeakers), create the root device node natively.
    $midDriverDevices = @(
        Get-VirtualAudioPnpDevices |
            Where-Object { $_.class -ne 'AudioEndpoint' -and $_.instance_id -notmatch '^SWD\\MMDEVAPI\\' }
    )
    $midCreatedIds = @($midDriverDevices | ForEach-Object { $_.instance_id } | Where-Object { $_ -notin $beforeInstanceIds })
    $rootNodeResult = $null
    if ($midCreatedIds.Count -eq 0 -and -not [string]::IsNullOrWhiteSpace($infMeta.hardware_id)) {
        $rootNodeResult = Install-RootEnumeratedAudioDevice -InfPath $infPath -HardwareId $infMeta.hardware_id -ClassGuid $infMeta.class_guid -ClassName $infMeta.class_name
        if ($rootNodeResult.reboot_required) {
            $rebootRequired = $true
        }
        Start-Sleep -Milliseconds 500
    }

    $afterDevices = @(Get-VirtualAudioPnpDevices)
    $afterDriverDevices = @($afterDevices | Where-Object { $_.class -ne 'AudioEndpoint' -and $_.instance_id -notmatch '^SWD\\MMDEVAPI\\' })
    $afterInstanceIds = @($afterDriverDevices | ForEach-Object { $_.instance_id })
    $afterInfs = @(Get-PublishedVirtualAudioInfs -ExtraInfFileName $infFileName)

    $createdInstanceIds = @($afterInstanceIds | Where-Object { $_ -notin $beforeInstanceIds })
    $createdInfs = @($afterInfs | Where-Object { $_ -notin $beforeInfs })
    $createdNames = @(
        $afterDriverDevices |
            Where-Object { $_.instance_id -in $createdInstanceIds } |
            ForEach-Object { $_.friendly_name }
    )

    $audioDriverSection = [ordered]@{
        name                = 'PrismDesk Virtual Audio Sink'
        owned_by_prismdesk  = ($createdInstanceIds.Count -gt 0 -or $createdInfs.Count -gt 0)
        pnp_instance_ids    = @($createdInstanceIds)
        inf_published_names = @($createdInfs)
        device_names        = @($createdNames)
        hardware_id         = $infMeta.hardware_id
        driver_dir          = $effectiveDriverDir
        inf_file            = $infFileName
        signer_subject      = $sigResult.subject
        signer_thumbprint   = $sigResult.thumbprint
    }

    Save-AudioOwnershipManifest -ManifestPath $OwnershipManifestPath -AudioDriverSection $audioDriverSection -Policy $ExistingInventoryPolicy

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status             = 'INSTALLED'
        created_instances  = @($createdInstanceIds)
        created_infs       = @($createdInfs)
        device_names       = @($createdNames)
        root_node_install  = $rootNodeResult
        ownership_manifest = $OwnershipManifestPath
        reboot_required    = $rebootRequired
        message            = 'Signed virtual audio driver installed and recorded in audio-ownership.json.'
    })
} catch {
    $rollbackAfterIds = @(
        Get-VirtualAudioPnpDevices |
            Where-Object { $_.class -ne 'AudioEndpoint' -and $_.instance_id -notmatch '^SWD\\MMDEVAPI\\' } |
            ForEach-Object { $_.instance_id }
    )
    $rollbackAfterInfs = @(Get-PublishedVirtualAudioInfs -ExtraInfFileName $infFileName)
    $rollbackIds = @($rollbackAfterIds | Where-Object { $_ -notin $beforeInstanceIds })
    $rollbackInfs = @($rollbackAfterInfs | Where-Object { $_ -notin $beforeInfs })
    Invoke-RollbackAudioDriverInstall -CreatedInstanceIds $rollbackIds -CreatedInfs $rollbackInfs

    Write-ResultAndExit -ExitCode 6 -Payload ([ordered]@{
        status           = 'ROLLED_BACK'
        error            = $_.Exception.Message
        rolled_back_ids  = @($rollbackIds)
        rolled_back_infs = @($rollbackInfs)
        message          = 'Virtual audio driver installation failed and newly created artifacts were rolled back cleanly.'
    })
}
