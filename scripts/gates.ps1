# Every gate AGENTS.md names, in its order, with one line of result per
# gate. Writes nothing to the pipeline that a child could hold open.
#
# Usage: gates.ps1 [-WithFrontend]

param(
    [switch]$WithFrontend
)

# The repo root: the folder this script's own folder sits in.
$repo = Split-Path $PSScriptRoot -Parent

$ErrorActionPreference = 'Continue'
$root = Join-Path $env:TEMP 'opencode'
$out = Join-Path $root 'gates.log'
Remove-Item $out -Force -ErrorAction SilentlyContinue
function Say($line) { $line | Add-Content $out }

# Run a program and return its exit code; its output goes to a file.
# `npm` and `cargo` are shims: on Windows they are `npm.cmd` and
# `cargo.exe`, found through PATH, because Start-Process will not run a
# bare shim name.
function ExitCodeOf($exe, $argv, $logName) {
    $resolved = (Get-Command $exe -ErrorAction Stop).Source
    $p = Start-Process -FilePath $resolved -ArgumentList $argv -WorkingDirectory $repo -NoNewWindow -PassThru -RedirectStandardOutput "$root\$logName.out" -RedirectStandardError "$root\$logName.err"
    if (-not $p.WaitForExit(1800000)) {
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        return -1
    }
    $p.ExitCode
}

function Findings($logName) {
    @(Get-Content "$root\$logName.out", "$root\$logName.err" -ErrorAction SilentlyContinue | Select-String -Pattern '^(error|warning)(\[|:)').Count
}

Say "=== gates $(Get-Date -Format 'yyyy-MM-dd HH:mm:ss') ==="

$null = ExitCodeOf 'cargo' @('--version') 'cargo'
Say "cargo: $((Get-Content "$root\cargo.out" -ErrorAction SilentlyContinue | Select-Object -First 1))"

$code = ExitCodeOf 'cargo' @('fmt', '--all', '--', '--check') 'fmt'
Say "1. fmt --check exit $code"

$code = ExitCodeOf 'cargo' @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings') 'clippy'
$bad = Findings 'clippy'
Say "2. clippy -D warnings exit $code, $bad finding(s)"
if ($code -ne 0) { Get-Content "$root\clippy.out", "$root\clippy.err" | Select-String -Pattern '^(error|warning)(\[|:)' -Context 0,12 | Select-Object -First 4 | ForEach-Object { Say ("   " + $_.Line); $_.Context.PostContext | ForEach-Object { Say ("   " + $_) } } }

$suites = 'login_page', 'login', 'guard', 'lifecycle', 'start', 'start_launch', 'init', 'init_fresh', 'reset_backup', 'probe', 'probe_timing', 'host_identity', 'production_probe', 'cors', 'api', 'menu', 'settings', 'log_page', 'registry', 'boot', 'canary', 'vault', 'vault_lock', 'secrets_table', 'home_complete', 'capabilities_e2e', 'commands_parity'
$passed = 0
$failed = 0
$hung = @()
foreach ($s in $suites) {
    $code = ExitCodeOf 'cargo' @('test', '--test', $s) 'suite'
    if ($code -eq -1) {
        $hung += $s
        Get-CimInstance Win32_Process | Where-Object { $_.Name -like "$s-*" -or $_.Name -eq 'qgate.exe' } | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
        $failed += 1
        continue
    }
    $t = Get-Content "$root\suite.out", "$root\suite.err" -ErrorAction SilentlyContinue
    $r = ($t | Select-String -Pattern '^test result').Line
    if ($r) {
        $passed += [int]($r -replace '.* (\d+) passed;.*', '$1')
        $failed += [int]($r -replace '.* (\d+) failed.*', '$1')
    } else {
        # No result line: the suite did not run at all, which is a
        # failure and must not read as "0 failed".
        $failed += 1
    }
    if ($code -ne 0 -or -not $r) {
        Say "   $s exit $code : $(if ($r) { $r } else { 'DID NOT RUN' })"
        $t | Select-String -Pattern 'panicked|^error' -Context 0,5 | Select-Object -First 3 | ForEach-Object { Say ("      " + $_.Line); $_.Context.PostContext | ForEach-Object { Say ("      " + $_) } }
    }
}
# The workspace crates' own tests: a Capability's package tests run
# against no application (DESIGN.md §11), so they are one `--tests` run.
$code = ExitCodeOf 'cargo' @('test', '-p', 'qgateway-identity', '-p', 'qgateway-llm', '-p', 'qgateway-mail', '-p', 'qgateway-proxy', '-p', 'qgateway-relay', '--tests') 'identity'
$t = Get-Content "$root\identity.out", "$root\identity.err" -ErrorAction SilentlyContinue
$ir = ($t | Select-String -Pattern '^test result').Line
if ($ir) {
    $passed += ($ir | ForEach-Object { [int]($_ -replace '.* (\d+) passed;.*', '$1') } | Measure-Object -Sum).Sum
    $failed += ($ir | ForEach-Object { [int]($_ -replace '.* (\d+) failed.*', '$1') } | Measure-Object -Sum).Sum
} else {
    $failed += 1
    Say "   identity exit $code : DID NOT RUN"
    $t | Select-String -Pattern 'panicked|^error' -Context 0,5 | Select-Object -First 3 | ForEach-Object { Say ("      " + $_.Line); $_.Context.PostContext | ForEach-Object { Say ("      " + $_) } }
}
$code = ExitCodeOf 'cargo' @('test', '--lib') 'lib'
$t = Get-Content "$root\lib.out", "$root\lib.err" -ErrorAction SilentlyContinue
$lr = ($t | Select-String -Pattern '^test result').Line
if ($lr) {
    $passed += [int]($lr -replace '.* (\d+) passed;.*', '$1')
    $failed += [int]($lr -replace '.* (\d+) failed.*', '$1')
} else {
    $failed += 1
    Say "   lib exit $code : DID NOT RUN"
    $t | Select-String -Pattern 'panicked|^error' -Context 0,5 | Select-Object -First 3 | ForEach-Object { Say ("      " + $_.Line); $_.Context.PostContext | ForEach-Object { Say ("      " + $_) } }
}
$hungNote = if ($hung.Count) { "  HUNG: $($hung -join ', ')" } else { '' }
Say "3. $($suites.Count) integration suites + lib: passed $passed, failed $failed$hungNote"

if ($WithFrontend) {
    # The gates `npm run` names, run as node on the script each one is.
    # Start-Process cannot start `npm`: it is a batch shim, and Windows
    # will not run a batch file as a Win32 application. These are the
    # commands `package.json` gives for types:check, check and build:
    # `tsc --noEmit`, `vp check`, `vp build`. The two entry files are the
    # ones node_modules/.bin/tsc.cmd and vp.cmd name.
    $node = (Get-Command node -ErrorAction Stop).Source
    $tsc = Join-Path $repo 'node_modules\typescript\bin\tsc'
    $vp = Join-Path $repo 'node_modules\vite-plus\bin\vp'
    foreach ($entry in $tsc, $vp) {
        if (-not (Test-Path $entry)) { Say "   MISSING $entry : the frontend gates cannot run" }
    }

    $code = ExitCodeOf $node @($tsc, '--noEmit') 'types'
    Say "4. types:check (tsc --noEmit) exit $code"

    $code = ExitCodeOf $node @($vp, 'check') 'vp'
    Say "5. check (vp check) exit $code"
    if ($code -ne 0) { Get-Content "$root\vp.out", "$root\vp.err" | Where-Object { $_ -match '^(error|x |Found)' } | Select-Object -First 8 | ForEach-Object { Say ("   " + $_.Trim()) } }

    $code = ExitCodeOf $node @($vp, 'build') 'vite'
    Say "6. build (vp build) exit $code"
    if ($code -ne 0) {
        Get-Content "$root\vite.out", "$root\vite.err" | Select-String -Pattern 'error|Error' -Context 0,6 | Select-Object -First 2 | ForEach-Object { Say ("   " + $_.Line.Trim()); $_.Context.PostContext | ForEach-Object { Say ("   " + $_.Trim()) } }
    } else {
        Get-Content "$root\vite.out", "$root\vite.err" | Select-String -Pattern 'Login-|Welcome-|built in' | ForEach-Object { Say ("   " + $_.Line.Trim()) }
    }

    $code = ExitCodeOf 'python' @('scripts/render-matrix.py', '--check') 'matrix'
    Say "   matrix --check exit $code"
}

$null = ExitCodeOf 'cargo' @('tree', '-i', 'laravel-rust') 'tree'
Say "one laravel-rust: $((Get-Content "$root\tree.out" -ErrorAction SilentlyContinue | Select-Object -First 1))"
Say "qgate processes left: $(@(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'").Count)"
Get-Content $out
