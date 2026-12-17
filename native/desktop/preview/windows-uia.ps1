#Requires -Version 7.0
# Run on an interactive Windows desktop. Only inspect the window started below.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) {
    throw 'The UI Automation regression requires Windows.'
}

$desktop = Split-Path -Parent $PSScriptRoot
$repo = Split-Path -Parent (Split-Path -Parent $desktop)
Push-Location -LiteralPath $desktop
try {
    cargo build --locked --features visual-tests
    if ($LASTEXITCODE -ne 0) {
        throw "Debug build failed with exit code $LASTEXITCODE."
    }
    $metadata = cargo metadata --format-version=1 --no-deps --locked
    if ($LASTEXITCODE -ne 0) {
        throw "Cargo metadata failed with exit code $LASTEXITCODE."
    }
    $target = ($metadata | ConvertFrom-Json).target_directory
    $exe = Join-Path $target 'debug/kettu-desktop.exe'
    if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
        throw 'Could not find the debug desktop executable.'
    }
}
finally {
    Pop-Location
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
$capture = 'out/gpui-visual/uia-' + [guid]::NewGuid().ToString('N')
$start = [System.Diagnostics.ProcessStartInfo]::new($exe)
$start.UseShellExecute = $false
$start.WorkingDirectory = $repo
$start.Environment['KETTU_PREVIEW_OUT_SUBDIR'] = 'desktop-preview-a11y'
foreach ($argument in '--test-host', '--zh', '--dark', '--size', '1282x823', '--capture-uia', $capture) {
    $start.ArgumentList.Add($argument)
}

$app = [System.Diagnostics.Process]::Start($start)
if ($null -eq $app) {
    throw 'Could not start the debug desktop executable.'
}
try {
    $peak = 0
    $timer = [System.Diagnostics.Stopwatch]::StartNew()
    while (-not $app.WaitForExit(750)) {
        # Match the per-suite timeout in visual.mjs.
        if ($timer.Elapsed.TotalSeconds -ge 240) {
            throw 'The UI Automation capture suite timed out.'
        }
        try {
            $app.Refresh()
            $handle = $app.MainWindowHandle
            if ($handle -eq [IntPtr]::Zero) {
                continue
            }
            $root = [System.Windows.Automation.AutomationElement]::FromHandle($handle)
            if ($root.Current.ProcessId -ne $app.Id) {
                throw 'The UI Automation window belongs to another process.'
            }
            $count = $root.FindAll(
                [System.Windows.Automation.TreeScope]::Descendants,
                [System.Windows.Automation.Condition]::TrueCondition
            ).Count
            $peak = [Math]::Max($peak, $count)
        }
        catch {
            # The window can disappear between the handle check and the UIA call.
            if (-not $app.HasExited) {
                throw
            }
            break
        }
    }
    if ($app.ExitCode -ne 0) {
        throw "The desktop capture suite exited with code $($app.ExitCode)."
    }
    if ($peak -le 3) {
        throw "UI Automation did not reach the GPUI tree (peak $peak descendants)."
    }
    Write-Output "UI Automation reached $peak descendants. Captures are in $capture."
}
finally {
    if (-not $app.HasExited) {
        $app.Kill($true)
        $app.WaitForExit()
    }
    $app.Dispose()
}
