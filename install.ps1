# Aware one-line installer for Windows (x86_64)
# Usage: irm https://raw.githubusercontent.com/ColonelCamSG1/aware-lang/main/install.ps1 | iex
$ErrorActionPreference = "Stop"

$Repo = "ColonelCamSG1/aware-lang"
$Archive = "aware-windows-x86_64.zip"
$Version = if ($env:AWARE_VERSION) { $env:AWARE_VERSION } else { "latest" }
$InstallDir = if ($env:AWARE_INSTALL_DIR) { $env:AWARE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "Aware" }

if (-not [System.Environment]::Is64BitOperatingSystem) {
    Write-Error "Prebuilt Aware Windows binaries require 64-bit Windows (x86_64)."
    exit 1
}

# Ensure TLS 1.2 on Windows PowerShell 5.1
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

if ($Version -eq "latest") {
    $Url = "https://github.com/$Repo/releases/latest/download/$Archive"
} else {
    $Url = "https://github.com/$Repo/releases/download/$Version/$Archive"
}

$TmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("aware-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TmpDir | Out-Null

try {
    $ZipPath = Join-Path $TmpDir $Archive
    Write-Host "Downloading Aware ($Version) from $Url..."
    Invoke-WebRequest -Uri $Url -OutFile $ZipPath -UseBasicParsing

    if (-not (Test-Path $InstallDir)) {
        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    }

    Write-Host "Extracting to $InstallDir..."
    Expand-Archive -Path $ZipPath -DestinationPath $InstallDir -Force
} finally {
    if (Test-Path $TmpDir) {
        Remove-Item -Recurse -Force $TmpDir
    }
}

$ExePath = Join-Path $InstallDir "awarec.exe"
if (-not (Test-Path $ExePath)) {
    Write-Error "Installation failed: '$ExePath' was not found after extraction."
    exit 1
}

# Add InstallDir to User PATH if not already present
$UserPath = [Environment]::GetEnvironmentVariable("Path", "User")
$NormalizedTarget = $InstallDir.TrimEnd('\')
$PathEntries = @()
if ($UserPath) {
    $PathEntries = $UserPath.Split(';') | Where-Object { $_.Trim() -ne "" }
}
$AlreadyInPath = $false
foreach ($Entry in $PathEntries) {
    if ($Entry.Trim().TrimEnd('\').Equals($NormalizedTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
        $AlreadyInPath = $true
        break
    }
}

if (-not $AlreadyInPath) {
    $NewUserPath = if ($UserPath -and $UserPath.Trim() -ne "") {
        "$($UserPath.TrimEnd(';'));$InstallDir"
    } else {
        $InstallDir
    }
    [Environment]::SetEnvironmentVariable("Path", $NewUserPath, "User")
    Write-Host "Added '$InstallDir' to your User PATH."
}

# Also update current session PATH so `awarec` works immediately
$SessionEntries = ($env:Path -split ';') | Where-Object { $_.Trim() -ne "" }
$InSession = $false
foreach ($Entry in $SessionEntries) {
    if ($Entry.Trim().TrimEnd('\').Equals($NormalizedTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
        $InSession = $true
        break
    }
}
if (-not $InSession) {
    $env:Path = "$InstallDir;$env:Path"
}

Write-Host "Verifying installation:"
& $ExePath --version

$HasGcc = Get-Command gcc -ErrorAction SilentlyContinue
$HasClang = Get-Command clang -ErrorAction SilentlyContinue
if (-not $HasGcc -and -not $HasClang) {
    Write-Host ""
    Write-Host "Note: No C compiler (gcc/clang) was found on PATH." -ForegroundColor Yellow
    Write-Host "  awarec lowers Aware to C11 and calls gcc to build native .exe binaries."
    Write-Host "  Install a lightweight Windows C compiler and add its bin folder to PATH:"
    Write-Host "    - w64devkit (lightweight, portable): https://github.com/skeeto/w64devkit/releases"
    Write-Host "    - or MSYS2 UCRT64: pacman -S mingw-w64-ucrt-x86_64-gcc"
}

Write-Host ""
Write-Host "Ready! Open a new terminal (or use this one) and run:"
Write-Host "  awarec init my_app; cd my_app; awarec run"
