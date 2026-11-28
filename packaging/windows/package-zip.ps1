# Package built ScannerCraft Windows binaries into a portable .zip archive.
# Usage:
#   pwsh -File packaging/windows/package-zip.ps1 [-BinPath target\release\ScannerCraft.exe] [-OutZip ...]

param(
    [string]$BinPath = "",
    [string]$OutZip = ""
)

$ErrorActionPreference = "Stop"

$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..\..")).Path
if ([string]::IsNullOrWhiteSpace($BinPath)) {
    $BinPath = Join-Path $RootDir "target\release\ScannerCraft.exe"
}
if (-not (Test-Path -LiteralPath $BinPath -PathType Leaf)) {
    throw "Binary not found at $BinPath"
}

$CargoToml = Get-Content -LiteralPath (Join-Path $RootDir "Cargo.toml")
$VersionMatch = $CargoToml | Select-String -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
$Version = if ($VersionMatch) { $VersionMatch.Matches[0].Groups[1].Value } else { "0.1.0" }

$Arch = if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq [System.Runtime.InteropServices.Architecture]::Arm64) {
    "arm64"
} else {
    "x86_64"
}

$BundleName = "ScannerCraft-$Version-windows-$Arch"
$StageRoot = Join-Path $RootDir "target\windows"
$StageDir = Join-Path $StageRoot $BundleName
if ([string]::IsNullOrWhiteSpace($OutZip)) {
    $OutZip = Join-Path $StageRoot "$BundleName.zip"
}

if (Test-Path -LiteralPath $StageDir) {
    Remove-Item -LiteralPath $StageDir -Recurse -Force
}
if (Test-Path -LiteralPath $OutZip) {
    Remove-Item -LiteralPath $OutZip -Force
}
New-Item -ItemType Directory -Path $StageDir -Force | Out-Null

$BinDir = Split-Path -Parent (Resolve-Path -LiteralPath $BinPath).Path

# Main GUI binary
Copy-Item -LiteralPath $BinPath -Destination (Join-Path $StageDir "ScannerCraft.exe")

# Companion CLI and camera RAW decoder binaries (if built alongside ScannerCraft)
foreach ($Extra in @("scannercraft-cli.exe", "scannercraft-raw-decoder.exe")) {
    $ExtraPath = Join-Path $BinDir $Extra
    if (Test-Path -LiteralPath $ExtraPath -PathType Leaf) {
        Copy-Item -LiteralPath $ExtraPath -Destination (Join-Path $StageDir $Extra)
    }
}

# Runtime resources (ScannerCraft searches <exe_dir>\profiles.filmdb, slides.filmdb, and decoders\)
foreach ($File in @("profiles.filmdb", "slides.filmdb", "THIRD-PARTY-NOTICES.md", "LICENSE-MIT", "LICENSE-APACHE")) {
    $Src = Join-Path $RootDir $File
    if (Test-Path -LiteralPath $Src -PathType Leaf) {
        Copy-Item -LiteralPath $Src -Destination (Join-Path $StageDir $File)
    }
}
$DecodersDir = Join-Path $RootDir "decoders"
if (Test-Path -LiteralPath $DecodersDir -PathType Container) {
    Copy-Item -LiteralPath $DecodersDir -Destination (Join-Path $StageDir "decoders") -Recurse
}

$ReadmeText = @"
ScannerCraft for Windows (Portable Build)
=========================================

1. Running ScannerCraft:
   Extract this archive anywhere and double-click ScannerCraft.exe.

   Keep profiles.filmdb, slides.filmdb, decoders\, and
   scannercraft-raw-decoder.exe in the same folder as ScannerCraft.exe so film
   profiles and camera RAW decoding work out of the box. Pass --debug to open
   the in-app diagnostic log.

   The command-line tool is also included:
     .\scannercraft-cli.exe --help

2. Scanner driver (Epson GT-X980 / Perfection V800 / V850):
   ScannerCraft uses Epson's standard installed Windows still-image driver
   (usbscan.sys) — no driver replacement (such as Zadig / WinUSB) is needed.
   Close Epson Scan or any other scanning software before scanning: only one
   program can talk to the scanner at a time.

3. License:
   ScannerCraft is dual-licensed under MIT OR Apache-2.0 (see LICENSE-MIT and
   LICENSE-APACHE). Third-party notices and the standalone camera RAW decoder
   (LGPL-2.1-only) are documented in THIRD-PARTY-NOTICES.md.
"@
Set-Content -LiteralPath (Join-Path $StageDir "README-Windows.txt") -Value $ReadmeText -Encoding UTF8

$OutDir = Split-Path -Parent $OutZip
if (-not (Test-Path -LiteralPath $OutDir)) {
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
}
Compress-Archive -Path $StageDir -DestinationPath $OutZip -CompressionLevel Optimal

$SizeMb = [math]::Round((Get-Item -LiteralPath $OutZip).Length / 1MB, 2)
Write-Host "Created $OutZip ($SizeMb MB)"
Write-Host "Staged folder: $StageDir"
