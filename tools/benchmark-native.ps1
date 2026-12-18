#Requires -Version 5.1
[CmdletBinding()]
param(
    [ValidateSet('C', 'D')][string[]]$Drive = @('C', 'D'),
    [ValidateRange(1, 100)][int]$Rounds = 5,
    [ValidateRange(1, 3600)][int]$TimeoutSeconds = 300,
    [string]$Executable = (Join-Path $PSScriptRoot '..\rust-native\target\release\fileharbor-native-rust.exe'),
    [string]$BaselineExecutable,
    [string]$Output = (Join-Path $PSScriptRoot ('..\.cache\native-benchmarks\' + (Get-Date -Format yyyyMMdd-HHmmss-fff)))
)

$ErrorActionPreference = 'Stop'
[Threading.Thread]::CurrentThread.CurrentCulture = [Globalization.CultureInfo]::InvariantCulture
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run this benchmark from an elevated PowerShell to read MFT.'
}
if (@($Drive | Select-Object -Unique).Count -ne $Drive.Count) {
    throw 'Specify each drive only once.'
}

$versions = @([pscustomobject]@{ Name = 'Rust Win32'; Path = (Resolve-Path -LiteralPath $Executable).Path })
if ($BaselineExecutable) {
    $versions += [pscustomobject]@{ Name = 'Rust prototype'; Path = (Resolve-Path -LiteralPath $BaselineExecutable).Path }
}
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
if (Test-Path -LiteralPath $outputPath) { throw 'Choose a new output directory.' }
New-Item -ItemType Directory -Path $outputPath | Out-Null
$csv = Join-Path $outputPath 'runs.csv'
$frequency = [Diagnostics.Stopwatch]::Frequency
$timer = [Diagnostics.Stopwatch]::StartNew()

function Measure-Application($Version, $Root, $Sequence, $Round) {
    $eventsFile = Join-Path $outputPath ('run-{0:00}.jsonl' -f $Sequence)
    $row = [ordered]@{
        sequence = $Sequence; drive = $Root; version = $Version.Name; round = $Round
        run_type = $(if ($Round -eq 1) { 'first' } else { 'repeat' }); status = 'ok'; error = ''
        scanner = ''; reader = ''; files = $null; folders = $null; logical_bytes = $null
        allocated_bytes = $null; errors = $null; skipped = $null; partial = $null; allocated_partial = $null
        peak_working_set_bytes = 0L; startup_ms = $null; mft_read_ms = $null; parse_ms = $null
        tree_ms = $null; aggregation_ms = $null; scan_elapsed_ms = $null; model_ready_ms = $null
        ui_ready_ms = $null; ui_after_model_ms = $null; end_to_end_ms = $null
    }
    $process = [Diagnostics.Process]::new()
    try {
        $process.StartInfo.FileName = $Version.Path
        $process.StartInfo.Arguments = "--mft-reader ioctl --scan-root $Root"
        $process.StartInfo.UseShellExecute = $false
        $process.StartInfo.EnvironmentVariables['FILEHARBOR_BENCHMARK_EVENTS'] = $eventsFile
        $startTicks = [Diagnostics.Stopwatch]::GetTimestamp()
        $deadline = $timer.Elapsed.TotalSeconds + $TimeoutSeconds
        [void]$process.Start()
        while (-not $process.HasExited) {
            $process.Refresh()
            try {
                $row.peak_working_set_bytes = [Math]::Max($row.peak_working_set_bytes, $process.PeakWorkingSet64)
            } catch [InvalidOperationException] {
                if (-not $process.HasExited) { throw }
            }
            if ($timer.Elapsed.TotalSeconds -ge $deadline) { throw 'Application timed out.' }
            Start-Sleep -Milliseconds 25
        }
        $events = @{}
        foreach ($line in (Get-Content -LiteralPath $eventsFile -Encoding UTF8)) {
            $value = $line | ConvertFrom-Json
            $events[$value.event] = $value
        }
        if ($events.ContainsKey('failed')) { throw $events.failed.error }
        if ($process.ExitCode -ne 0) { throw "Application exited with code $($process.ExitCode)." }
        foreach ($name in @('window_ready', 'scan_started', 'model_ready', 'ui_ready')) {
            if (-not $events.ContainsKey($name)) { throw "Missing $name event." }
        }
        $model = $events.model_ready
        if ($model.scanner -ne 'MFT' -or $model.reader -ne 'ioctl' -or $null -ne $model.fallback) {
            throw 'Strict MFT IOCTL could not be verified.'
        }
        if ($row.peak_working_set_bytes -le 0) { throw 'No working set sample was collected.' }
        $launchNs = [int64]($startTicks * (1000000000.0 / $frequency))
        $windowNs = $events.window_ready.ns
        $scanNs = $events.scan_started.ns
        $modelNs = $model.ns
        $uiNs = $events.ui_ready.ns
        if ($launchNs -gt $windowNs -or $windowNs -gt $scanNs -or $scanNs -gt $modelNs -or $modelNs -gt $uiNs) {
            throw 'Out-of-order performance timestamps.'
        }
        foreach ($name in @('scanner', 'reader', 'files', 'folders', 'logical_bytes', 'allocated_bytes', 'errors', 'skipped', 'partial', 'allocated_partial')) {
            $row[$name] = $model.$name
        }
        foreach ($name in @('mft_read', 'parse', 'tree', 'aggregation', 'scan_elapsed')) {
            $row[$name + '_ms'] = $model.($name + '_ns') / 1e6
        }
        $row.startup_ms = ($windowNs - $launchNs) / 1e6
        $row.model_ready_ms = ($modelNs - $scanNs) / 1e6
        $row.ui_ready_ms = ($uiNs - $scanNs) / 1e6
        $row.ui_after_model_ms = ($uiNs - $modelNs) / 1e6
        $row.end_to_end_ms = ($uiNs - $launchNs) / 1e6
    } catch {
        $row.status = 'failed'
        $row.error = $_.Exception.Message
        try {
            if (-not $process.HasExited) { $process.Kill(); $process.WaitForExit() }
        } catch [InvalidOperationException] {
            # Start can fail before the Process object has a handle.
        }
    } finally {
        $process.Dispose()
    }
    [pscustomobject]$row
}

$results = [Collections.Generic.List[object]]::new()
$sequence = 0
Write-Host "Output $outputPath"
for ($round = 1; $round -le $Rounds; $round++) {
    $order = @($Drive)
    if ($round % 2 -eq 0) { [Array]::Reverse($order) }
    foreach ($letter in $order) {
        for ($position = 0; $position -lt $versions.Count; $position++) {
            $version = $versions[($position + $round - 1 + [int]($letter -eq 'D')) % $versions.Count]
            $sequence++
            $root = $letter + ':\'
            Write-Host "[$sequence] $($version.Name) $root, round $round"
            $result = Measure-Application $version $root $sequence $round
            $results.Add($result)
            $result | Export-Csv -LiteralPath $csv -Encoding UTF8 -NoTypeInformation -Append
            if ($result.status -ne 'ok') { Write-Warning $result.error }
        }
    }
}

$valid = @($results | Where-Object status -eq 'ok')
$lines = [Collections.Generic.List[string]]::new()
$lines.Add('# FileHarbor native MFT benchmark')
$lines.Add('')
$lines.Add("Successful MFT IOCTL runs **$($valid.Count)/$($results.Count)**.")
$lines.Add('First runs are first observations in this series. Windows caches were left intact.')
$lines.Add('RAM is Windows peak working set for the scanner and desktop, which share one process. Shell actions are outside the workload.')
$lines.Add('The volumes were live. Per-run root totals, skip and error counts, and readiness events are retained alongside this report.')
$lines.Add('')
$lines.Add('| Drive | Version | Runs | Metric | Min | Median | Max |')
$lines.Add('|---|---|---|---|---:|---:|---:|')
foreach ($group in ($valid | Group-Object drive,version)) {
    $allRuns = $group.Group
    foreach ($kind in @('all','first','repeat')) {
        $runs = @($allRuns | Where-Object { $kind -eq 'all' -or $_.run_type -eq $kind })
        if (-not $runs.Count) { continue }
        foreach ($metric in @('end_to_end_ms','startup_ms','mft_read_ms','parse_ms','tree_ms','aggregation_ms','scan_elapsed_ms','model_ready_ms','ui_ready_ms','ui_after_model_ms','peak_working_set_bytes')) {
            $values = @($runs | ForEach-Object { [double]$_.$metric } | Sort-Object)
            $mid = [int][Math]::Floor($values.Count / 2)
            $median = $values[$mid]
            if ($values.Count % 2 -eq 0) { $median = ($median + $values[$mid - 1]) / 2 }
            $columns = @($runs[0].drive, $runs[0].version, $kind, $runs.Count, $metric, $values[0], $median, $values[-1])
            $lines.Add(('| {0} | {1} | {2} ({3}) | {4} | {5:N2} | {6:N2} | {7:N2} |' -f $columns))
        }
    }
}
$lines | Set-Content -LiteralPath (Join-Path $outputPath 'report.md') -Encoding UTF8
if ($valid.Count -ne $results.Count) { exit 1 }
