#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$ScanRoot,
    [switch]$SoftwareRendering,
    [Alias('ExperimentalMft')][switch]$Mft
)

$ErrorActionPreference = 'Stop'
if ($Mft) {
    $currentIdentity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $currentPrincipal = [Security.Principal.WindowsPrincipal]::new($currentIdentity)
    if (-not $currentPrincipal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'MFT requires an elevated PowerShell. Open PowerShell as administrator and run start-demo.ps1 -Mft again.'
    }
}
$pythonExecutable = Join-Path $PSScriptRoot '.venv\Scripts\python.exe'
if (-not (Test-Path -LiteralPath $pythonExecutable)) {
    throw 'Create the project virtual environment and install requirements.txt first. See README.md.'
}
if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'frontend\dist\index.html'))) {
    throw 'Build the frontend first: cd frontend; npm ci; npm run build.'
}

$launchArguments = @('-m', 'fileharbor.main')
if ($ScanRoot) {
    $scanPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ScanRoot)
    $launchArguments += @('--scan-root', $scanPath)
}
if ($SoftwareRendering) { $launchArguments += '--software-rendering' }
if ($Mft) { $launchArguments += '--mft' }
Push-Location -LiteralPath $PSScriptRoot
try {
    & $pythonExecutable @launchArguments
    if ($LASTEXITCODE -ne 0) {
        throw "FileHarbor exited with code $LASTEXITCODE. See the output above."
    }
}
finally {
    Pop-Location
}
