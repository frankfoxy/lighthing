param(
    [Parameter(Mandatory = $true)]
    [string]$Version,
    [string]$Tag = "",
    [string]$BinDir = "target\release",
    [string]$OutDir = "dist",
    [string]$IsccPath = ""
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($Tag)) {
    $Tag = "v$($Version.TrimStart('v', 'V'))"
}

$repoRoot = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$issPath = Join-Path $PSScriptRoot "lighthing.iss"
if (-not (Test-Path $issPath)) {
    throw "Inno Setup script not found: $issPath"
}

$resolvedBinDir = if ([System.IO.Path]::IsPathRooted($BinDir)) {
    [System.IO.Path]::GetFullPath($BinDir)
} else {
    [System.IO.Path]::GetFullPath((Join-Path $repoRoot $BinDir))
}

$guiExe = Join-Path $resolvedBinDir "lighthing-gui.exe"
$cliExe = Join-Path $resolvedBinDir "lighthing-cli.exe"
if (-not (Test-Path $guiExe)) {
    throw "Missing required binary: $guiExe"
}
if (-not (Test-Path $cliExe)) {
    throw "Missing required binary: $cliExe"
}

$resolvedOutDir = if ([System.IO.Path]::IsPathRooted($OutDir)) {
    [System.IO.Path]::GetFullPath($OutDir)
} else {
    [System.IO.Path]::GetFullPath((Join-Path $repoRoot $OutDir))
}
New-Item -ItemType Directory -Force -Path $resolvedOutDir | Out-Null

$iscc = $null
if (-not [string]::IsNullOrWhiteSpace($IsccPath)) {
    if (-not (Test-Path $IsccPath)) {
        throw "Specified ISCC.exe not found: $IsccPath"
    }
    $iscc = $IsccPath
} else {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) {
        $iscc = $cmd.Source
    }
}

if (-not $iscc) {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA "Programs\Inno Setup 6\ISCC.exe"),
        "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
        "C:\Program Files\Inno Setup 6\ISCC.exe"
    )
    foreach ($cand in $candidates) {
        if ($cand -and (Test-Path $cand)) {
            $iscc = $cand
            break
        }
    }
}

if (-not $iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install Inno Setup 6 or pass -IsccPath."
}

Write-Host "Using ISCC: $iscc"
Write-Host "Building installer for Lighthing $Tag ($Version)..."
Write-Host "  SourceBinDir = $resolvedBinDir"
Write-Host "  OutputDir    = $resolvedOutDir"

& $iscc `
    "/DMyAppVersion=$Version" `
    "/DMyAppTag=$Tag" `
    "/DSourceBinDir=$resolvedBinDir" `
    "/DOutputDir=$resolvedOutDir" `
    $issPath

if ($LASTEXITCODE -ne 0) {
    throw "ISCC.exe exited with code $LASTEXITCODE"
}

$expectedExe = Join-Path $resolvedOutDir "lighthing-$Tag-windows-x64-setup.exe"
if (-not (Test-Path $expectedExe)) {
    throw "Installer compilation finished but output file is missing: $expectedExe"
}

$info = Get-Item $expectedExe
Write-Host ("Installer created: {0} ({1:N0} bytes / {2:N2} MiB)" -f $info.FullName, $info.Length, ($info.Length / 1MB))
