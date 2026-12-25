# Qgateway installer for Windows (PowerShell 5.1 or later).
#
# Installs qgateway.exe into a folder of your choice, verifies its SHA-256
# checksum against a SHA256SUMS.txt from the release, adds the folder to your
# user PATH, and prints where it installed.
#
# Usage:
#   install.ps1                          # asks for the install folder,
#                                        # downloads the latest release
#   install.ps1 -BinaryPath C:\bin\qgateway.exe
#                                        # installs a local build, no download
#   install.ps1 -Version v0.1.0          # downloads that release tag
#   install.ps1 -InstallDir D:\tools\qgateway
#   $env:GITHUB_TOKEN = '...'; install.ps1   # a private repository's release
#
# A private repository's release assets need a GitHub token with read access,
# passed through -Token or the GITHUB_TOKEN environment variable.
#
# The binary is unsigned. Windows SmartScreen warns about it the first time
# you run it: click "More info", then "Run anyway" — after you have compared
# the checksum this script prints with the one on the release page.

[CmdletBinding()]
param(
    # A local binary to install instead of downloading a release.
    [string]$BinaryPath,

    # A release tag to download (e.g. 0.1.0). Empty means the latest release.
    [string]$Version,

    # Where to install. Asked for when empty; default below.
    [string]$InstallDir,

    # GitHub repository to download from.
    [string]$Repo = 'mahyartdb/qgate',

    # GitHub token for a private repository's release assets.
    [string]$Token = $env:GITHUB_TOKEN
)

$ErrorActionPreference = 'Stop'
$DefaultDir = Join-Path $env:LOCALAPPDATA 'Qgateway'
$SumFile = 'SHA256SUMS.txt'

function Read-InstallDir {
    param([string]$Current)
    if ($Current) { return $Current }
    Write-Host "Where should Qgateway be installed? [$DefaultDir]"
    $answer = Read-Host 'Install folder'
    if ($answer) { return $answer }
    return $DefaultDir
}

function Get-ExpectedSum {
    # Returns the expected sha256 for the named release asset from SHA256SUMS.txt text.
    param([string]$SumsText, [string]$Name = 'qgateway-x86_64-pc-windows-msvc.zip')
    foreach ($line in ($SumsText -split "`r?`n")) {
        $parts = ($line.Trim() -split '\s+', 2)
        if ($parts.Count -eq 2 -and $parts[0].Length -eq 64 -and $parts[1].Trim().TrimStart('*') -eq $Name) {
            return $parts[0].ToLower()
        }
    }
    return $null
}

function Test-Checksum {
    param([string]$Path, [string]$SumsText, [string]$Name = 'qgateway-x86_64-pc-windows-msvc.zip')
    $actual = (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLower()
    Write-Host "SHA-256 of ${Name}:"
    Write-Host "  $actual"
    $expected = Get-ExpectedSum -SumsText $SumsText -Name $Name
    if (-not $expected) {
        Write-Warning "SHA256SUMS.txt names no $Name. Cannot verify the checksum. Compare the hash above with the release page by hand."
        return $true
    }
    if ($actual -ne $expected) {
        Write-Error ("CHECKSUM MISMATCH for {0}: expected {1}, got {2}. The download is corrupt or tampered with. Delete it and do not run it." -f $Path, $expected, $actual)
        return $false
    }
    Write-Host 'Checksum verified against SHA256SUMS.txt.'
    return $true
}

function Add-ToUserPath {
    param([string]$Dir)
    $dirNormalized = $Dir.TrimEnd('\')
    $current = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not $current) { $current = '' }
    $entries = $current -split ';' | Where-Object { $_ }
    if ($entries -contains $dirNormalized) {
        Write-Host "PATH already contains $dirNormalized"
        return
    }
    $entries += $dirNormalized
    [Environment]::SetEnvironmentVariable('Path', ($entries -join ';'), 'User')
    Write-Host "Added $dirNormalized to your user PATH. Open a new terminal for it to take effect."
}

$staged = $null
$stageDir = $null

# --- Resolve the binary to install -----------------------------------------

if ($BinaryPath) {
    if (-not (Test-Path -LiteralPath $BinaryPath -PathType Leaf)) {
        Write-Error "Binary not found: $BinaryPath"
        exit 2
    }
    $BinaryPath = (Resolve-Path -LiteralPath $BinaryPath).Path
    # A local binary carries no SHA256SUMS.txt; print its hash so it can be
    # compared with the checksum you got the binary with, by hand.
    $sums = ''
    $hash = (Get-FileHash -Path $BinaryPath -Algorithm SHA256).Hash.ToLower()
    Write-Host "SHA-256 of the local binary:"
    Write-Host "  $hash"
}
else {
    $temp = Join-Path ([System.IO.Path]::GetTempPath()) ("qgateway-install-" + [System.Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $temp | Out-Null
    try {
        $headers = @{ 'User-Agent' = 'qgateway-installer' }
        $zipName = 'qgateway-x86_64-pc-windows-msvc.zip'
        $zip = Join-Path $temp $zipName
        $sumsPath = Join-Path $temp $SumFile
        if ($Token) {
            # A private repository serves release assets only through the API.
            $apiHeaders = @{ 'User-Agent' = 'qgateway-installer'; Accept = 'application/vnd.github+json'; Authorization = "Bearer $Token" }
            $releaseUri = if ($Version) {
                "https://api.github.com/repos/$Repo/releases/tags/$Version"
            }
            else {
                "https://api.github.com/repos/$Repo/releases/latest"
            }
            $release = Invoke-RestMethod -Headers $apiHeaders -Uri $releaseUri
            if (-not $Version) { $Version = $release.tag_name }
            Write-Host "Downloading Qgateway $Version for Windows (x86_64)..."
            $assetHeaders = @{ 'User-Agent' = 'qgateway-installer'; Accept = 'application/octet-stream'; Authorization = "Bearer $Token" }
            foreach ($pair in @(@($zipName, $zip), @($SumFile, $sumsPath))) {
                $asset = $release.assets | Where-Object { $_.name -eq $pair[0] } | Select-Object -First 1
                if (-not $asset) {
                    Write-Error "Release $Version has no $($pair[0]) asset."
                    exit 3
                }
                Invoke-WebRequest -Headers $assetHeaders -Uri $asset.url -OutFile $pair[1]
            }
        }
        else {
            if ($Version) {
                $base = "https://github.com/$Repo/releases/download/$Version"
            }
            else {
                $latest = Invoke-RestMethod -Headers $headers -Uri "https://api.github.com/repos/$Repo/releases/latest"
                $Version = $latest.tag_name
                $base = "https://github.com/$Repo/releases/download/$Version"
            }
            Write-Host "Downloading Qgateway $Version for Windows (x86_64)..."
            Invoke-WebRequest -Headers $headers -Uri "$base/$zipName" -OutFile $zip
            Invoke-WebRequest -Headers $headers -Uri "$base/$SumFile" -OutFile $sumsPath
        }
        $sums = Get-Content -LiteralPath $sumsPath -Raw
        if (-not (Test-Checksum -Path $zip -SumsText $sums -Name $zipName)) { exit 1 }

        Expand-Archive -LiteralPath $zip -DestinationPath $temp
        $extracted = Get-ChildItem -Path $temp -Recurse -Filter 'qgateway.exe' | Select-Object -First 1
        if (-not $extracted) {
            Write-Error "Release archive contains no qgateway.exe."
            exit 3
        }
        $BinaryPath = $extracted.FullName
        # The staging folder is removed in finally; keep the binary and the
        # frontend folders elsewhere until they are copied to the install
        # folder.
        $stageDir = Join-Path ([System.IO.Path]::GetTempPath()) ("qgateway-stage-" + [System.Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $stageDir | Out-Null
        $staged = Join-Path $stageDir 'qgateway.exe'
        Copy-Item -LiteralPath $BinaryPath -Destination $staged -Force
        foreach ($name in @('resources', 'public')) {
            if (Test-Path (Join-Path $temp $name)) {
                Copy-Item -LiteralPath (Join-Path $temp $name) -Destination (Join-Path $stageDir $name) -Recurse -Force
            }
        }
        $BinaryPath = $staged
    }
    finally {
        Remove-Item -LiteralPath $temp -Recurse -Force -ErrorAction SilentlyContinue
    }
}

# --- Install ----------------------------------------------------------------

$InstallDir = Read-InstallDir -Current $InstallDir
$InstallDir = [System.IO.Path]::GetFullPath($InstallDir)
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
$target = Join-Path $InstallDir 'qgateway.exe'
Copy-Item -LiteralPath $BinaryPath -Destination $target -Force
if ($staged) {
    foreach ($name in @('resources', 'public')) {
        if (Test-Path (Join-Path $stageDir $name)) {
            Copy-Item -LiteralPath (Join-Path $stageDir $name) -Destination (Join-Path $InstallDir $name) -Recurse -Force
        }
    }
    Remove-Item -LiteralPath $stageDir -Recurse -Force -ErrorAction SilentlyContinue
}

Add-ToUserPath -Dir $InstallDir

Write-Host ''
Write-Host "Installed to: $target"
Write-Host 'This release is UNSIGNED. Windows SmartScreen will warn the first time you run it:'
Write-Host 'click "More info", then "Run anyway", after comparing the checksum above with the'
Write-Host 'one on the release page.'
Write-Host ''
Write-Host 'Next step: open a new terminal and run:'
Write-Host '  qgateway init --data-dir data'
Write-Host '  qgateway start'
