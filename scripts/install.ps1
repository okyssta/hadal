# Hadal one-line installer for Windows (PowerShell).
#
#   irm https://raw.githubusercontent.com/okyssta/hadal/main/scripts/install.ps1 | iex
#
# Downloads the latest GitHub release zip for Windows x86_64, verifies its
# SHA-256, extracts `hadal.exe`, and installs it to
# %LOCALAPPDATA%\Programs\Hadal\bin (added to your user PATH).
# Set $env:HADAL_VERSION = 'v0.1.0' to pin a specific release.
# Set $env:HADAL_INSTALL_DIR to override the install directory.
$ErrorActionPreference = 'Stop'

$Repo = if ($env:HADAL_REPO) { $env:HADAL_REPO } else { 'okyssta/hadal' }
$Version = if ($env:HADAL_VERSION) { $env:HADAL_VERSION } else { 'latest' }
$InstallDir = if ($env:HADAL_INSTALL_DIR) { $env:HADAL_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Programs\Hadal\bin' }

$arch = if ($env:PROCESSOR_ARCHITECTURE -eq 'ARM64') { 'aarch64' } else { 'x86_64' }
$target = "$arch-pc-windows-msvc"

if ($Version -eq 'latest') {
    $Api = "https://api.github.com/repos/$Repo/releases/latest"
} else {
    $Api = "https://api.github.com/repos/$Repo/releases/tags/$Version"
}

Write-Host "🐡 hadal — fetching latest release for $target…"
$release = Invoke-RestMethod -Uri $Api -Headers @{ Accept = 'application/vnd.github+json' }
$asset = $release.assets | Where-Object { $_.name -match "^hadal-.*-$([regex]::Escape($target))\.zip$" } | Select-Object -First 1
if (-not $asset) { throw "no release asset for $target yet" }

$tag = $release.tag_name
$base = "https://github.com/$Repo/releases/download/$tag"
$tmp = Join-Path $env:TEMP ("hadal-install-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
try {
    $zipPath = Join-Path $tmp $asset.name
    Write-Host "downloading $($asset.name) ($tag)…"
    Invoke-WebRequest -Uri "$base/$($asset.name)" -OutFile $zipPath

    try {
        $sumUrl = "$base/$($asset.name).sha256"
        $expected = (Invoke-WebRequest -Uri $sumUrl -UseBasicParsing).Content.Trim().Split(' ')[0]
        $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLower()
        if ($actual -ne $expected.ToLower()) { throw "checksum mismatch (expected $expected, got $actual)" }
        Write-Host "checksum ok"
    } catch {
        Write-Warning "could not verify SHA-256: $_"
    }

    $extract = Join-Path $tmp 'extract'
    Expand-Archive -Path $zipPath -DestinationPath $extract -Force
    $bin = Get-ChildItem -Path $extract -Recurse -Filter 'hadal.exe' | Select-Object -First 1
    if (-not $bin) { throw 'hadal.exe not found in archive' }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Force $bin.FullName (Join-Path $InstallDir 'hadal.exe')
    Write-Host "installed: $(Join-Path $InstallDir 'hadal.exe')"

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if ($userPath -notlike "*$InstallDir*") {
        [Environment]::SetEnvironmentVariable('Path', "$userPath;$InstallDir", 'User')
        $env:Path += ";$InstallDir"
        Write-Host "added $InstallDir to your user PATH (restart your terminal, or it works now in this session)"
    }
    Write-Host "run: hadal            (opens the TUI)"
    Write-Host "     hadal auth <provider>   (store a key, e.g. deepseek, groq, commandcode)"
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
