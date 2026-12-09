<#
.SYNOPSIS
    Install ICOPY for Windows (Desktop App + System Tray + Shortcuts + Firewall).
.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\install-windows.ps1
#>
param(
    [string]$SourceExe = "",
    [switch]$AutoStart
)

$ErrorActionPreference = "Stop"

if (-not $SourceExe) {
    $candidates = @(
        (Join-Path $PSScriptRoot "ICOPY-windows-x64.exe"),
        (Join-Path $PSScriptRoot "icopy.exe"),
        (Join-Path (Split-Path $PSScriptRoot -Parent) "dist\ICOPY-windows-x64.exe"),
        "C:\ICOPY\icopy.exe"
    )
    foreach ($c in $candidates) {
        if (Test-Path $c) { $SourceExe = $c; break }
    }
}

if (-not $SourceExe -or -not (Test-Path $SourceExe)) {
    throw "Could not find ICOPY-windows-x64.exe or icopy.exe."
}

$installDir = Join-Path $env:LOCALAPPDATA "ICOPY"
$targetExe  = Join-Path $installDir "icopy.exe"

Write-Host "==> Installing ICOPY into $installDir ..." -ForegroundColor Cyan
Get-Process icopy -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

New-Item -ItemType Directory -Force -Path $installDir | Out-Null
Copy-Item -Force $SourceExe $targetExe

$ws = New-Object -ComObject WScript.Shell

# Shortcut Desktop
$desktopLnk = Join-Path ([Environment]::GetFolderPath("Desktop")) "ICOPY.lnk"
$s = $ws.CreateShortcut($desktopLnk)
$s.TargetPath = $targetExe
$s.WorkingDirectory = $installDir
$s.IconLocation = "$targetExe,0"
$s.WindowStyle = 7
$s.Description = "ICOPY — Drop anything. Sync everywhere."
$s.Save()

# Shortcut Start Menu
$startMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$startLnk = Join-Path $startMenuDir "ICOPY.lnk"
$s2 = $ws.CreateShortcut($startLnk)
$s2.TargetPath = $targetExe
$s2.WorkingDirectory = $installDir
$s2.IconLocation = "$targetExe,0"
$s2.WindowStyle = 7
$s2.Description = "ICOPY — Drop anything. Sync everywhere."
$s2.Save()

# Auto-start with Windows (if -AutoStart is passed)
if ($AutoStart) {
    $startupDir = [Environment]::GetFolderPath("Startup")
    $startupLnk = Join-Path $startupDir "ICOPY.lnk"
    $s3 = $ws.CreateShortcut($startupLnk)
    $s3.TargetPath = $targetExe
    $s3.Arguments = "ui --no-open"
    $s3.WorkingDirectory = $installDir
    $s3.IconLocation = "$targetExe,0"
    $s3.WindowStyle = 7
    $s3.Save()
    Write-Host "==> Enabled auto-start with Windows." -ForegroundColor Green
}

# Open Windows Firewall if running as Administrator
$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if ($isAdmin) {
    netsh advfirewall firewall delete rule name="ICOPY_LAN" 2>$null | Out-Null
    netsh advfirewall firewall add rule name="ICOPY_LAN" dir=in action=allow protocol=TCP localport=43727,43729 | Out-Null
    Write-Host "==> Opened Windows Firewall LAN ports 43727 & 43729." -ForegroundColor Green
} else {
    Write-Host "==> Note: When Windows Firewall prompts on first launch, click Allow (Private network)." -ForegroundColor Yellow
}

Write-Host "==> Launching ICOPY..." -ForegroundColor Green
Start-Process -FilePath $targetExe -WindowStyle Hidden
Write-Host "Done! You can launch ICOPY from the Desktop or Start Menu." -ForegroundColor Cyan
