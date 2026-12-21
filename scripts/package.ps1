<#
.SYNOPSIS
    Packages the native Phoenix Windows release binary and runtime dependencies.
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$NoZip,
    [switch]$Installer,
    [string]$OutDir = "dist/phoenix-win64"
)

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$RepoRoot = Split-Path -Parent $PSScriptRoot

function Resolve-RepoPath([string]$PathValue) {
    if ([System.IO.Path]::IsPathRooted($PathValue)) {
        return $PathValue
    }
    return Join-Path $RepoRoot $PathValue
}

# 1. Locate libmpv-2.dll
$LibmpvCandidates = @()
if (-not [string]::IsNullOrWhiteSpace($env:PHOENIX_LIBMPV_DIR)) {
    $LibmpvCandidates += (Join-Path $env:PHOENIX_LIBMPV_DIR 'libmpv-2.dll')
}
$LibmpvCandidates += (Join-Path $RepoRoot 'vendor\libmpv\libmpv-2.dll')

$LibmpvDll = $LibmpvCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $LibmpvDll) {
    throw "Missing libmpv-2.dll (checked: $($LibmpvCandidates -join ', ')). Run 'powershell -ExecutionPolicy Bypass -File scripts/fetch-libmpv.ps1' first or set PHOENIX_LIBMPV_DIR."
}

# 2. Build release binary (unless -SkipBuild)
$TargetDir = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_TARGET_DIR)) {
    Resolve-RepoPath $env:CARGO_TARGET_DIR
} else {
    Join-Path $RepoRoot 'target'
}

if (-not $SkipBuild) {
    Write-Host "Building phoenix-gui (release)..."
    # Strip build-machine paths (Windows username, Cargo registry path, repo root)
    # from rustc panic locations and MSVC __FILE__/__FILEW__ strings in release builds.
    $Sep = [char]0x1f
    $CargoHome = if (-not [string]::IsNullOrWhiteSpace($env:CARGO_HOME)) {
        $env:CARGO_HOME.TrimEnd('\', '/')
    } elseif (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        (Join-Path $env:USERPROFILE '.cargo').TrimEnd('\', '/')
    } else {
        $null
    }
    $UserHome = if (-not [string]::IsNullOrWhiteSpace($env:USERPROFILE)) {
        $env:USERPROFILE.TrimEnd('\', '/')
    } else {
        $null
    }
    $CleanRoot = $RepoRoot.TrimEnd('\', '/')

    $RustFlagList = New-Object System.Collections.Generic.List[string]
    if (-not [string]::IsNullOrWhiteSpace($env:CARGO_ENCODED_RUSTFLAGS)) {
        foreach ($f in ($env:CARGO_ENCODED_RUSTFLAGS -split [regex]::Escape($Sep))) {
            if ($f) { $RustFlagList.Add($f) }
        }
    } elseif (-not [string]::IsNullOrWhiteSpace($env:RUSTFLAGS)) {
        foreach ($f in ($env:RUSTFLAGS -split '\s+')) {
            if ($f) { $RustFlagList.Add($f) }
        }
    }
    if ($CargoHome) { $RustFlagList.Add("--remap-path-prefix=$CargoHome=/cargo") }
    if ($UserHome)  { $RustFlagList.Add("--remap-path-prefix=$UserHome=/user") }
    $RustFlagList.Add("--remap-path-prefix=$CleanRoot=/phoenix")
    $RustFlagList.Add("-C")
    $RustFlagList.Add("link-arg=/PDBALTPATH:phoenix.pdb")

    $ClTrimFlags = New-Object System.Collections.Generic.List[string]
    if (-not [string]::IsNullOrWhiteSpace($env:CL)) { $ClTrimFlags.Add($env:CL) }
    if ($CargoHome) { $ClTrimFlags.Add("/d1trimfile:`"$CargoHome`"") }
    if ($UserHome)  { $ClTrimFlags.Add("/d1trimfile:`"$UserHome`"") }
    $ClTrimFlags.Add("/d1trimfile:`"$CleanRoot`"")

    $PrevEncoded = $env:CARGO_ENCODED_RUSTFLAGS
    $PrevRustflags = $env:RUSTFLAGS
    $PrevCl = $env:CL
    Push-Location $RepoRoot
    try {
        $env:CARGO_ENCODED_RUSTFLAGS = ($RustFlagList -join $Sep)
        Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
        $env:CL = ($ClTrimFlags -join ' ')
        & cargo build --release -p phoenix-gui
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release -p phoenix-gui failed with exit code $LASTEXITCODE"
        }
    } finally {
        if ($null -eq $PrevEncoded) { Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue } else { $env:CARGO_ENCODED_RUSTFLAGS = $PrevEncoded }
        if ($null -eq $PrevRustflags) { Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue } else { $env:RUSTFLAGS = $PrevRustflags }
        if ($null -eq $PrevCl) { Remove-Item Env:CL -ErrorAction SilentlyContinue } else { $env:CL = $PrevCl }
        Pop-Location
    }
}

$ExeSource = Join-Path $TargetDir 'release\phoenix.exe'
if (-not (Test-Path $ExeSource)) {
    throw "Release binary not found at '$ExeSource'. Run without -SkipBuild first."
}

# 3. Assemble clean output directory
$ResolvedOutDir = Resolve-RepoPath $OutDir
if (Test-Path $ResolvedOutDir) {
    Remove-Item -Path $ResolvedOutDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $ResolvedOutDir | Out-Null

$LicensePath = Join-Path $RepoRoot 'LICENSE'
$NoticesPath = Join-Path $RepoRoot 'THIRD_PARTY_NOTICES.md'
foreach ($RequiredDoc in @($LicensePath, $NoticesPath)) {
    if (-not (Test-Path $RequiredDoc)) {
        throw "Required file not found: $RequiredDoc"
    }
}

Copy-Item -Path $ExeSource -Destination (Join-Path $ResolvedOutDir 'phoenix.exe') -Force
Copy-Item -Path $LibmpvDll -Destination (Join-Path $ResolvedOutDir 'libmpv-2.dll') -Force
Copy-Item -Path $LicensePath -Destination (Join-Path $ResolvedOutDir 'LICENSE') -Force
Copy-Item -Path $NoticesPath -Destination (Join-Path $ResolvedOutDir 'THIRD_PARTY_NOTICES.md') -Force

Write-Host ""
Write-Host "Packaged files in ${ResolvedOutDir}:"
$PackagedFiles = Get-ChildItem -Path $ResolvedOutDir -File | Sort-Object Name
foreach ($File in $PackagedFiles) {
    $Hash = (Get-FileHash -Algorithm SHA256 -Path $File.FullName).Hash.ToLowerInvariant()
    $SizeMB = [Math]::Round($File.Length / 1MB, 2)
    Write-Host ("  {0,-26} {1,10:N0} bytes ({2,5:N2} MB)  SHA256: {3}" -f $File.Name, $File.Length, $SizeMB, $Hash)
}

# 4. Create portable zip archive (unless -NoZip)
$DistRoot = Join-Path $RepoRoot 'dist'
if (-not $NoZip) {
    New-Item -ItemType Directory -Force -Path $DistRoot | Out-Null
    $ZipPath = Join-Path $DistRoot 'phoenix-win64-portable.zip'
    Compress-Archive -Path $ResolvedOutDir -DestinationPath $ZipPath -Force
    $ZipItem = Get-Item $ZipPath
    $ZipHash = (Get-FileHash -Algorithm SHA256 -Path $ZipPath).Hash.ToLowerInvariant()
    $ZipMB = [Math]::Round($ZipItem.Length / 1MB, 2)
    Write-Host ""
    Write-Host ("Portable archive: {0}" -f $ZipPath)
    Write-Host ("  {0,-26} {1,10:N0} bytes ({2,5:N2} MB)  SHA256: {3}" -f $ZipItem.Name, $ZipItem.Length, $ZipMB, $ZipHash)
}

# 5. Optionally build NSIS installer
if ($Installer) {
    $Makensis = Get-Command makensis -ErrorAction SilentlyContinue
    if (-not $Makensis) {
        throw "-Installer was specified, but 'makensis' was not found on PATH."
    }
    $NsiScript = Join-Path $PSScriptRoot 'installer.nsi'
    Write-Host ""
    Write-Host "Building NSIS installer via $NsiScript..."
    & $Makensis.Source $NsiScript
    if ($LASTEXITCODE -ne 0) {
        throw "makensis failed with exit code $LASTEXITCODE"
    }
    $SetupExe = Join-Path $DistRoot 'phoenix-win64-setup.exe'
    if (Test-Path $SetupExe) {
        $SetupItem = Get-Item $SetupExe
        $SetupHash = (Get-FileHash -Algorithm SHA256 -Path $SetupExe).Hash.ToLowerInvariant()
        $SetupMB = [Math]::Round($SetupItem.Length / 1MB, 2)
        Write-Host ("  {0,-26} {1,10:N0} bytes ({2,5:N2} MB)  SHA256: {3}" -f $SetupItem.Name, $SetupItem.Length, $SetupMB, $SetupHash)
    }
}
