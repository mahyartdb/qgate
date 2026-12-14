# Hand-run of the login against the real binary, the way the Inertia
# browser client does it: open the login page for a session and the
# XSRF-TOKEN cookie, then POST with the token in the X-XSRF-TOKEN header
# and a JSON body.
#
# Usage: handrun-login.ps1 -Install <folder holding qgate.exe>
#
# The install must already be set up (init has run) and no Host may be
# running: reset-password refuses while one is. This script resets the
# password so it knows one, starts the Host, logs in, and stops it.
#
# Every command is run through Start-Process and waited on by its own
# handle, so nothing here waits on the detached Host. Results go to a log
# file that is read at the end: a pwsh whose output is piped stays open
# while a child holds the pipe.
#
# Names to keep away from, because PowerShell owns them and matching is
# case-insensitive: $Host, $Home, $Args, $Pid, $Input.

param(
    [Parameter(Mandatory)][string]$Install
)

$ErrorActionPreference = 'Continue'
$exe = Join-Path $Install 'qgate.exe'
$root = Join-Path $env:TEMP 'opencode'
$logFile = Join-Path $root 'handrun-login.log'
"=== hand-run $(Get-Date -Format 'HH:mm:ss') ===" | Set-Content $logFile

function Say($line) { $line | Add-Content $logFile }

function Run($argv) {
    $p = Start-Process -FilePath $exe -ArgumentList $argv -WorkingDirectory 'C:\' -NoNewWindow -PassThru -RedirectStandardOutput "$root\o.txt" -RedirectStandardError "$root\e.txt"
    if (-not $p.WaitForExit(90000)) {
        Say "  $argv : STILL RUNNING after 90 s"
        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
        return $null
    }
    [pscustomobject]@{ Code = $p.ExitCode; Out = @(Get-Content "$root\o.txt"); Err = @(Get-Content "$root\e.txt") }
}

# The component name of an Inertia page's HTML.
function ComponentOf($html) {
    ([regex]::Match($html, '"component":"(\w+)"')).Groups[1].Value
}

# Send a request and return the response for any status, 3xx included:
# -MaximumRedirection 0 throws on a redirect instead of returning it.
function Send($method, $url, $jar, $headers, $body) {
    Invoke-WebRequest -Uri $url -Method $method -WebSession $jar -Headers $headers -ContentType 'application/json' -Body $body -UseBasicParsing -TimeoutSec 15 -SkipHttpErrorCheck
}

if (@(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'").Count -gt 0) {
    Say "ABORT: a qgate process is already running."
    Get-Content $logFile
    return
}

try {
    $r = Run 'reset-password --data-dir data'
    Say "reset-password: exit $($r.Code)"
    if ($r.Code -ne 0) { throw ($r.Err -join "`n") }
    $password = ($r.Out | Where-Object { $_ -match '^Setup password: ' }) -replace '^Setup password: ', ''
    Say "  a new Setup password was issued (not written to this log)"

    $r = Run 'start --data-dir data'
    Say "start: exit $($r.Code)"
    if ($r.Code -ne 0) { throw ($r.Err -join "`n") }

    $base = 'http://127.0.0.1:8000'
    $own = @{ Host = '127.0.0.1:8000' }
    $jar = New-Object Microsoft.PowerShell.Commands.WebRequestSession

    $page = Invoke-WebRequest -Uri "$base/login" -WebSession $jar -Headers $own -UseBasicParsing -TimeoutSec 15 -SkipHttpErrorCheck
    Say "GET /login as a guest -> $($page.StatusCode), component: $(ComponentOf $page.Content)"
    $xsrf = ($jar.Cookies.GetCookies($base) | Where-Object { $_.Name -eq 'XSRF-TOKEN' } | Select-Object -First 1).Value
    $sessionName = ($jar.Cookies.GetCookies($base) | Where-Object { $_.Name -match 'session' } | Select-Object -First 1).Name
    Say "  cookies: XSRF-TOKEN $(if ($xsrf) { 'present' } else { 'MISSING' }), session $(if ($sessionName) { $sessionName } else { 'MISSING' })"
    $version = ([regex]::Match($page.Content, '"version":"(\w+)"')).Groups[1].Value
    $write = @{ Host = '127.0.0.1:8000'; Origin = $base; 'X-XSRF-TOKEN' = $xsrf; 'X-Inertia' = 'true'; 'X-Inertia-Version' = $version }

    # What an Inertia visit came to: with `X-Inertia: true` a redirect is a
    # 200 whose x-inertia-location names the page, and the component is
    # only on a plain GET. So every write is followed by a plain GET that
    # names what is served now.
    function ServedNow {
        $seen = Invoke-WebRequest -Uri "$base/" -WebSession $jar -Headers $own -UseBasicParsing -TimeoutSec 15 -SkipHttpErrorCheck
        $where = if ($seen.Headers['x-inertia-location']) { $seen.Headers['x-inertia-location'] } elseif ($seen.Headers['location']) { $seen.Headers['location'] } else { '/' }
        "$($seen.StatusCode) at $where, component: $(ComponentOf $seen.Content)"
    }

    $login = Send 'Post' "$base/login" $jar $write (@{ username = 'admin'; password = $password } | ConvertTo-Json -Compress)
    Say "POST /login, right password, with the token -> $($login.StatusCode)"
    Say "  served now: $(ServedNow)"

    # A login regenerates the session, so the token changed with it. The
    # browser client reads the cookie again on every request; do the same.
    $xsrfAfter = ($jar.Cookies.GetCookies($base) | Where-Object { $_.Name -eq 'XSRF-TOKEN' } | Select-Object -First 1).Value
    Say "  XSRF-TOKEN after login: $(if ($xsrfAfter -eq $xsrf) { 'unchanged' } else { 'changed' })"
    $write['X-XSRF-TOKEN'] = $xsrfAfter

    $wrong = Send 'Post' "$base/login" $jar $write '{"username":"admin","password":"not-it"}'
    Say "POST /login, wrong password, fresh token -> $($wrong.StatusCode)"
    Say "  served now: $(ServedNow)"

    $logout = Send 'Post' "$base/logout" $jar $write '{}'
    Say "POST /logout, fresh token -> $($logout.StatusCode)"
    Say "  served now: $(ServedNow)"

    # Which check refuses which request. Each is sent while logged out,
    # so a refusal is the check and not the login's own error.
    $xsrfNow = ($jar.Cookies.GetCookies($base) | Where-Object { $_.Name -eq 'XSRF-TOKEN' } | Select-Object -First 1).Value
    $write['X-XSRF-TOKEN'] = $xsrfNow
    $good = Send 'Post' "$base/login" $jar $write (@{ username = 'admin'; password = $password } | ConvertTo-Json -Compress)
    Say "POST /login again, token and origin right -> $($good.StatusCode)  (the control: these two checks let it through)"
    $xsrfNow = ($jar.Cookies.GetCookies($base) | Where-Object { $_.Name -eq 'XSRF-TOKEN' } | Select-Object -First 1).Value
    Send 'Post' "$base/logout" $jar (@{ Host = '127.0.0.1:8000'; Origin = $base; 'X-XSRF-TOKEN' = $xsrfNow; 'X-Inertia' = 'true' }) '{}' | Out-Null

    $noToken = Send 'Post' "$base/login" $jar @{ Host = '127.0.0.1:8000'; Origin = $base } '{"username":"admin","password":"x"}'
    Say "POST /login, origin right, no token -> $($noToken.StatusCode)"
    $evil = Send 'Post' "$base/login" $jar @{ Host = '127.0.0.1:8000'; Origin = 'https://evil.example'; 'X-XSRF-TOKEN' = $xsrfNow } '{"username":"admin","password":"x"}'
    Say "POST /login, foreign origin, token right -> $($evil.StatusCode)"
    Say "  served now: $(ServedNow)"
} catch {
    Say "the step failed: $($_.Exception.Message)"
} finally {
    $r = Run 'stop --data-dir data'
    Say "stop: exit $($r.Code)"
    $deadline = (Get-Date).AddSeconds(10)
    while ((Get-Date) -lt $deadline -and @(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'").Count -gt 0) { Start-Sleep -Milliseconds 100 }
    Say "qgate processes left: $(@(Get-CimInstance Win32_Process -Filter "Name='qgate.exe'").Count)"
    Remove-Item "$root\o.txt", "$root\e.txt" -Force -ErrorAction SilentlyContinue
    Get-Content $logFile
}
