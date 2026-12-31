[CmdletBinding()]
param(
    [Parameter(Mandatory=$true)][string]$HostExe,
    [ValidatePattern('^[a-p]{32}$')][string]$ChromeId,
    [ValidatePattern('^[a-p]{32}$')][string]$EdgeId
)
$ErrorActionPreference = 'Stop'
if (-not ($ChromeId -or $EdgeId)) { throw 'Provide -ChromeId and/or -EdgeId.' }
$hostPath = (Resolve-Path -LiteralPath $HostExe).ProviderPath
if (-not (Test-Path -LiteralPath $hostPath -PathType Leaf)) { throw 'Host executable not found.' }
if ([IO.Path]::GetFileName($hostPath) -ne 'nccfetch_native.exe') { throw 'Expected nccfetch_native.exe.' }
if (-not (Test-Path -LiteralPath (Join-Path (Split-Path $hostPath) 'nccfetch.exe') -PathType Leaf)) {
    throw 'Keep nccfetch.exe beside nccfetch_native.exe.'
}
$root = Join-Path $env:LOCALAPPDATA 'NCCFetch'
[void](New-Item -ItemType Directory -Force -Path $root)
$manifest = Join-Path $root 'native-host.json'
$origins = @($ChromeId, $EdgeId) | Where-Object { $_ } | Sort-Object -Unique | ForEach-Object { "chrome-extension://$_/" }
$config = [ordered]@{
    name = 'com.ncclabs.nccfetch'
    description = 'NCCFetch native messaging host'
    path = $hostPath
    type = 'stdio'
    allowed_origins = @($origins)
}
$tmp = "$manifest.tmp"
[IO.File]::WriteAllText($tmp, ($config | ConvertTo-Json -Depth 3), [Text.UTF8Encoding]::new($false))
Move-Item -LiteralPath $tmp -Destination $manifest -Force
$targets = @()
if ($ChromeId) { $targets += 'HKCU:\Software\Google\Chrome\NativeMessagingHosts\com.ncclabs.nccfetch' }
if ($EdgeId) { $targets += 'HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\com.ncclabs.nccfetch' }
foreach ($key in $targets) {
    [void](New-Item -Path $key -Force)
    Set-Item -LiteralPath $key -Value $manifest
}
Write-Host 'Registered for the selected browsers. Supply both IDs together if using both browsers.'
