# Local checks for phoenix: formatting, lints and tests (pure Cargo).
# Run from anywhere: ./scripts/check.ps1
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

function Invoke-Step([string]$Name, [scriptblock]$Command) {
    Write-Host "==> $Name" -ForegroundColor Cyan
    & $Command
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FAILED: $Name (exit $LASTEXITCODE)" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

Invoke-Step 'cargo fmt'        { cargo fmt --all -- --check }
Invoke-Step 'cargo clippy'     { cargo clippy --workspace --all-targets -- -D warnings }
Invoke-Step 'cargo test'       { cargo test --workspace }

Write-Host 'All checks passed.' -ForegroundColor Green
