<#
.SYNOPSIS
Reproducibly builds and packages SpeedIA Router Windows x64 MVP release artifacts.

.DESCRIPTION
Generates the following artifacts in dist/release (gitignored):
  - SpeedIA-Router-<version>-windows-x64-setup.exe     (NSIS per-user installer, es/en selector)
  - SpeedIA-Router-<version>-windows-x64.msi           (WiX per-user MSI installer)
  - SpeedIA-Router-<version>-windows-x64-portable.zip  (Full portable bundle with portable.flag)
  - SpeedIA-Router-<version>-windows-x64-cli.zip       (Lightweight Equipo 2 CLI bundle)
  - SHA256SUMS.txt                                     (LF line endings, immediately verified)
#>

[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [string]$OutDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "dist\release"
}

function Assert-LastExitCode {
    param([string]$StepName)
    if ($LASTEXITCODE -ne 0) {
        throw "Step '$StepName' failed with exit code $LASTEXITCODE."
    }
}

function Find-Python {
    foreach ($candidate in @("python", "python3", "py")) {
        $cmd = Get-Command $candidate -ErrorAction SilentlyContinue
        if ($cmd) {
            if ($candidate -eq "py") {
                return @("py", "-3")
            }
            return @($cmd.Source)
        }
    }
    throw "Python 3 is required to verify THIRD_PARTY_LICENSES.txt."
}

function Find-MakeNsis {
    $fromPath = Get-Command "makensis.exe" -ErrorAction SilentlyContinue
    if ($fromPath) { return $fromPath.Source }

    $candidates = @()
    if ($env:LOCALAPPDATA) {
        $tauriRoot = Join-Path $env:LOCALAPPDATA "tauri"
        if (Test-Path $tauriRoot) {
            $candidates += Get-ChildItem -Path $tauriRoot -Directory -Filter "NSIS*" -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending |
                ForEach-Object { Join-Path $_.FullName "makensis.exe" }
        }
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += Join-Path ${env:ProgramFiles(x86)} "NSIS\makensis.exe"
    }
    if ($env:ProgramFiles) {
        $candidates += Join-Path $env:ProgramFiles "NSIS\makensis.exe"
    }
    $candidates += "C:\ProgramData\chocolatey\bin\makensis.exe"

    foreach ($p in $candidates) {
        if ($p -and (Test-Path $p)) {
            return (Resolve-Path $p).Path
        }
    }
    throw "makensis.exe (NSIS 3) not found. Install NSIS or ensure it is on PATH."
}

function Find-WixBinDir {
    $candleCmd = Get-Command "candle.exe" -ErrorAction SilentlyContinue
    $lightCmd = Get-Command "light.exe" -ErrorAction SilentlyContinue
    if ($candleCmd -and $lightCmd) {
        return (Split-Path -Parent $candleCmd.Source)
    }

    $candidates = @()
    if ($env:WIX) {
        $candidates += Join-Path $env:WIX "bin"
    }
    if ($env:LOCALAPPDATA) {
        $tauriRoot = Join-Path $env:LOCALAPPDATA "tauri"
        if (Test-Path $tauriRoot) {
            $candidates += Get-ChildItem -Path $tauriRoot -Directory -Filter "WixTools*" -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending |
                ForEach-Object { $_.FullName }
        }
    }
    if (${env:ProgramFiles(x86)}) {
        $candidates += Get-ChildItem -Path ${env:ProgramFiles(x86)} -Directory -Filter "WiX Toolset*" -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName "bin" }
    }
    if ($env:ProgramFiles) {
        $candidates += Get-ChildItem -Path $env:ProgramFiles -Directory -Filter "WiX Toolset*" -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending |
            ForEach-Object { Join-Path $_.FullName "bin" }
    }

    foreach ($dir in $candidates) {
        if ($dir -and (Test-Path (Join-Path $dir "candle.exe")) -and (Test-Path (Join-Path $dir "light.exe"))) {
            return (Resolve-Path $dir).Path
        }
    }
    throw "WiX Toolset v3 (candle.exe + light.exe) not found. Install WiX v3 or add it to PATH."
}

function Get-SyncedVersion {
    $cargoToml = Get-Content -Path (Join-Path $RepoRoot "Cargo.toml") -Raw
    $cargoMatch = [regex]::Match($cargoToml, '(?ms)\[workspace\.package\].*?^\s*version\s*=\s*"([^"]+)"')
    if (-not $cargoMatch.Success) {
        throw "Could not read [workspace.package] version from Cargo.toml."
    }
    $cargoVer = $cargoMatch.Groups[1].Value

    $tauriConf = Get-Content -Path (Join-Path $RepoRoot "src-tauri\tauri.conf.json") -Raw | ConvertFrom-Json
    $uiPkg = Get-Content -Path (Join-Path $RepoRoot "ui\package.json") -Raw | ConvertFrom-Json

    if ($cargoVer -ne $tauriConf.version -or $cargoVer -ne $uiPkg.version) {
        throw "Version mismatch: Cargo.toml=$cargoVer, tauri.conf.json=$($tauriConf.version), ui/package.json=$($uiPkg.version)"
    }
    if ($cargoVer -notmatch '^\d+\.\d+\.\d+$') {
        throw "Unsupported version format '$cargoVer' (expected MAJOR.MINOR.PATCH)."
    }
    return $cargoVer
}

function New-ZipFromDirectory {
    param(
        [string]$SourceDir,
        [string]$DestinationZip
    )
    Add-Type -AssemblyName System.IO.Compression
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    if (Test-Path $DestinationZip) {
        Remove-Item -Force $DestinationZip
    }
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $SourceDir,
        $DestinationZip,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $false
    )
}

function Assert-ZipContains {
    param(
        [string]$ZipPath,
        [string[]]$RequiredEntries
    )
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [System.IO.Compression.ZipFile]::OpenRead($ZipPath)
    try {
        $names = @($archive.Entries | ForEach-Object { $_.FullName -replace '\\', '/' })
        foreach ($req in $RequiredEntries) {
            if ($names -notcontains $req) {
                throw "Archive '$ZipPath' is missing required entry '$req'. Found: $($names -join ', ')"
            }
        }
    } finally {
        $archive.Dispose()
    }
}

$Version = Get-SyncedVersion
Write-Host "==> Packaging SpeedIA Router v$Version (Windows x64)"

$LicenseFile = Join-Path $RepoRoot "LICENSE"
$ThirdPartyFile = Join-Path $RepoRoot "THIRD_PARTY_LICENSES.txt"
$IconFile = Join-Path $RepoRoot "src-tauri\icons\icon.ico"
$NsisScript = Join-Path $RepoRoot "scripts\installers\windows.nsi"
$WixSource = Join-Path $RepoRoot "scripts\installers\windows.wxs"

foreach ($requiredPath in @($LicenseFile, $ThirdPartyFile, $IconFile, $NsisScript, $WixSource)) {
    if (-not (Test-Path $requiredPath)) {
        throw "Required packaging input missing: $requiredPath"
    }
}

Write-Host "==> Verifying THIRD_PARTY_LICENSES.txt sync with Cargo.lock and ui/package-lock.json"
$py = @(Find-Python)
$pyArgs = @()
if ($py.Count -gt 1) {
    $pyArgs += $py[1..($py.Count - 1)]
}
$pyArgs += @(
    (Join-Path $RepoRoot "scripts\generate-third-party-licenses.py"),
    "--check"
)
& $py[0] @pyArgs
Assert-LastExitCode "verify THIRD_PARTY_LICENSES.txt"

$MakeNsis = Find-MakeNsis
$WixBinDir = Find-WixBinDir
$CandleExe = Join-Path $WixBinDir "candle.exe"
$LightExe = Join-Path $WixBinDir "light.exe"
Write-Host "    NSIS: $MakeNsis"
Write-Host "    WiX : $WixBinDir"

if (-not $SkipBuild) {
    Write-Host "==> Building embedded Web UI (ui/dist)"
    Push-Location (Join-Path $RepoRoot "ui")
    try {
        if (-not (Test-Path "node_modules") -or $env:CI -eq "true") {
            npm ci
            Assert-LastExitCode "npm ci"
        }
        npm run build
        Assert-LastExitCode "npm run build"
    } finally {
        Pop-Location
    }

    Write-Host "==> Building Rust release binaries (--locked)"
    Push-Location $RepoRoot
    try {
        cargo build --release --locked -p speedia-router -p speedia-router-app
        Assert-LastExitCode "cargo build --release --locked"
    } finally {
        Pop-Location
    }
}

$AppBin = Join-Path $RepoRoot "target\release\speedia-router-app.exe"
$DaemonBin = Join-Path $RepoRoot "target\release\speedia-router.exe"
foreach ($bin in @($AppBin, $DaemonBin)) {
    if (-not (Test-Path $bin)) {
        throw "Release binary not found: $bin"
    }
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$OutDir = (Resolve-Path $OutDir).Path

$SetupExeName = "SpeedIA-Router-$Version-windows-x64-setup.exe"
$MsiName = "SpeedIA-Router-$Version-windows-x64.msi"
$PortableZipName = "SpeedIA-Router-$Version-windows-x64-portable.zip"
$CliZipName = "SpeedIA-Router-$Version-windows-x64-cli.zip"

$SetupExePath = Join-Path $OutDir $SetupExeName
$MsiPath = Join-Path $OutDir $MsiName
$PortableZipPath = Join-Path $OutDir $PortableZipName
$CliZipPath = Join-Path $OutDir $CliZipName

$StageRoot = Join-Path $RepoRoot "dist\_staging_win"
if (Test-Path $StageRoot) {
    Remove-Item -Recurse -Force $StageRoot
}
New-Item -ItemType Directory -Force -Path $StageRoot | Out-Null

try {
    # 1. NSIS per-user installer (es/en selector, no admin required)
    Write-Host "==> Building NSIS setup installer: $SetupExeName"
    & $MakeNsis `
        "/NOCD" `
        "/DVERSION=$Version" `
        "/DAPP_BIN=$AppBin" `
        "/DDAEMON_BIN=$DaemonBin" `
        "/DLICENSE_FILE=$LicenseFile" `
        "/DTHIRD_PARTY_FILE=$ThirdPartyFile" `
        "/DICON_FILE=$IconFile" `
        "/DOUTFILE=$SetupExePath" `
        $NsisScript
    Assert-LastExitCode "makensis"

    # 2. WiX per-user MSI installer
    Write-Host "==> Building WiX MSI installer: $MsiName"
    $WixObj = Join-Path $StageRoot "windows.wixobj"
    & $CandleExe `
        "-nologo" `
        "-arch" "x64" `
        "-dVersion=$Version" `
        "-dAppBin=$AppBin" `
        "-dDaemonBin=$DaemonBin" `
        "-dLicenseFile=$LicenseFile" `
        "-dThirdPartyFile=$ThirdPartyFile" `
        "-dIconFile=$IconFile" `
        "-out" $WixObj `
        $WixSource
    Assert-LastExitCode "WiX candle.exe"

    & $LightExe `
        "-nologo" `
        "-spdb" `
        "-out" $MsiPath `
        $WixObj
    Assert-LastExitCode "WiX light.exe"

    # 3. Portable ZIP (speedia-router-app.exe + speedia-router.exe + portable.flag + licenses)
    Write-Host "==> Building portable ZIP: $PortableZipName"
    $PortableStage = Join-Path $StageRoot "portable"
    New-Item -ItemType Directory -Force -Path $PortableStage | Out-Null
    Copy-Item -Path $AppBin -Destination (Join-Path $PortableStage "speedia-router-app.exe")
    Copy-Item -Path $DaemonBin -Destination (Join-Path $PortableStage "speedia-router.exe")
    Copy-Item -Path $LicenseFile -Destination (Join-Path $PortableStage "LICENSE")
    Copy-Item -Path $ThirdPartyFile -Destination (Join-Path $PortableStage "THIRD_PARTY_LICENSES.txt")
    # Create UTF-8 (no BOM) portable.flag marker
    [System.IO.File]::WriteAllText(
        (Join-Path $PortableStage "portable.flag"),
        "portable`n",
        (New-Object System.Text.UTF8Encoding($false))
    )
    New-ZipFromDirectory -SourceDir $PortableStage -DestinationZip $PortableZipPath
    Assert-ZipContains -ZipPath $PortableZipPath -RequiredEntries @(
        "speedia-router-app.exe",
        "speedia-router.exe",
        "portable.flag",
        "LICENSE",
        "THIRD_PARTY_LICENSES.txt"
    )

    # 4. Lightweight Equipo 2 CLI ZIP (speedia-router.exe + licenses)
    Write-Host "==> Building lightweight CLI ZIP: $CliZipName"
    $CliStage = Join-Path $StageRoot "cli"
    New-Item -ItemType Directory -Force -Path $CliStage | Out-Null
    Copy-Item -Path $DaemonBin -Destination (Join-Path $CliStage "speedia-router.exe")
    Copy-Item -Path $LicenseFile -Destination (Join-Path $CliStage "LICENSE")
    Copy-Item -Path $ThirdPartyFile -Destination (Join-Path $CliStage "THIRD_PARTY_LICENSES.txt")
    New-ZipFromDirectory -SourceDir $CliStage -DestinationZip $CliZipPath
    Assert-ZipContains -ZipPath $CliZipPath -RequiredEntries @(
        "speedia-router.exe",
        "LICENSE",
        "THIRD_PARTY_LICENSES.txt"
    )

    # 5. Generate LF SHA256SUMS.txt and verify immediately
    Write-Host "==> Generating and verifying SHA256SUMS.txt (LF)"
    $Artifacts = @(
        $CliZipName,
        $PortableZipName,
        $SetupExeName,
        $MsiName
    ) | Sort-Object

    $HashLines = New-Object System.Collections.Generic.List[string]
    foreach ($name in $Artifacts) {
        $full = Join-Path $OutDir $name
        if (-not (Test-Path $full)) {
            throw "Expected artifact missing: $full"
        }
        $digest = (Get-FileHash -Algorithm SHA256 -Path $full).Hash.ToLowerInvariant()
        $HashLines.Add("$digest  $name")
    }

    $SumsPath = Join-Path $OutDir "SHA256SUMS.txt"
    $SumsText = ($HashLines -join "`n") + "`n"
    [System.IO.File]::WriteAllText($SumsPath, $SumsText, (New-Object System.Text.UTF8Encoding($false)))

    # Immediate read-back verification (hash + strict LF check)
    $rawBytes = [System.IO.File]::ReadAllBytes($SumsPath)
    if ($rawBytes -contains 13) {
        throw "SHA256SUMS.txt contains CR (CRLF) bytes; expected strict LF line endings."
    }
    $parsedLines = @(([System.Text.Encoding]::UTF8.GetString($rawBytes)).TrimEnd("`n").Split("`n"))
    if ($parsedLines.Count -ne @($Artifacts).Count) {
        throw "SHA256SUMS.txt line count mismatch."
    }
    foreach ($line in $parsedLines) {
        if ($line -notmatch '^([0-9a-f]{64})  (.+)$') {
            throw "Malformed line in SHA256SUMS.txt: $line"
        }
        $expectedHash = $Matches[1]
        $fileName = $Matches[2]
        $actualHash = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $OutDir $fileName)).Hash.ToLowerInvariant()
        if ($actualHash -ne $expectedHash) {
            throw "SHA-256 verification failed for $fileName (expected $expectedHash, got $actualHash)"
        }
        $sizeMB = [math]::Round((Get-Item (Join-Path $OutDir $fileName)).Length / 1MB, 2)
        Write-Host ("    OK  {0}  {1} ({2:N2} MB)" -f $actualHash, $fileName, $sizeMB)
    }

    Write-Host "==> Windows packaging complete: $OutDir"
} finally {
    if (Test-Path $StageRoot) {
        Remove-Item -Recurse -Force $StageRoot
    }
}
