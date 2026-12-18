#Requires -Version 7.3
# Run on an interactive Windows desktop. Only address the client started by this test.
param([Parameter(Mandatory)][string]$Package)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) {
    throw 'The packaged desktop window check requires Windows.'
}

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class KettuPackageInput {
    [DllImport("user32.dll")]
    private static extern uint GetWindowThreadProcessId(IntPtr window, out int owner);
    [DllImport("user32.dll")]
    private static extern bool PostMessageW(IntPtr window, uint message, IntPtr key, IntPtr state);

    // Avoid SendKeys. Another application may take focus during launch.
    public static void Enter(IntPtr window, int pid) {
        if (GetWindowThreadProcessId(window, out int owner) == 0 || owner != pid ||
            !PostMessageW(window, 0x100, (IntPtr)13, (IntPtr)0x001c0001) ||
            !PostMessageW(window, 0x101, (IntPtr)13, (IntPtr)unchecked((int)0xc01c0001))) {
            throw new Exception("Could not send Enter to the test window.");
        }
    }
}
"@

function Get-DesktopHostProcess([int]$OwnerId) {
    Get-CimInstance -ClassName Win32_Process -Filter "ParentProcessId = $OwnerId AND Name = 'node.exe'"
}

function Test-PackagedWindow([switch]$Live) {
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $copy 'Kettu.exe'))
    $start.WorkingDirectory = $work
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.Environment['KETTU_GPUI_DATA_DIR'] = $profileParent
    # An inherited --require would stop the bundled service from starting.
    $start.Environment['NODE_OPTIONS'] = '--require=missing-injection.cjs'
    $start.Environment['NODE_PATH'] = $work
    if ($Live) {
        $start.ArgumentList.Add('--live')
    }
    foreach ($arg in '--zh', '--size', '900x680') {
        $start.ArgumentList.Add($arg)
    }
    $app = [Diagnostics.Process]::Start($start)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $node = $null
    try {
        $confirmed = $Live.IsPresent
        $connect = [System.Windows.Automation.PropertyCondition]::new(
            [System.Windows.Automation.AutomationElement]::NameProperty, '连接本机工作台'
        )
        while (-not $app.WaitForExit(150)) {
            if ($timer.Elapsed.TotalSeconds -gt 45) {
                throw "Timed out waiting for the packaged desktop (connection requested = $confirmed)."
            }
            $app.Refresh()
            $window = $app.MainWindowHandle
            if ($window -eq [IntPtr]::Zero) {
                continue
            }
            if (-not $confirmed) {
                $tree = [System.Windows.Automation.AutomationElement]::FromHandle($window)
                if ($tree.Current.ProcessId -ne $app.Id) {
                    throw 'The test window belongs to another application.'
                }
                $button = $tree.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $connect)
                if ($null -eq $button -or $button.Current.IsOffscreen) {
                    continue
                }
                if ((Test-Path -LiteralPath $profileParent) -or @(Get-DesktopHostProcess $app.Id).Count) {
                    throw 'The welcome page started a host before confirmation.'
                }
                [KettuPackageInput]::Enter($window, $app.Id)
                $confirmed = $true
                continue
            }
            if (-not (Test-Path -LiteralPath (Join-Path $state 'threads.db')) -or
                -not (Test-Path -LiteralPath (Join-Path $state 'usage.db'))) {
                continue
            }
            $children = @(Get-DesktopHostProcess $app.Id)
            if ($children.Count -eq 0) {
                continue
            }
            if ($children.Count -ne 1 -or $children[0].ExecutablePath -ne (Join-Path $copy 'runtime/node.exe')) {
                throw 'Expected exactly one adjacent Node host.'
            }
            $node = Get-Process -Id $children[0].ProcessId
            break
        }
        if ($null -eq $node -or $node.WaitForExit(2000) -or -not $app.Responding) {
            throw 'The packaged app or its service failed to stay running.'
        }
        if ($Live) {
            # The first launch exercises closing during startup. On restart wait
            # for the catalog to reach the empty workspace in this profile.
            $ready = [System.Windows.Automation.PropertyCondition]::new(
                [System.Windows.Automation.AutomationElement]::NameProperty, '请选择一个本地项目。'
            )
            do {
                if ($timer.Elapsed.TotalSeconds -gt 45 -or $app.WaitForExit(150) -or $node.HasExited) {
                    throw 'The relaunched desktop did not reach the local project picker.'
                }
                $tree = [System.Windows.Automation.AutomationElement]::FromHandle($window)
                if ($tree.Current.ProcessId -ne $app.Id) {
                    throw 'The test window belongs to another application.'
                }
                $status = $tree.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $ready)
            } while ($null -eq $status -or $status.Current.IsOffscreen)
            Write-Output 'The live desktop finished loading the local catalog.'
        }
        else {
            Write-Output 'Enter on the welcome page started the bundled service.'
        }
        if (-not $app.CloseMainWindow()) {
            throw 'Could not request that the packaged window close.'
        }
        if (-not $app.WaitForExit(20000)) {
            throw 'The packaged desktop timed out during shutdown.'
        }
        if (-not $node.HasExited) {
            throw 'The desktop exited before releasing its service and profile.'
        }
        if ($app.ExitCode -ne 0) {
            throw "The packaged client exited with code $($app.ExitCode) (live = $($Live.IsPresent))."
        }
    }
    finally {
        if (-not $app.HasExited) {
            $app.Kill($true)
            $app.WaitForExit()
        }
        $app.Dispose()
        if ($null -ne $node) {
            $node.Dispose()
        }
    }
}

foreach ($file in 'Kettu.exe', 'runtime/node.exe', 'runtime/desktop.cjs') {
    if (-not (Test-Path -LiteralPath (Join-Path $Package $file) -PathType Leaf)) {
        throw "The packaged directory is missing $file."
    }
}
$work = [IO.Directory]::CreateTempSubdirectory('gpui-package-').FullName
$copy = Join-Path $work 'Kettu 本地版'
$profileParent = Join-Path $work 'test profile'
$state = Join-Path $profileParent 'Kettu GPUI Dev/state'
try {
    Copy-Item -LiteralPath $Package -Destination $copy -Recurse
    Test-PackagedWindow
    Test-PackagedWindow -Live
    Write-Output 'Packaged startup, restart and shutdown passed.'
}
finally {
    if ([IO.Path]::GetDirectoryName($work) -ne [IO.Path]::TrimEndingDirectorySeparator([IO.Path]::GetTempPath()) -or
        [IO.Path]::GetFileName($work) -notlike 'gpui-package-*') {
        throw 'Unexpected test directory.'
    }
    Remove-Item -LiteralPath $work -Recurse
}
