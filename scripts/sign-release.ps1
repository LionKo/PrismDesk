# Detached application signature. The private key stays in the publisher's Windows CNG store.
param([Parameter(Mandatory=$true)][string]$Installer)
$ErrorActionPreference = 'Stop'
$file = Get-Item -LiteralPath $Installer
if ($file.Name -notmatch '^PrismDesk-Setup-(\d+\.\d+\.\d+)-x64\.exe$') { throw 'Expected a stable PrismDesk installer' }
$version = $Matches[1]
$conf = Get-Content -LiteralPath "$PSScriptRoot\..\src-tauri\tauri.conf.json" -Raw -Encoding UTF8 | ConvertFrom-Json
if ($version -ne $conf.version) { throw 'Installer version must match the release source' }
$hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
$message = [Text.Encoding]::ASCII.GetBytes("PrismDesk-Windows-x64-v1 $version $hash")
$key = [Security.Cryptography.CngKey]::Open('PrismDesk.Release.RSA.v1')
$rsa = [Security.Cryptography.RSACng]::new($key)
try {
    $pin = [IO.File]::ReadAllText("$PSScriptRoot\..\core-host\src\release-key.hex").Trim()
    $public = [BitConverter]::ToString($rsa.ExportParameters($false).Modulus).Replace('-','').ToLowerInvariant()
    if ($pin -cne $public) { throw 'Signing key does not match the pinned public key' }
    $signature = $rsa.SignData($message, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)
    if (!$rsa.VerifyData($message, $signature, [Security.Cryptography.HashAlgorithmName]::SHA256, [Security.Cryptography.RSASignaturePadding]::Pkcs1)) { throw 'Signature self-test failed' }
    $hex = [BitConverter]::ToString($signature).Replace('-','').ToLowerInvariant()
    [IO.File]::WriteAllText($file.FullName + '.sig', "$version $hex", [Text.Encoding]::ASCII)
    Write-Host "Signed v$version, SHA256 $hash"
} finally {
    $rsa.Dispose()
    $key.Dispose()
}
