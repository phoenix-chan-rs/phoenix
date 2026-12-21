# Downloads the libmpv development package (libmpv-2.dll, import lib, headers) used by
# crates/media-engine into vendor/libmpv/. The folder is gitignored: the binary is never committed.
#
# Source: shinchiro/mpv-winbuild-cmake GitHub releases (official release page only).
# The pinned release tag, asset name, and SHA-256 digest are verified before extraction.
# To update: change the three values below to a newer release's tag, asset name, and digest
# (GitHub shows the digest on the release page and in the API's asset `digest` field).

$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'

$Tag    = '20261210'
$Asset  = 'mpv-dev-x86_64-20261210-git-afd386480c.7z'
$Sha256 = '9f7cb0c52e4e1297aa5ab2e33fe59273b81646a8d93b9361042d8d4c875d3af5'

$Root   = Split-Path -Parent $PSScriptRoot
$Vendor = Join-Path $Root 'vendor\libmpv'
$Url    = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/$Tag/$Asset"
$Stamp  = Join-Path $Vendor '.release'

if ((Test-Path $Stamp) -and ((Get-Content $Stamp -Raw).Trim() -eq "$Tag $Sha256") -and (Test-Path (Join-Path $Vendor 'libmpv-2.dll'))) {
    Write-Host "libmpv $Tag already present in $Vendor"
    exit 0
}

New-Item -ItemType Directory -Force $Vendor | Out-Null
$Archive = Join-Path $env:TEMP $Asset

Write-Host "Downloading $Url"
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
Invoke-WebRequest -Uri $Url -OutFile $Archive -UseBasicParsing

$Actual = (Get-FileHash -Algorithm SHA256 $Archive).Hash.ToLowerInvariant()
if ($Actual -ne $Sha256) {
    Remove-Item $Archive -Force
    throw "SHA-256 mismatch for ${Asset}: expected $Sha256, got $Actual"
}
Write-Host "SHA-256 verified: $Actual"

# Windows' bundled bsdtar (System32\tar.exe) reads .7z archives.
$Tar = Join-Path $env:SystemRoot 'System32\tar.exe'
& $Tar -xf $Archive -C $Vendor
if ($LASTEXITCODE -ne 0) { throw "Extracting $Asset failed (exit $LASTEXITCODE)" }
Remove-Item $Archive -Force

Set-Content -Path $Stamp -Value "$Tag $Sha256" -Encoding ascii
Write-Host "libmpv $Tag extracted to $Vendor"
Get-ChildItem $Vendor -Recurse -File | Select-Object -First 20 | ForEach-Object { Write-Host "  $($_.FullName.Substring($Vendor.Length + 1))" }
