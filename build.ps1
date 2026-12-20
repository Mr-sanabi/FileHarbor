#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$TargetDirectory
)

$ErrorActionPreference = 'Stop'
if (!$PSBoundParameters.ContainsKey('TargetDirectory')) {
    $TargetDirectory = Join-Path $PSScriptRoot 'rust-native\target'
}
$cargo = Get-Command cargo -CommandType Application -ErrorAction Stop
$manifest = Join-Path $PSScriptRoot 'rust-native\Cargo.toml'
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDirectory)
& $cargo.Source build --release --locked --manifest-path $manifest --target-dir $target
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Output (Join-Path $target 'release\fileharbor-native-rust.exe')
