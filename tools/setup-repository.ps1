#Requires -Version 5.1
<#
.SYNOPSIS
Initializes this project and publishes its bootstrap files to a private GitHub repository.
.EXAMPLE
powershell -NoProfile -ExecutionPolicy Bypass -File .\tools\setup-repository.ps1
.EXAMPLE
.\tools\setup-repository.ps1 -RepositoryName FileHarbor -GitName 'Your Name' -GitEmail 'you@example.com'
#>
[CmdletBinding()]
param(
    [ValidatePattern('^[A-Za-z0-9][A-Za-z0-9._-]*$')]
    [string]$RepositoryName = 'FileHarbor',
    [string]$GitName,
    [string]$GitEmail
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

function Invoke-Checked {
    param(
        [string]$Command,
        [string[]]$Arguments
    )

    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Command failed with exit code $LASTEXITCODE. See the command output above."
    }
}

foreach ($command in @('git', 'gh')) {
    if (-not (Get-Command $command -CommandType Application -ErrorAction SilentlyContinue)) {
        throw "Install $command before running this script. See README.md."
    }
}

if ($env:GH_HOST -and $env:GH_HOST -ne 'github.com') {
    throw 'This script targets github.com. Run it in a shell without a different GH_HOST setting.'
}

$projectRoot = Split-Path -Parent $PSScriptRoot
Push-Location -LiteralPath $projectRoot
try {
    if (Test-Path -LiteralPath '.git') {
        throw 'A local Git repository already exists here. This setup script is for a new repository only; see README.md for recovery steps.'
    }

    $bootstrapFiles = @('README.md', '.gitignore', '.gitattributes', 'tools/setup-repository.ps1')
    foreach ($file in $bootstrapFiles) {
        if (-not (Test-Path -LiteralPath $file -PathType Leaf)) {
            throw "Missing bootstrap file: $file"
        }
    }

    if (-not $GitName) {
        $GitName = & git config user.name
    }
    if (-not $GitEmail) {
        $GitEmail = & git config user.email
    }
    if ([string]::IsNullOrWhiteSpace($GitName) -or [string]::IsNullOrWhiteSpace($GitEmail)) {
        throw 'Git author identity is missing. Run this script with -GitName and -GitEmail. These values will be configured for this repository only.'
    }

    Invoke-Checked -Command 'gh' -Arguments @('auth', 'status', '--hostname', 'github.com')
    $owner = Invoke-Checked -Command 'gh' -Arguments @('api', '--hostname', 'github.com', 'user', '--jq', '.login')
    $repository = "$($owner.Trim())/$RepositoryName"

    Invoke-Checked -Command 'git' -Arguments @('init', '--initial-branch=main')
    Invoke-Checked -Command 'git' -Arguments @('config', '--local', 'user.name', $GitName)
    Invoke-Checked -Command 'git' -Arguments @('config', '--local', 'user.email', $GitEmail)
    Invoke-Checked -Command 'git' -Arguments (@('add', '--') + $bootstrapFiles)
    Invoke-Checked -Command 'git' -Arguments @('diff', '--cached', '--check')
    Invoke-Checked -Command 'git' -Arguments @('commit', '-m', 'chore: initialize repository')

    Write-Host "Local repository is ready. Creating private GitHub repository $repository..."
    Invoke-Checked -Command 'gh' -Arguments @(
        'repo', 'create', $repository,
        '--private',
        '--source', $projectRoot,
        '--remote', 'origin',
        '--push',
        '--description', 'FileHarbor: a local file catalog and cleanup assistant for Windows.'
    )

    $repositoryInfo = Invoke-Checked -Command 'gh' -Arguments @(
        'repo', 'view', $repository, '--json', 'url,visibility'
    )
    $repositoryInfo = $repositoryInfo | ConvertFrom-Json
    if ($repositoryInfo.visibility -ne 'PRIVATE') {
        throw 'Repository visibility verification failed. Check its settings on GitHub.'
    }

    Write-Host "Private repository is ready: $($repositoryInfo.url)"
}
finally {
    Pop-Location
}
