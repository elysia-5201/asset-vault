<#
.SYNOPSIS
  One-command verification, release build, portable packaging, and optional local hot-deploy for AssetVault (Tauri 2 + Rust).
.EXAMPLE
  pwsh -File scripts/release-tauri.ps1 -Zip
  pwsh -File scripts/release-tauri.ps1 -DeployLocal -Zip
#>
[CmdletBinding()]
param(
  [switch]$SkipTests,
  [switch]$DeployLocal,
  [switch]$Zip,
  [string]$LocalDistDir = "D:\CODE\asset\asset-vault\dist-tauri",
  [string]$LocalExtDir = "D:\CODE\asset\asset-vault\AssetVault-BOOTH-Chrome-Edge"
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $RepoRoot

if (Test-Path "$env:USERPROFILE\.cargo\bin") {
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

$CargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
$Version = if ($CargoToml -match 'version\s*=\s*"([^"]+)"') { $Matches[1] } else { "0.8.0" }
Write-Host "=== AssetVault v$Version Tauri Release Pipeline ===" -ForegroundColor Cyan

Write-Host "[1/5] TypeScript typecheck..." -ForegroundColor Yellow
npm run typecheck
if ($LASTEXITCODE -ne 0) { throw "npm run typecheck failed" }

if (-not $SkipTests) {
  Write-Host "[2/5] Frontend & i18n guard tests + Cargo workspace tests..." -ForegroundColor Yellow
  npx tsx --test `
    test/i18n-guard.test.ts `
    test/ui-state.test.ts `
    test/web/cleanup-view.test.ts `
    test/web/import-history.test.ts `
    test/web/loadout-view.test.ts `
    test/web/precheck-view.test.ts `
    test/web/run-display.test.ts `
    test/web/unity-install-view.test.ts `
    test/web/workbench-focus.test.ts
  if ($LASTEXITCODE -ne 0) { throw "Node test suite failed" }

  cargo test --workspace
  if ($LASTEXITCODE -ne 0) { throw "cargo test --workspace failed" }
} else {
  Write-Host "[2/5] Skipping tests (-SkipTests)" -ForegroundColor DarkYellow
}

Write-Host "[3/5] Building web frontend bundle..." -ForegroundColor Yellow
npm run build:web
if ($LASTEXITCODE -ne 0) { throw "npm run build:web failed" }

Write-Host "[4/5] Building Rust Tauri desktop release binary..." -ForegroundColor Yellow
cargo build --release -p asset-vault-desktop
if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed" }

$StageRoot = Join-Path $RepoRoot "dist-release"
$StageDir = Join-Path $StageRoot "AssetVault-v$Version-win-x64"
if (Test-Path $StageDir) { Remove-Item -Recurse -Force $StageDir }
New-Item -ItemType Directory -Path $StageDir | Out-Null
New-Item -ItemType Directory -Path (Join-Path $StageDir "web-dist") | Out-Null
New-Item -ItemType Directory -Path (Join-Path $StageDir "AssetVault-BOOTH-Chrome-Edge") | Out-Null

Write-Host "[5/5] Staging portable package at $StageDir..." -ForegroundColor Yellow
Copy-Item (Join-Path $RepoRoot "target\release\asset-vault-desktop.exe") (Join-Path $StageDir "AssetVault.exe") -Force
robocopy (Join-Path $RepoRoot "apps\web\dist") (Join-Path $StageDir "web-dist") /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null
if ($LASTEXITCODE -ge 8) { throw "robocopy web-dist failed ($LASTEXITCODE)" }
robocopy (Join-Path $RepoRoot "apps\booth-extension") (Join-Path $StageDir "AssetVault-BOOTH-Chrome-Edge") /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null
if ($LASTEXITCODE -ge 8) { throw "robocopy booth-extension failed ($LASTEXITCODE)" }
foreach ($doc in @("README.md", "README.en.md", "README.ja.md")) {
  $srcDoc = Join-Path $RepoRoot $doc
  if (Test-Path $srcDoc) { Copy-Item $srcDoc $StageDir -Force }
}

if ($Zip) {
  $ZipPath = Join-Path $StageRoot "AssetVault-v$Version-win-x64.zip"
  if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
  Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal
  $ZipSizeMB = [Math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
  Write-Host "Created archive: $ZipPath ($ZipSizeMB MB)" -ForegroundColor Green
}

if ($DeployLocal) {
  Write-Host "Hot-deploying to $LocalDistDir and $LocalExtDir..." -ForegroundColor Cyan
  robocopy (Join-Path $RepoRoot "apps\web\dist") (Join-Path $LocalDistDir "web-dist") /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null
  if ($LASTEXITCODE -ge 8) { throw "robocopy local web-dist failed ($LASTEXITCODE)" }
  robocopy (Join-Path $RepoRoot "apps\booth-extension") $LocalExtDir /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null
  if ($LASTEXITCODE -ge 8) { throw "robocopy local extension failed ($LASTEXITCODE)" }

  $TargetExe = Join-Path $LocalDistDir "AssetVault.exe"
  $Procs = Get-CimInstance Win32_Process -Filter "Name='AssetVault.exe'" | Where-Object { $_.ExecutablePath -eq $TargetExe }
  foreach ($p in $Procs) {
    Stop-Process -Id $p.ProcessId -Force -ErrorAction SilentlyContinue
  }
  Start-Sleep -Milliseconds 700
  Copy-Item (Join-Path $RepoRoot "target\release\asset-vault-desktop.exe") $TargetExe -Force
  $Res = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine = "`"$TargetExe`""
    CurrentDirectory = $LocalDistDir
  }
  Start-Sleep -Seconds 2
  $Health = Invoke-RestMethod http://127.0.0.1:7317/api/health
  Write-Host ("LOCAL_DEPLOY_OK PID=" + $Res.ProcessId + " ok=" + $Health.ok) -ForegroundColor Green
}

Write-Host "=== Release pipeline completed successfully ===" -ForegroundColor Green
