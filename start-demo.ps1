#Requires -Version 5.1
[CmdletBinding()]
param(
    [string]$ScanRoot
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

if ($ScanRoot) {
    & $pythonExecutable $entrypoint --scan-root $ScanRoot
}
else {
    & $pythonExecutable $entrypoint
}
if ($LASTEXITCODE -ne 0) {
    throw "FileHarbor exited with code $LASTEXITCODE. See the output above."
}
