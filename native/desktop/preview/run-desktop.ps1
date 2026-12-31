#Requires -Version 7.0
# Run from a private copy so the next Cargo build can replace the executable.
param([string]$Image)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$source = Get-Item -LiteralPath $Image
$helper = 'gpui-html-script-host.exe'
$runs = [IO.Directory]::CreateDirectory((Join-Path $source.DirectoryName 'kettu-runs'))
if ($runs.Attributes -band [IO.FileAttributes]::ReparsePoint) {
    throw 'Unexpected development run directory.'
}

# Leave recently used images available for an in-flight desktop restart.
$cutoff = [DateTime]::UtcNow.AddMinutes(-1)
foreach ($entry in $runs.EnumerateDirectories()) {
    if ($entry.Name -notmatch '^run-([0-9]+)-[a-zA-Z0-9]{6}$' -or
        ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
        $entry.LastWriteTimeUtc -ge $cutoff) { continue }
    if (Get-Process -Id ([int]$Matches[1]) -ErrorAction Ignore) { continue }
    try {
        foreach ($name in $source.Name, $helper) {
            [IO.File]::Delete((Join-Path $entry.FullName $name))
        }
        $entry.Delete()
    } catch [IO.IOException], [UnauthorizedAccessException] {
        # Another launch or a restarted desktop can still be using this copy.
        Write-Verbose $_.Exception.Message
    }
}

$suffix = [Guid]::NewGuid().ToString('N').Substring(0, 6)
$run = New-Item -ItemType Directory -Path (Join-Path $runs.FullName "run-$PID-$suffix")
$executable = Join-Path $run.FullName $source.Name
[IO.File]::Copy($source.FullName, $executable)
[IO.File]::Copy((Join-Path $source.DirectoryName $helper), (Join-Path $run.FullName $helper))
$start = [Diagnostics.ProcessStartInfo]::new($executable)
$start.UseShellExecute = $false
foreach ($argument in $args) { $start.ArgumentList.Add($argument) }
$child = [Diagnostics.Process]::Start($start)
try {
    $child.WaitForExit()
    $status = $child.ExitCode
} finally {
    $child.Dispose()
    $run.LastWriteTimeUtc = [DateTime]::UtcNow
}
exit $status
