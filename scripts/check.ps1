$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

$ranAny = $false

# 1. Rust backend checks (when src-tauri/Cargo.toml exists)
$cargoToml = Join-Path $root "src-tauri\Cargo.toml"
if (Test-Path $cargoToml) {
    $ranAny = $true
    Write-Host "=== Rust: cargo test ===" -ForegroundColor Cyan
    & cargo test --manifest-path $cargoToml
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo test failed with exit code $LASTEXITCODE"
        exit $LASTEXITCODE
    }

    Write-Host "=== Rust: cargo clippy ===" -ForegroundColor Cyan
    & cargo clippy --manifest-path $cargoToml --all-targets -- -D warnings
    if ($LASTEXITCODE -ne 0) {
        Write-Error "cargo clippy failed with exit code $LASTEXITCODE"
        exit $LASTEXITCODE
    }
}

# 2. Frontend checks (when package.json exists)
$pkgJson = Join-Path $root "package.json"
if (Test-Path $pkgJson) {
    $ranAny = $true
    $pkg = Get-Content $pkgJson -Raw | ConvertFrom-Json
    $scripts = $pkg.scripts

    if (-not (Test-Path (Join-Path $root "node_modules"))) {
        Write-Host "=== Frontend: pnpm install --frozen-lockfile ===" -ForegroundColor Cyan
        & pnpm install --frozen-lockfile
        if ($LASTEXITCODE -ne 0) {
            & pnpm install
            if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        }
    }

    if ($scripts -and $scripts.PSObject.Properties["typecheck"]) {
        Write-Host "=== Frontend: pnpm typecheck ===" -ForegroundColor Cyan
        & pnpm run typecheck
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    if ($scripts -and $scripts.PSObject.Properties["test"]) {
        Write-Host "=== Frontend: pnpm test ===" -ForegroundColor Cyan
        & pnpm run test
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }

    if ($scripts -and $scripts.PSObject.Properties["build"]) {
        Write-Host "=== Frontend: pnpm build ===" -ForegroundColor Cyan
        & pnpm run build
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    }
}

if (-not $ranAny) {
    Write-Host "No Rust or Frontend project manifest found yet; skipping build/test checks." -ForegroundColor Yellow
}

Write-Host "All checks passed." -ForegroundColor Green
exit 0
