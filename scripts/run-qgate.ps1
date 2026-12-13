# Run one qgateway command against the built binary and show its exit
# code and both output streams. The command and its arguments are passed
# as a single array built by the caller; nothing here is named after a
# PowerShell automatic variable, and the command line is printed so a
# wrong invocation cannot pass for a result.
#
# Usage: run-qgate.ps1 -Exe <qgate.exe> -Argv @('status','--data-dir',...)

param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string[]]$Argv
)

$out = Join-Path $env:TEMP ("qgate-run-" + [Guid]::NewGuid().ToString('N') + ".out")
$err = Join-Path $env:TEMP ("qgate-run-" + [Guid]::NewGuid().ToString('N') + ".err")

# Quote each argument for the Windows command line the way a shell would.
$quoted = $Argv | ForEach-Object { if ($_ -match '\s') { '"' + $_ + '"' } else { $_ } }
$process = Start-Process -FilePath $Exe -ArgumentList ($quoted -join ' ') `
    -NoNewWindow -PassThru -RedirectStandardOutput $out -RedirectStandardError $err

$null = $process.WaitForExit(20000)
"argv:      qgate $($Argv -join ' ')"
if ($process.HasExited) {
    "exit code: $($process.ExitCode)"
} else {
    "exit code: (still running after 20 s)"
    Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue
}
"--- stdout ---"
Get-Content $out -ErrorAction SilentlyContinue | ForEach-Object { "  $_" }
"--- stderr ---"
Get-Content $err -ErrorAction SilentlyContinue | ForEach-Object { "  $_" }
Remove-Item $out, $err -Force -ErrorAction SilentlyContinue
