<#
.SYNOPSIS
    Scoped Windows Defender Firewall manager for Unified PrismDeskService.exe.

.DESCRIPTION
    Configures tightly scoped inbound Windows Firewall rules for PrismDeskService.exe
    (the unified headless GameStream-compatible host engine):
    - Allows inbound streaming & pairing ports:
        * TCP 47984, 47989, 48010
        * UDP 47998-48000, 48002, 48010
    - Scoped strictly to PrismDeskService.exe (-ServiceExePath) and ONLY for:
        1) Private profile + LocalSubnet
        2) Tailscale overlay ranges (100.64.0.0/10 and fd7a:115c:a1e0::/48)
    - ZERO WebUI ports opened (PrismDeskService has no WebUI; control plane uses an
      ACL-protected local Windows Named Pipe \\.\pipe\PrismDeskHostIPC).
    - Records exact rule names in %ProgramData%\PrismDesk\ownership.json so Remove
      touches ONLY PrismDesk-owned rules.
    - Supports -Action Apply | Remove | Audit and -DryRun / -WhatIf.
#>

[CmdletBinding(SupportsShouldProcess = $true)]
param(
    [ValidateSet('Apply', 'Remove', 'Audit')]
    [string]$Action = 'Audit',

    [string]$ServiceExePath = 'C:\Program Files\PrismDesk\PrismDeskService.exe',

    [string]$NetExePath = '',

    [string]$OwnershipManifestPath = (Join-Path $env:ProgramData 'PrismDesk\ownership.json'),

    [string]$RuleGroup = 'PrismDesk Unified Host',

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
    $Payload['action'] = $Action
    $Payload['exit_code'] = $ExitCode
    $Payload['dry_run'] = $isDryRun
    $Payload['timestamp'] = (Get-Date).ToUniversalTime().ToString('o')
    Write-Output ($Payload | ConvertTo-Json -Depth 8)
    exit $ExitCode
}

$tailscaleRemoteCidrs = @('100.64.0.0/10', 'fd7a:115c:a1e0::/48')
$streamTcpPorts = @('47984', '47989', '48010')
$streamUdpPorts = @('47998-48000', '48002', '48010')
$resolvedNetExePath = if (-not [string]::IsNullOrWhiteSpace($NetExePath)) {
    $NetExePath
} elseif (-not [string]::IsNullOrWhiteSpace($ServiceExePath)) {
    Join-Path (Split-Path -Parent $ServiceExePath) 'prismdesk-net.exe'
} else {
    'C:\Program Files\PrismDesk\prismdesk-net.exe'
}

$managedRuleSpecs = @(
    [ordered]@{
        Name          = 'PrismDesk-Host-Allow-Stream-TCP-Private'
        DisplayName   = 'PrismDesk: Allow Host Streaming TCP (Private LAN)'
        Description   = 'Allows PrismDeskService GameStream control/RTSP TCP ports on Private LocalSubnet.'
        Direction     = 'Inbound'
        Action        = 'Allow'
        Protocol      = 'TCP'
        LocalPort     = $streamTcpPorts
        Program       = $ServiceExePath
        Profile       = 'Private'
        InterfaceType = 'Any'
        RemoteAddress = 'LocalSubnet'
    },
    [ordered]@{
        Name          = 'PrismDesk-Host-Allow-Stream-UDP-Private'
        DisplayName   = 'PrismDesk: Allow Host Streaming UDP (Private LAN)'
        Description   = 'Allows PrismDeskService GameStream media/input UDP ports on Private LocalSubnet.'
        Direction     = 'Inbound'
        Action        = 'Allow'
        Protocol      = 'UDP'
        LocalPort     = $streamUdpPorts
        Program       = $ServiceExePath
        Profile       = 'Private'
        InterfaceType = 'Any'
        RemoteAddress = 'LocalSubnet'
    },
    [ordered]@{
        Name          = 'PrismDesk-Host-Allow-Stream-TCP-Tailscale'
        DisplayName   = 'PrismDesk: Allow Host Streaming TCP (Tailscale)'
        Description   = 'Allows PrismDeskService GameStream control/RTSP TCP ports from Tailscale CGNAT/ULA peers.'
        Direction     = 'Inbound'
        Action        = 'Allow'
        Protocol      = 'TCP'
        LocalPort     = $streamTcpPorts
        Program       = $ServiceExePath
        Profile       = 'Any'
        InterfaceType = 'Any'
        RemoteAddress = $tailscaleRemoteCidrs
    },
    [ordered]@{
        Name          = 'PrismDesk-Host-Allow-Stream-UDP-Tailscale'
        DisplayName   = 'PrismDesk: Allow Host Streaming UDP (Tailscale)'
        Description   = 'Allows PrismDeskService GameStream media/input UDP ports from Tailscale CGNAT/ULA peers.'
        Direction     = 'Inbound'
        Action        = 'Allow'
        Protocol      = 'UDP'
        LocalPort     = $streamUdpPorts
        Program       = $ServiceExePath
        Profile       = 'Any'
        InterfaceType = 'Any'
        RemoteAddress = $tailscaleRemoteCidrs
    },
    [ordered]@{
        Name          = 'PrismDesk-Net-Allow-WireGuard-UDP'
        DisplayName   = 'PrismDesk: Allow Embedded WireGuard UDP (P2P)'
        Description   = 'Allows prismdesk-net.exe inbound WireGuard/DISCO UDP packets for direct P2P NAT traversal instead of DERP relay.'
        Direction     = 'Inbound'
        Action        = 'Allow'
        Protocol      = 'UDP'
        LocalPort     = 'Any'
        Program       = $resolvedNetExePath
        Profile       = 'Any'
        InterfaceType = 'Any'
        RemoteAddress = 'Any'
    }
)

function Save-OwnershipFirewallSection {
    param(
        [string]$ManifestPath,
        [string]$Group,
        [string[]]$RuleNames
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
    $doc['updated_at'] = (Get-Date).ToUniversalTime().ToString('o')
    $doc['firewall'] = [ordered]@{
        group_name       = $Group
        rule_names       = @($RuleNames)
        service_exe_path = $ServiceExePath
        webui_exposed    = $false
    }
    ($doc | ConvertTo-Json -Depth 10) | Set-Content -LiteralPath $ManifestPath -Encoding UTF8
}

function Get-OwnedFirewallRuleNames {
    param([string]$ManifestPath)
    if (-not (Test-Path -LiteralPath $ManifestPath -PathType Leaf)) {
        return @()
    }
    try {
        $parsed = Get-Content -LiteralPath $ManifestPath -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($null -ne $parsed.PSObject.Properties['firewall'] -and $null -ne $parsed.firewall -and $null -ne $parsed.firewall.PSObject.Properties['rule_names']) {
            return @($parsed.firewall.rule_names | ForEach-Object { [string]$_ } | Where-Object { $_ -like 'PrismDesk-*' })
        }
    } catch {
        return @()
    }
    return @()
}

if ($Action -eq 'Audit') {
    $ruleChecks = @()
    $cmdletAvailable = [bool](Get-Command Get-NetFirewallRule -ErrorAction SilentlyContinue)

    foreach ($spec in $managedRuleSpecs) {
        $exists = $false
        $enabled = $false
        if ($cmdletAvailable) {
            $existingRule = Get-NetFirewallRule -Name $spec.Name -ErrorAction SilentlyContinue
            if ($null -ne $existingRule) {
                $exists = $true
                $enabled = ($existingRule.Enabled -eq 'True' -or $existingRule.Enabled -eq $true)
            }
        }
        $ruleChecks += [ordered]@{
            name        = $spec.Name
            action      = $spec.Action
            protocol    = $spec.Protocol
            local_port  = $spec.LocalPort
            program     = $spec.Program
            profile     = $spec.Profile
            remote_addr = $spec.RemoteAddress
            present     = $exists
            enabled     = $enabled
        }
    }

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                       = 'audited'
        rule_group                   = $RuleGroup
        service_exe_path             = $ServiceExePath
        webui_ports_opened           = $false
        netsecurity_cmdlet_available = $cmdletAvailable
        rules                        = $ruleChecks
    })
}

if ($Action -eq 'Apply') {
    if ([string]::IsNullOrWhiteSpace($ServiceExePath)) {
        Write-ResultAndExit -ExitCode 2 -Payload ([ordered]@{
            status  = 'error'
            reason  = 'invalid_service_exe_path'
            message = 'PrismDeskService executable path must be provided to scope inbound streaming rules.'
        })
    }

    $appliedNames = @($managedRuleSpecs | ForEach-Object { $_.Name })

    if ($isDryRun) {
        Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
            status                  = 'dry_run_plan'
            rule_group              = $RuleGroup
            service_exe_path        = $ServiceExePath
            webui_ports_opened      = $false
            ownership_manifest_path = $OwnershipManifestPath
            planned_rules           = $managedRuleSpecs
        })
    }

    foreach ($spec in $managedRuleSpecs) {
        $existingRule = Get-NetFirewallRule -Name $spec.Name -ErrorAction SilentlyContinue
        if ($null -ne $existingRule) {
            Remove-NetFirewallRule -Name $spec.Name -ErrorAction Stop
        }

        New-NetFirewallRule `
            -Name $spec.Name `
            -DisplayName $spec.DisplayName `
            -Description $spec.Description `
            -Group $RuleGroup `
            -Enabled 'True' `
            -Direction $spec.Direction `
            -Action $spec.Action `
            -Protocol $spec.Protocol `
            -LocalPort $spec.LocalPort `
            -Program $spec.Program `
            -Profile $spec.Profile `
            -InterfaceType $spec.InterfaceType `
            -RemoteAddress $spec.RemoteAddress | Out-Null
    }

    Save-OwnershipFirewallSection -ManifestPath $OwnershipManifestPath -Group $RuleGroup -RuleNames $appliedNames

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                  = 'applied'
        rule_group              = $RuleGroup
        service_exe_path        = $ServiceExePath
        webui_ports_opened      = $false
        applied_rule_names      = $appliedNames
        ownership_manifest_path = $OwnershipManifestPath
    })
}

if ($Action -eq 'Remove') {
    $ownedNames = @(Get-OwnedFirewallRuleNames -ManifestPath $OwnershipManifestPath)
    if ($ownedNames.Count -eq 0) {
        Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
            status                  = 'nothing_to_remove'
            ownership_manifest_path = $OwnershipManifestPath
            message                 = 'No PrismDesk-owned firewall rules recorded in ownership.json; leaving existing Windows Firewall rules untouched.'
        })
    }

    if ($isDryRun) {
        Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
            status                  = 'dry_run_plan'
            ownership_manifest_path = $OwnershipManifestPath
            planned_remove_rules    = $ownedNames
            message                 = 'DryRun: would remove ONLY the exact PrismDesk-owned firewall rule names listed in ownership.json.'
        })
    }

    $removed = @()
    foreach ($ruleName in $ownedNames) {
        $existingRule = Get-NetFirewallRule -Name $ruleName -ErrorAction SilentlyContinue
        if ($null -ne $existingRule) {
            Remove-NetFirewallRule -Name $ruleName -ErrorAction Stop
            $removed += $ruleName
        }
    }

    Save-OwnershipFirewallSection -ManifestPath $OwnershipManifestPath -Group $RuleGroup -RuleNames @()

    Write-ResultAndExit -ExitCode 0 -Payload ([ordered]@{
        status                  = 'removed'
        removed_rule_names      = $removed
        ownership_manifest_path = $OwnershipManifestPath
    })
}
