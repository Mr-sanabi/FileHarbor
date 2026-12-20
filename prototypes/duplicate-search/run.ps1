# Compare the duplicate search before the optimization, the prototype and the current sources.
# Usage: run.ps1 synthetic <new work directory>
#        run.ps1 check <new work directory>
#        run.ps1 real <rounds> <directory>...
param(
    [Parameter(Mandatory)][ValidateSet('synthetic', 'check', 'real')][string]$Mode,
    [Parameter(Mandatory, ValueFromRemainingArguments)][string[]]$Paths
)
$ErrorActionPreference = 'Stop'
$baselineCommit = '7d03aea' # last commit with one state and one full hash per candidate
$repository = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$files = 'scan.rs', 'scan/record.rs', 'scan/volume.rs', 'search.rs', 'search/windows.rs', 'windows_path.rs'

$archive = Join-Path ([IO.Path]::GetTempPath()) "duplicate-search-$PID.zip"
$extracted = "$archive.files"
try {
    & git -C $repository archive --format=zip -o $archive $baselineCommit rust-native/src
    if ($LASTEXITCODE -ne 0) { throw "Cannot read $baselineCommit" }
    Expand-Archive -LiteralPath $archive -DestinationPath $extracted
    $sources = @{ baseline = "$extracted\rust-native\src"; current = "$repository\rust-native\src" }
    foreach ($name in $sources.Keys) {
        $copy = Join-Path $PSScriptRoot "src\$name"
        New-Item -ItemType Directory -Force "$copy\scan", "$copy\search" | Out-Null
        foreach ($file in $files) {
            $text = [IO.File]::ReadAllText("$($sources[$name])\$file")
            # A child module can reuse the private file checks and SHA-256 wrapper of the search.
            if ($name -eq 'baseline' -and $file -eq 'search.rs') { $text += "`npub mod prototype;`n" }
            [IO.File]::WriteAllText("$copy\$file", $text.Replace('crate::', "crate::${name}::"))
        }
        [IO.File]::WriteAllText("$copy\mod.rs", "pub mod scan;`npub mod search;`nmod windows_path;`n")
    }
}
finally {
    Remove-Item -LiteralPath $archive, $extracted -Recurse -Force -ErrorAction SilentlyContinue
}
$text = [IO.File]::ReadAllText("$PSScriptRoot\src\prototype.rs")
[IO.File]::WriteAllText("$PSScriptRoot\src\baseline\search\prototype.rs", $text)
& cargo run --release --quiet --manifest-path "$PSScriptRoot\Cargo.toml" -- $Mode @Paths
exit $LASTEXITCODE
