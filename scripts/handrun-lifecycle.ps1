# Hand-run of `start`, `status` and `stop` against a built binary, from a
# working directory that is not the program's.
#
# Usage: handrun-lifecycle.ps1 -Install <folder holding qgate.exe> -Port <n>
#
# The install folder must hold the program beside its `.env`, `public`,
# `resources` and `storage`, as a real install does. The run uses a Data
# folder inside it and a chosen port.
#
# Every command is run through Start-Process and waited on by its own
# handle. The detached Host inherits nothing from this shell, because
# each command's output goes to a file. Nothing here waits on the Host
# itself.
#
# It prints the exact argv, the exit code and both streams of every
# command, then every qgate process it can see after each step.

param(
    [Parameter(Mandatory)][string]$Install,
    [Parameter(Mandatory)][int]$Port
)

$ErrorActionPreference = 'Continue'
$exe = Join-Path $Install 'qgate.exe'
$data = Join-Path $Install 'data'
$run = Join-Path $env:TEMP "qgate-handrun-$Port"
Remove-Item $run -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $run | Out-Null

function Show-Qgate {
    $all = @(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'")
    $line = "  qgate processes: $($all.Count)"
    foreach ($p in $all) { $line += "`n      pid $($p.ProcessId) [$($p.CommandLine)]" }
    $line
}

function Show-Listener {
    $c = Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($c) { "  port $Port listening, pid $($c.OwningProcess)" } else { "  port $Port free" }
}

function Run-Qgate([string[]]$Argv) {
    $out = Join-Path $run 'step.out'
    $err = Join-Path $run 'step.err'
    # Run from C:\ so nothing is found through the working directory.
    $quoted = $Argv | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }
    $process = Start-Process -FilePath $exe -ArgumentList ($quoted -join ' ') -WorkingDirectory 'C:\' `
        -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError $err
    if (-not $process.WaitForExit(30000)) {
        "  STILL RUNNING after 30 s; ending the command, not the Host"
        Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
    }
    "`n=== qgate $($Argv -join ' ') ==="
    "exit code: $($process.ExitCode)"
    Get-Content $out -ErrorAction SilentlyContinue | ForEach-Object { "  [stdout] $_" }
    Get-Content $err -ErrorAction SilentlyContinue | ForEach-Object { "  [stderr] $_" }
}

$before = @(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'")
if ($before.Count -gt 0) {
    "ABORT: a qgate process is already running, so this run would prove nothing."
    $before | ForEach-Object { "  pid $($_.ProcessId) [$($_.CommandLine)]" }
    return
}

Run-Qgate @('status', '--data-dir', $data)
Run-Qgate @('start', '--data-dir', $data, '--port', "$Port")
Show-Qgate
Show-Listener
"  pid file:"
Get-Content (Join-Path $data 'qgateway.pid') -ErrorAction SilentlyContinue | ForEach-Object { "      $_" }
Run-Qgate @('status', '--data-dir', $data)
Run-Qgate @('start', '--data-dir', $data, '--port', "$Port")
"  (the line above must not add a Host)"
Show-Qgate
Run-Qgate @('stop', '--data-dir', $data)
$deadline = (Get-Date).AddSeconds(8)
while ((Get-Date) -lt $deadline -and
       (Get-NetTCPConnection -LocalPort $Port -State Listen -ErrorAction SilentlyContinue)) {
    Start-Sleep -Milliseconds 100
}
Show-Listener
Show-Qgate
Run-Qgate @('status', '--data-dir', $data)

"`n=== cleanup ==="
foreach ($p in @(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'")) {
    if ($p.CommandLine -match "serve --host 127\.0\.0\.1 --port $Port") {
        Stop-Process -Id $p.ProcessId -Force
        "  ended the Host this run started: pid $($p.ProcessId)"
    } else {
        "  LEFT ALONE, not this run's Host: pid $($p.ProcessId) [$($p.CommandLine)]"
    }
}
Show-Qgate
Show-Listener
