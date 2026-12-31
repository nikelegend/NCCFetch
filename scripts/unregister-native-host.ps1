[CmdletBinding(SupportsShouldProcess=$true)]
param()
$ErrorActionPreference = 'Stop'
$keys = @(
  'HKCU:\Software\Google\Chrome\NativeMessagingHosts\com.ncclabs.nccfetch',
  'HKCU:\Software\Microsoft\Edge\NativeMessagingHosts\com.ncclabs.nccfetch'
)
foreach ($key in $keys) {
    if ((Test-Path -LiteralPath $key) -and $PSCmdlet.ShouldProcess($key, 'Remove NCCFetch registration')) {
        Remove-Item -LiteralPath $key
    }
}
$manifest = Join-Path $env:LOCALAPPDATA 'NCCFetch\native-host.json'
if ((Test-Path -LiteralPath $manifest -PathType Leaf) -and $PSCmdlet.ShouldProcess($manifest, 'Remove native host manifest')) {
    Remove-Item -LiteralPath $manifest
}
Write-Host 'Registration removed; inbox and downloaded files are unchanged.'
