# tools/check-cohort-a.ps1 - programmatic cohort-A acceptance, plan task 0.14.
#
# The current engine has known layout gaps. This script is a regression floor,
# not an aspirational claim of correct layout: overlap and horizontal-overflow
# counts may improve but must not exceed the committed per-fixture baseline.
# Panics, invalid output/geometry, and a non-positive root height always fail.
#
# Build first, then run from anywhere:
#   cargo build --manifest-path inoda-desktop\Cargo.toml
#   powershell -File tools\check-cohort-a.ps1
#
# Deliberately re-baseline after an intentional layout change:
#   powershell -File tools\check-cohort-a.ps1 -UpdateBaseline
#
# Later phases can add style/property stages beside Invoke-LayoutChecks without
# changing process handling or the baseline comparison contract (plan 2.17).
param(
    [string]$DesktopExe = "",
    [switch]$UpdateBaseline
)

$ErrorActionPreference = "Stop"
$RepoRoot = [System.IO.Path]::GetFullPath((Join-Path $PSScriptRoot ".."))
$BaselinePath = Join-Path $PSScriptRoot "cohort-a-baseline.json"
$ViewportWidth = 240.0
$ViewportHeight = 320.0
$Epsilon = 0.5

if ([string]::IsNullOrWhiteSpace($DesktopExe)) {
    $executable = if ($env:OS -eq "Windows_NT") { "inoda-desktop.exe" } else { "inoda-desktop" }
    $DesktopExe = Join-Path $RepoRoot "inoda-desktop\target\debug\$executable"
}
$DesktopExe = [System.IO.Path]::GetFullPath($DesktopExe)
if (-not (Test-Path -LiteralPath $DesktopExe -PathType Leaf)) {
    Write-Error "Desktop binary not found: $DesktopExe (build inoda-desktop first)"
    exit 2
}
if (-not $UpdateBaseline -and -not (Test-Path -LiteralPath $BaselinePath -PathType Leaf)) {
    Write-Error "Baseline not found: $BaselinePath (use -UpdateBaseline only for an intentional baseline)"
    exit 2
}

$Utf8 = New-Object System.Text.UTF8Encoding($false)
$ScreenshotDir = Join-Path ([System.IO.Path]::GetTempPath()) "inoda-cohort-a"
New-Item -ItemType Directory -Path $ScreenshotDir -Force | Out-Null

function Invoke-Desktop([string[]]$CommandArgs) {
    # Capture both streams asynchronously so a large JSON dump or panic report
    # cannot fill one pipe and deadlock the child process.
    $start = New-Object System.Diagnostics.ProcessStartInfo
    $start.FileName = $DesktopExe
    $start.WorkingDirectory = $RepoRoot
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    $start.StandardOutputEncoding = $Utf8
    $start.StandardErrorEncoding = $Utf8
    $quoted = $CommandArgs | ForEach-Object { '"' + $_.Replace('"', '\"') + '"' }
    $start.Arguments = $quoted -join " "

    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $start
    [void]$process.Start()
    $stdoutTask = $process.StandardOutput.ReadToEndAsync()
    $stderrTask = $process.StandardError.ReadToEndAsync()
    $process.WaitForExit()
    $stdout = $stdoutTask.Result
    $stderr = $stderrTask.Result
    $exitCode = $process.ExitCode
    $process.Dispose()
    return [PSCustomObject]@{ StdOut = $stdout; StdErr = $stderr; ExitCode = $exitCode }
}

function Test-ProcessSuccess($Result, [string]$FixtureName, [string]$Stage) {
    $panicked = $Result.StdErr -match "(?i)(panicked at|fatal runtime error|stack overflow)"
    if ($Result.ExitCode -ne 0 -or $panicked) {
        Write-Host "[FAIL] $FixtureName $Stage exited $($Result.ExitCode); stderr: $($Result.StdErr.Trim())"
        return $false
    }
    if (-not [string]::IsNullOrWhiteSpace($Result.StdErr)) {
        Write-Host "[WARN] $FixtureName $Stage stderr: $($Result.StdErr.Trim())"
    }
    return $true
}

function Test-FiniteBox($Box) {
    if ($null -eq $Box) { return $true }
    foreach ($name in @("x", "y", "width", "height")) {
        if ($null -eq $Box.$name) { return $false }
        $value = [double]$Box.$name
        if ([double]::IsNaN($value) -or [double]::IsInfinity($value)) { return $false }
    }
    return ([double]$Box.width -ge 0.0 -and [double]$Box.height -ge 0.0)
}

function Find-ActiveIndexByRight($Active, [double]$MinimumRight) {
    $low = 0
    $high = $Active.Count
    while ($low -lt $high) {
        $middle = [int](($low + $high) / 2)
        if ([double]$Active[$middle].Right -lt $MinimumRight) { $low = $middle + 1 }
        else { $high = $middle }
    }
    return $low
}

function Find-ActiveInsertIndexByX($Active, [double]$X) {
    $low = 0
    $high = $Active.Count
    while ($low -lt $high) {
        $middle = [int](($low + $high) / 2)
        if ([double]$Active[$middle].X -lt $X) { $low = $middle + 1 }
        else { $high = $middle }
    }
    return $low
}

function Get-TextOverlapMetrics($Layout) {
    $runs = New-Object System.Collections.Generic.List[object]
    foreach ($node in $Layout.nodes) {
        if ($node.kind -ne "text") { continue }
        foreach ($run in $node.text_runs) {
            if ($null -eq $run) {
                throw "null text-run geometry on $($node.id)"
            }
            if (-not (Test-FiniteBox $run)) {
                throw "non-finite or negative text-run geometry on $($node.id)"
            }
            if ([double]$run.width -le $Epsilon -or [double]$run.height -le $Epsilon) { continue }
            if ([string]::IsNullOrWhiteSpace([string]$run.text)) { continue }
            $runs.Add([PSCustomObject]@{
                NodeId = [string]$node.id
                X = [double]$run.x
                Y = [double]$run.y
                Right = [double]$run.x + [double]$run.width
                Bottom = [double]$run.y + [double]$run.height
            })
        }
    }

    # Sweep top-to-bottom and index the active set by X so x-disjoint runs do
    # not enter pairwise comparison. Expired items inside the scanned slice are
    # removed; items outside the slice are examined only when a later run's
    # X range reaches them.
    $sorted = $runs | Sort-Object Y
    $active = New-Object System.Collections.Generic.List[object]
    $pairs = 0
    $examples = New-Object System.Collections.Generic.List[string]
    foreach ($run in $sorted) {
        $scanStart = Find-ActiveIndexByRight $active ([double]$run.X - $Epsilon)
        $dead = New-Object System.Collections.Generic.List[int]
        for ($index = $scanStart; $index -lt $active.Count; $index++) {
            $other = $active[$index]
            if ([double]$other.X -gt [double]$run.Right + $Epsilon) { break }
            if ([double]$other.Bottom -le [double]$run.Y + $Epsilon) {
                $dead.Add($index)
                continue
            }
            $xOverlap = [Math]::Min([double]$other.Right, [double]$run.Right) - [Math]::Max([double]$other.X, [double]$run.X)
            $yOverlap = [Math]::Min([double]$other.Bottom, [double]$run.Bottom) - [Math]::Max([double]$other.Y, [double]$run.Y)
            if ($xOverlap -gt $Epsilon -and $yOverlap -gt $Epsilon) {
                $pairs++
                if ($examples.Count -lt 2) {
                    $examples.Add("$($other.NodeId) <-> $($run.NodeId)")
                }
            }
        }
        for ($index = $dead.Count - 1; $index -ge 0; $index--) {
            $active.RemoveAt($dead[$index])
        }
        $insertIndex = Find-ActiveInsertIndexByX $active ([double]$run.X)
        $active.Insert($insertIndex, $run)
    }
    return [PSCustomObject]@{ Pairs = $pairs; Examples = $examples }
}

function Invoke-LayoutChecks($Layout) {
    $roots = @($Layout.nodes | Where-Object { $_.kind -eq "root" })
    if ($roots.Count -ne 1) { throw "expected one root node, found $($roots.Count)" }
    $root = $roots[0]
    if ($null -eq $root.box) { throw "root has no layout box" }
    if (-not (Test-FiniteBox $root.box)) { throw "root has invalid geometry" }
    $rootHeight = [double]$root.box.height
    if ($rootHeight -le 0.0) { throw "root scroll height is not positive: $rootHeight" }

    $overflowNodes = 0
    $maxOverflow = 0.0
    foreach ($node in $Layout.nodes) {
        if (-not (Test-FiniteBox $node.box)) {
            throw "non-finite or negative node geometry on $($node.id)"
        }
        if ($null -eq $node.box) { continue }
        $left = [Math]::Max(0.0, -[double]$node.box.x)
        $right = [Math]::Max(0.0, [double]$node.box.x + [double]$node.box.width - $ViewportWidth)
        $amount = [Math]::Max($left, $right)
        if ($amount -gt $Epsilon) { $overflowNodes++ }
        $maxOverflow = [Math]::Max($maxOverflow, $amount)
    }

    $overlap = Get-TextOverlapMetrics $Layout
    return [PSCustomObject]@{
        RootHeight = $rootHeight
        Viewports = $rootHeight / $ViewportHeight
        OverlapPairs = $overlap.Pairs
        OverlapExamples = $overlap.Examples
        OverflowNodes = $overflowNodes
        MaxOverflowPx = $maxOverflow
        MaxOverflowMilliPx = [int64][Math]::Ceiling($maxOverflow * 1000.0)
    }
}

$baseline = $null
if (-not $UpdateBaseline) {
    $baseline = Get-Content -LiteralPath $BaselinePath -Raw | ConvertFrom-Json
    # The committed baseline is the source of truth for the geometry contract;
    # the constants above are only fallbacks while deliberately rebaselining.
    $ViewportWidth = [double]$baseline.viewport.width
    $ViewportHeight = [double]$baseline.viewport.height
    $Epsilon = [double]$baseline.viewport.epsilon
}
$fixtures = @(Get-ChildItem -LiteralPath (Join-Path $RepoRoot "fixtures\a") -Directory -Filter "A-*" | Sort-Object Name)
if ($fixtures.Count -eq 0) {
    Write-Error "No cohort-A fixtures found"
    exit 2
}

$failures = New-Object System.Collections.Generic.List[string]
$measurements = [ordered]@{}
foreach ($fixture in $fixtures) {
    $name = $fixture.Name
    $index = Join-Path $fixture.FullName "index.html"
    if (-not (Test-Path -LiteralPath $index -PathType Leaf)) {
        $failures.Add("$name has no index.html")
        continue
    }

    $screenshot = Join-Path $ScreenshotDir "$name.png"
    $result = Invoke-Desktop @("--screenshot", $index, $screenshot)
    if (-not (Test-ProcessSuccess $result $name "screenshot")) {
        $failures.Add("$name screenshot/pipeline failure")
        continue
    }
    $result = Invoke-Desktop @("--dump-dom", $index)
    if (-not (Test-ProcessSuccess $result $name "dump-dom") -or [string]::IsNullOrWhiteSpace($result.StdOut)) {
        $failures.Add("$name DOM dump failure")
        continue
    }
    $result = Invoke-Desktop @("--dump-styles", $index)
    if (-not (Test-ProcessSuccess $result $name "dump-styles")) {
        $failures.Add("$name style dump failure")
        continue
    }
    try {
        $styles = $result.StdOut | ConvertFrom-Json
        if (@($styles.nodes | Where-Object { $_.kind -eq "root" }).Count -ne 1) {
            throw "style JSON has no unique root"
        }
    } catch {
        $failures.Add("$name style JSON invalid: $($_.Exception.Message)")
        continue
    }

    $result = Invoke-Desktop @("--dump-layout", $index)
    if (-not (Test-ProcessSuccess $result $name "dump-layout")) {
        $failures.Add("$name layout dump failure")
        continue
    }
    try {
        $layout = $result.StdOut | ConvertFrom-Json
        $metrics = Invoke-LayoutChecks $layout
    } catch {
        $failures.Add("$name layout acceptance failure: $($_.Exception.Message)")
        continue
    }
    $measurements[$name] = $metrics

    $summary = "root=$([Math]::Round($metrics.RootHeight, 1))px/$([Math]::Round($metrics.Viewports, 1)) viewports; overlap=$($metrics.OverlapPairs) pairs; overflow=$($metrics.OverflowNodes) nodes/max $([Math]::Round($metrics.MaxOverflowPx, 2))px; panics=none"
    if ($UpdateBaseline) {
        Write-Host "[MEASURE] $name $summary"
        continue
    }

    $baselineProperty = $baseline.fixtures.PSObject.Properties[$name]
    if ($null -eq $baselineProperty) {
        $failures.Add("$name is absent from the baseline (deliberate -UpdateBaseline required)")
        continue
    }
    $expected = $baselineProperty.Value
    $regressed = $false
    if ([int64]$metrics.OverlapPairs -gt [int64]$expected.max_text_overlap_pairs) {
        $failures.Add("$name text overlap regressed: $($metrics.OverlapPairs) > baseline $($expected.max_text_overlap_pairs)")
        $regressed = $true
    }
    if ([int64]$metrics.OverflowNodes -gt [int64]$expected.max_horizontal_overflow_nodes) {
        $failures.Add("$name horizontal-overflow node count regressed: $($metrics.OverflowNodes) > baseline $($expected.max_horizontal_overflow_nodes)")
        $regressed = $true
    }
    if ([int64]$metrics.MaxOverflowMilliPx -gt [int64]$expected.max_horizontal_overflow_millipx) {
        $failures.Add("$name horizontal-overflow distance regressed: $($metrics.MaxOverflowMilliPx) > baseline $($expected.max_horizontal_overflow_millipx) milli-px")
        $regressed = $true
    }
    if ($regressed) {
        Write-Host "[FAIL] $name $summary"
    } else {
        Write-Host "[PASS] $name $summary (baseline maxima: overlap=$($expected.max_text_overlap_pairs), overflow=$($expected.max_horizontal_overflow_nodes)/$($expected.max_horizontal_overflow_millipx) milli-px)"
    }
    foreach ($example in $metrics.OverlapExamples) {
        Write-Host "  overlap example: $example"
    }
}

if ($UpdateBaseline) {
    if ($failures.Count -gt 0) {
        $failures | ForEach-Object { Write-Host "[FAIL] $_" }
        Write-Error "Refusing to write a baseline from failed measurements"
        exit 1
    }
    $baselineDocument = [ordered]@{
        viewport = [ordered]@{ width = 240; height = 320; epsilon = 0.5 }
        fixtures = [ordered]@{}
    }
    foreach ($name in $measurements.Keys) {
        $metrics = $measurements[$name]
        $baselineDocument.fixtures[$name] = [ordered]@{
            max_text_overlap_pairs = [int64]$metrics.OverlapPairs
            max_horizontal_overflow_nodes = [int64]$metrics.OverflowNodes
            max_horizontal_overflow_millipx = [int64]$metrics.MaxOverflowMilliPx
            root_height_px = [Math]::Round([double]$metrics.RootHeight, 3)
        }
    }
    $json = $baselineDocument | ConvertTo-Json -Depth 5
    [System.IO.File]::WriteAllText($BaselinePath, $json + "`n", $Utf8)
    Write-Host "Wrote deliberate baseline: $BaselinePath"
    exit 0
}

if ($failures.Count -gt 0) {
    $failures | ForEach-Object { Write-Host "[FAIL] $_" }
    Write-Host "Cohort-A acceptance FAILED with $($failures.Count) failure(s)."
    exit 1
}

Write-Host "Cohort-A acceptance passed: no panics or invalid geometry; overlap/overflow are within the committed baseline (reported gaps are not claims of correct layout)."
exit 0
