#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$ScanRoot,
    [switch]$SoftwareRendering
)

$ErrorActionPreference = 'Stop'
$pythonExecutable = Join-Path $PSScriptRoot '.venv\Scripts\python.exe'
$entrypoint = Join-Path $PSScriptRoot 'main.py'
if (-not (Test-Path -LiteralPath $pythonExecutable)) {
    throw 'Create the project virtual environment and install requirements.txt first. See README.md.'
}
if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'frontend\dist\index.html'))) {
    throw 'Build the frontend first: cd frontend; npm ci; npm run build.'
}

$launchArguments = @($entrypoint)
if ($ScanRoot) { $launchArguments += @('--scan-root', $ScanRoot) }
if ($SoftwareRendering) { $launchArguments += '--software-rendering' }
& $pythonExecutable @launchArguments
if ($LASTEXITCODE -ne 0) {
    throw "FileHarbor exited with code $LASTEXITCODE. See the output above."
}
