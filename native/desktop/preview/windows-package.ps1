#Requires -Version 7.3
# Run on an interactive Windows desktop. Only address the client started by this test.
param([Parameter(Mandatory)][string]$Package, [switch]$Compatibility)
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

function Invoke-IsolatedAgentQuery([string]$Action) {
    $address = Get-Content -LiteralPath $bridge
    if ($address.Count -ne 3 -or $address[0] -ne 'kettu-mcp-bridge 1' -or
        $address[1] -notmatch '^url=http://127\.0\.0\.1:[1-9][0-9]{0,4}$' -or
        $address[2] -notmatch '^key=[a-zA-Z0-9_-]{20,256}$') {
        throw 'Invalid isolated CLI address.'
    }
    $uri = $address[1].Substring(4) + '/cli/agents'
    $headers = @{ Authorization = 'Bearer ' + $address[2].Substring(4) }
    $answer = Invoke-RestMethod -Method Post -Uri $uri -Headers $headers -ContentType 'application/json' `
        -Body (@{ action = $Action } | ConvertTo-Json -Compress) -NoProxy -MaximumRedirection 0 -TimeoutSec 90
    if ($answer.ok -ne $true) {
        throw "Failed CLI request for $Action."
    }
    return $answer.data
}

function Start-IsolatedAgentWorker([int]$OwnerId) {
    $result = Invoke-IsolatedAgentQuery 'list'
    if ($result.agents -isnot [Array]) {
        throw 'Invalid agent listing.'
    }
    $children = @(Get-DesktopHostProcess $OwnerId)
    if ($children.Count -ne 1 -or $children[0].ExecutablePath -ne (Join-Path $copy 'runtime/node.exe')) {
        throw 'Expected one adjacent Node worker during discovery.'
    }
    Get-Process -Id $children[0].ProcessId
}

function Test-PackagedWindow([switch]$Live) {
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $copy 'Oinas.exe'))
    $start.WorkingDirectory = $work
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.Environment['KETTU_GPUI_DATA_DIR'] = $profileParent
    # An inherited --require would stop the bundled service from starting.
    $start.Environment['NODE_OPTIONS'] = '--require=missing-injection.cjs'
    $start.Environment['NODE_PATH'] = $work
    if (-not $Compatibility) {
        $start.Environment['PATH'] = "$env:SystemRoot\System32;$env:SystemRoot"
    }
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
            if (@(Get-DesktopHostProcess $app.Id).Count) {
                throw 'The native desktop started an agent worker before a request.'
            }
            if (-not (Test-Path -LiteralPath (Join-Path $profile 'gpui-lock.sqlite')) -or
                ($Live -and -not (Test-Path -LiteralPath $bridge))) {
                continue
            }
            break
        }
        if ($app.WaitForExit(2000) -or -not $app.Responding -or @(Get-DesktopHostProcess $app.Id).Count) {
            throw 'The packaged native host did not stay ready without Node.'
        }
        if ($Live) {
            # The first launch exercises closing during startup. On restart wait
            # for the catalog to reach the empty workspace in this profile.
            $ready = [System.Windows.Automation.PropertyCondition]::new(
                [System.Windows.Automation.AutomationElement]::NameProperty, '请选择一个本地项目。'
            )
            do {
                if ($timer.Elapsed.TotalSeconds -gt 45 -or $app.WaitForExit(150) -or @(Get-DesktopHostProcess $app.Id).Count) {
                    throw 'The relaunched desktop did not reach the local project picker.'
                }
                $tree = [System.Windows.Automation.AutomationElement]::FromHandle($window)
                if ($tree.Current.ProcessId -ne $app.Id) {
                    throw 'The test window belongs to another application.'
                }
                $status = $tree.FindFirst([System.Windows.Automation.TreeScope]::Descendants, $ready)
            } while ($null -eq $status -or $status.Current.IsOffscreen)
            Write-Output 'The live desktop loaded the local catalog without an agent worker.'
            if ((Invoke-IsolatedAgentQuery 'status').enabled -ne $true -or @(Get-DesktopHostProcess $app.Id).Count) {
                throw 'CLI status did not stay on the broker.'
            }
            if ($Compatibility) {
                $node = Start-IsolatedAgentWorker $app.Id
                foreach ($name in 'threads.db', 'usage.db') {
                    if (-not (Test-Path -LiteralPath (Join-Path $state $name) -PathType Leaf)) {
                        throw "The worker did not open $name."
                    }
                }
                if (-not $node.WaitForExit(105000) -or $node.ExitCode -ne 0 -or $app.HasExited) {
                    throw 'The worker did not return the profile to the broker after idle.'
                }
                $node.Dispose()
                $node = $null
                if (@(Get-DesktopHostProcess $app.Id).Count -or (Invoke-IsolatedAgentQuery 'status').enabled -ne $true) {
                    throw 'The listener was lost during idle transfer.'
                }
                $node = Start-IsolatedAgentWorker $app.Id
                Write-Output 'The packaged service started on demand, exited on idle and restarted.'
            }
            else {
                $list = Invoke-IsolatedAgentQuery 'list'
                if ($list.agents -isnot [Array] -or @(Get-DesktopHostProcess $app.Id).Count) {
                    throw 'Native discovery failed or started a desktop Node process.'
                }
                Write-Output 'Native discovery returned the local agent list without Node.'
            }
        }
        else {
            Write-Output 'Enter on the welcome page started the native host.'
        }
        if (-not $app.CloseMainWindow()) {
            throw 'Could not request that the packaged window close.'
        }
        if (-not $app.WaitForExit(20000)) {
            throw 'The packaged desktop timed out during shutdown.'
        }
        if (($null -ne $node -and -not $node.HasExited) -or (Test-Path -LiteralPath $bridge)) {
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

$required = @('Oinas.exe', 'runtime/kettu-browser-host.exe', 'runtime/kettu-mcp-bridge.exe')
if ($Compatibility) {
    $required += @('runtime/node.exe', 'runtime/desktop.cjs', 'runtime/kettu-host.node')
} else {
    foreach ($file in 'node.exe', 'desktop.cjs', 'live-host.cjs', 'kettu-host.node', 'agents-cli.cjs', 'node_modules') {
        if (Test-Path -LiteralPath (Join-Path $Package "runtime/$file")) {
            throw "Unexpected Node runtime file in the native desktop package: $file"
        }
    }
}
foreach ($file in $required) {
    if (-not (Test-Path -LiteralPath (Join-Path $Package $file) -PathType Leaf)) {
        throw "The packaged directory is missing $file."
    }
}
$work = [IO.Directory]::CreateTempSubdirectory('gpui-package-').FullName
$copy = Join-Path $work 'Oinas 本地版'
$profileParent = Join-Path $work 'test profile'
$profile = Join-Path $profileParent 'Oinas'
$state = Join-Path $profile 'state'
$bridge = Join-Path $profile 'mcp-bridge.txt'
try {
    Copy-Item -LiteralPath $Package -Destination $copy -Recurse
    Test-PackagedWindow
    $settingsPath = Join-Path $profile 'settings.json'
    $settings = if (Test-Path -LiteralPath $settingsPath) {
        Get-Content -LiteralPath $settingsPath -Raw | ConvertFrom-Json -AsHashtable
    } else { @{ version = 1 } }
    $settings.cli = @{ agents = @{ enabled = $true } }
    $settings | ConvertTo-Json -Depth 64 | Set-Content -LiteralPath $settingsPath -Encoding utf8NoBOM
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
