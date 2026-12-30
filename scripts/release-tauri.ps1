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
  [string]$LocalDistDir = $env:ASSETVAULT_LOCAL_DIST_DIR,
  [string]$LocalExtDir = $env:ASSETVAULT_LOCAL_EXT_DIR
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
Set-Location $RepoRoot

if (Test-Path "$env:USERPROFILE\.cargo\bin") {
  $env:PATH = "$env:USERPROFILE\.cargo\bin;$env:PATH"
}

$CargoToml = Get-Content (Join-Path $RepoRoot "Cargo.toml") -Raw
if (-not ($CargoToml -match 'version\s*=\s*"([^"]+)"')) {
  throw "Could not parse workspace version from Cargo.toml"
}
$Version = $Matches[1]
$PkgJson = Get-Content (Join-Path $RepoRoot "package.json") -Raw | ConvertFrom-Json
$TauriConf = Get-Content (Join-Path $RepoRoot "apps\tauri\tauri.conf.json") -Raw | ConvertFrom-Json
if ($PkgJson.version -ne $Version -or $TauriConf.version -ne $Version) {
  throw "Version mismatch detected: Cargo.toml=$Version, package.json=$($PkgJson.version), tauri.conf.json=$($TauriConf.version)"
}
Write-Host "=== AssetVault v$Version Tauri Release Pipeline ===" -ForegroundColor Cyan

Write-Host "[1/5] TypeScript typecheck..." -ForegroundColor Yellow
npm run typecheck
if ($LASTEXITCODE -ne 0) { throw "npm run typecheck failed" }

if (-not $SkipTests) {
  Write-Host "[2/5] Frontend & i18n guard tests + Cargo workspace tests..." -ForegroundColor Yellow
  npm run test:web
  if ($LASTEXITCODE -ne 0) { throw "npm run test:web failed" }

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
  $ZipName = "AssetVault-v$Version-win-x64.zip"
  $ZipPath = Join-Path $StageRoot $ZipName
  $ShaPath = "$ZipPath.sha256"
  if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
  if (Test-Path $ShaPath) { Remove-Item -Force $ShaPath }
  Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipPath -CompressionLevel Optimal
  $ZipHash = (Get-FileHash -Algorithm SHA256 -Path $ZipPath).Hash.ToLowerInvariant()
  Set-Content -Path $ShaPath -Value "$ZipHash  $ZipName" -NoNewline -Encoding ascii
  $ZipSizeMB = [Math]::Round((Get-Item $ZipPath).Length / 1MB, 2)
  Write-Host "Created archive: $ZipPath ($ZipSizeMB MB)" -ForegroundColor Green
  Write-Host "Created SHA-256: $ShaPath ($ZipHash)" -ForegroundColor Green
}

if ($DeployLocal) {
  if ([string]::IsNullOrWhiteSpace($LocalDistDir)) {
    throw "Pass -LocalDistDir or set ASSETVAULT_LOCAL_DIST_DIR when using -DeployLocal"
  }
  Write-Host "Hot-deploying to $LocalDistDir..." -ForegroundColor Cyan
  robocopy (Join-Path $RepoRoot "apps\web\dist") (Join-Path $LocalDistDir "web-dist") /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null
  if ($LASTEXITCODE -ge 8) { throw "robocopy local web-dist failed ($LASTEXITCODE)" }
  if (-not [string]::IsNullOrWhiteSpace($LocalExtDir)) {
    robocopy (Join-Path $RepoRoot "apps\booth-extension") $LocalExtDir /MIR /NFL /NDL /NJH /NJS /NC /NS | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy local extension failed ($LASTEXITCODE)" }
  }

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
  $Health = $null
  $BoundPort = $null
  foreach ($port in @(7317, 7318, 7319, 7320, 7321)) {
    try {
      $cand = Invoke-RestMethod "http://127.0.0.1:$port/api/health" -TimeoutSec 2
      if ($cand.ok -eq $true) {
        $Health = $cand
        $BoundPort = $port
        break
      }
    } catch {}
  }
  if (-not $Health) { throw "Deployed AssetVault failed health check across ports 7317-7321" }
  Write-Host ("LOCAL_DEPLOY_OK PID=" + $Res.ProcessId + " port=" + $BoundPort + " ver=" + $Health.version + " ok=" + $Health.ok) -ForegroundColor Green
}

Write-Host "=== Release pipeline completed successfully ===" -ForegroundColor Green
