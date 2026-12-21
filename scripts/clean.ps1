# Frees disk space in the phoenix repository by removing build outputs that can be rebuilt.
# Run from anywhere:
#   ./scripts/clean.ps1            (removes target/)
#   ./scripts/clean.ps1 -Dist      (also removes dist/ release packages)
#   ./scripts/clean.ps1 -WhatIf    (show what would be deleted without removing anything)
#
# Never touches crates/, docs/, scripts/, vendor/ (libmpv), git branches,
# or user data in %APPDATA%\Phoenix.
param(
    [switch]$Dist,
    [switch]$WhatIf
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

function Get-SizeGB([string]$Path) {
    if (-not (Test-Path -LiteralPath $Path)) { return 0 }
    $sum = (Get-ChildItem -LiteralPath $Path -Recurse -Force -File -ErrorAction SilentlyContinue |
        Measure-Object Length -Sum).Sum
    [math]::Round(($sum / 1GB), 2)
}

$before = Get-SizeGB $Root
Write-Host "phoenix folder: $before GB" -ForegroundColor Cyan

# 1. Cargo build output (rebuilt by the next cargo build).
$targetPath = Join-Path $Root 'target'
if (Test-Path $targetPath) {
    Write-Host "target    ($(Get-SizeGB $targetPath) GB)"
    if (-not $WhatIf) { cargo clean }
}

# 2. Optional release packaging output under dist/.
$distPath = Join-Path $Root 'dist'
if ($Dist -and (Test-Path $distPath)) {
    Write-Host "dist      ($(Get-SizeGB $distPath) GB)"
    if (-not $WhatIf) { Remove-Item -Recurse -Force $distPath }
}

if ($WhatIf) {
    Write-Host 'WhatIf: nothing was deleted.' -ForegroundColor Yellow
} else {
    Write-Host "phoenix folder now: $(Get-SizeGB $Root) GB (was $before GB)" -ForegroundColor Green
}
