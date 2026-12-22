#Requires -Version 5.1
# Builds FileHarbor from the committed sources and packs it for distribution:
# dist\FileHarbor-<version>-windows-x64.zip and its .sha256.
# The same commit and toolchain give the same archive, byte for byte.
[CmdletBinding()]
param(
    [string]$OutputDirectory,
    [string]$TargetDirectory
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression

# THIRD-PARTY-NOTICES.txt lists what this toolchain links into the executable.
$toolchain = '1.92.0 x86_64-pc-windows-gnu'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
if (!$OutputDirectory) { $OutputDirectory = Join-Path $root 'dist' }
if (!$TargetDirectory) { $TargetDirectory = Join-Path $root 'rust-native\target\package' }
$output = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$target = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDirectory)

$changes = & git -C $root status --porcelain --untracked-files=no
if ($LASTEXITCODE -ne 0) { throw 'Could not read the Git status.' }
if ($changes) { throw "Commit these changes first:`n$($changes -join "`n")" }
$rustc = (& rustc -vV) -join "`n"
$found = '{0} {1}' -f [regex]::Match($rustc, 'release: (\S+)').Groups[1].Value, [regex]::Match($rustc, 'host: (\S+)').Groups[1].Value
if ($found -ne $toolchain) { throw "Releases need Rust $toolchain, found $found." }

$built = & (Join-Path $root 'build.ps1') -TargetDirectory $target
if ($LASTEXITCODE -ne 0) { throw 'The build failed.' }
$executable = @($built)[-1]
$version = [Diagnostics.FileVersionInfo]::GetVersionInfo($executable).ProductVersion
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw "FileHarbor.exe has no version: '$version'." }

# The loader has to take imported DLLs from System32 only: see src/dll_search.rs.
function Get-DependentLoadFlags([byte[]]$Image) {
    $header = [BitConverter]::ToInt32($Image, 0x3c)
    $sections = $header + 24 + [BitConverter]::ToUInt16($Image, $header + 20)
    $address = [BitConverter]::ToUInt32($Image, $header + 24 + 112 + 80)
    if ($address -eq 0) { return 0 }
    for ($i = 0; $i -lt [BitConverter]::ToUInt16($Image, $header + 6); $i++) {
        $section = $sections + 40 * $i
        $start = [BitConverter]::ToUInt32($Image, $section + 12)
        if ($address -ge $start -and $address -lt $start + [BitConverter]::ToUInt32($Image, $section + 16)) {
            $offset = $address - $start + [BitConverter]::ToUInt32($Image, $section + 20)
            return [BitConverter]::ToUInt16($Image, $offset + 78)
        }
    }
    return 0
}
if ((Get-DependentLoadFlags ([IO.File]::ReadAllBytes($executable))) -ne 0x800) {
    throw 'FileHarbor.exe would load DLLs from its own folder.'
}

$text = {
    param($Path)
    [IO.File]::ReadAllText($Path).Replace("`r`n", "`n").Replace("`n", "`r`n")
}
$utf8 = [Text.UTF8Encoding]::new($false)
$name = "FileHarbor-$version"
$files = [ordered]@{
    'FileHarbor.exe'          = [IO.File]::ReadAllBytes($executable)
    'README.txt'              = $utf8.GetBytes((& $text (Join-Path $PSScriptRoot 'release\README.txt')).Replace('@VERSION@', $version))
    'LICENSE'                 = $utf8.GetBytes((& $text (Join-Path $root 'LICENSE')))
    'THIRD-PARTY-NOTICES.txt' = $utf8.GetBytes((& $text (Join-Path $root 'THIRD-PARTY-NOTICES.txt')))
}
$committed = [DateTimeOffset]::FromUnixTimeSeconds([long](& git -C $root log -1 --format=%ct))

$null = New-Item -ItemType Directory -Force $output
$archive = Join-Path $output "$name-windows-x64.zip"
$stream = [IO.File]::Create($archive)
try {
    $zip = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Create)
    foreach ($file in $files.GetEnumerator()) {
        # Stored, because compressed bytes differ between .NET versions.
        $entry = $zip.CreateEntry("$name/$($file.Key)", [IO.Compression.CompressionLevel]::NoCompression)
        $entry.LastWriteTime = $committed
        $content = $entry.Open()
        $content.Write($file.Value, 0, $file.Value.Length)
        $content.Dispose()
    }
    $zip.Dispose()
} finally {
    $stream.Dispose()
}
$hash = (Get-FileHash $archive -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText("$archive.sha256", "$hash  $(Split-Path $archive -Leaf)`n")
[pscustomobject]@{
    Archive    = $archive
    SHA256     = $hash
    Executable = (Get-FileHash $executable -Algorithm SHA256).Hash.ToLowerInvariant()
    Commit     = (& git -C $root rev-parse HEAD)
} | Format-List
