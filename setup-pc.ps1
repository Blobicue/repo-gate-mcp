# 1-command local PC bootstrap (Windows PowerShell - 100% Pure Rust, 0 Python, 0 crates):
#   1. Builds the native binary with `cargo build --release` (Rust is required)
#   2. Runs `selftest` (5/5 including Forgejo loopback mock) and initializes policy.json
#   3. In Forgejo mode (-Forgejo or FORGEJO_URL set), verifies local Forgejo without GitHub CLI.
#      In GitHub mode (default), ensures `gh` CLI is signed in via browser OAuth (zero manual PATs).
param(
  [switch]$Forgejo
)
$ErrorActionPreference = "Stop"

Set-Location $PSScriptRoot

function Find-Gh {
  $cmd = Get-Command gh -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  foreach ($p in @("$env:ProgramFiles\GitHub CLI\gh.exe", "$env:LocalAppData\Programs\GitHub CLI\gh.exe")) {
    if (Test-Path $p) { return $p }
  }
  return $null
}

function Find-Cargo {
  $cmd = Get-Command cargo -ErrorAction SilentlyContinue
  if ($cmd) { return $cmd.Source }
  $defaultCargo = Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe"
  if (Test-Path $defaultCargo) {
    $env:PATH = "$(Split-Path $defaultCargo);$env:PATH"
    return $defaultCargo
  }
  return $null
}

$useForgejo = $Forgejo.IsPresent -or (-not [string]::IsNullOrWhiteSpace($env:FORGEJO_URL)) -or (-not [string]::IsNullOrWhiteSpace($env:FORGEJO_TOKEN))

$binPath = ".\target\release\antigravity-gh-agent.exe"
$cargoExe = Find-Cargo

if ($cargoExe) {
  Write-Host "Rust found ($cargoExe). Building native release binary from source..."
  $prevEap = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  & $cargoExe build --release
  $rc = $LASTEXITCODE
  $ErrorActionPreference = $prevEap
  if ($rc -ne 0) { Write-Error "cargo build --release failed."; exit 1 }
} else {
  Write-Error "Rust is not installed. Install it from https://rustup.rs/ and run this script again."
  exit 1
}

& $binPath selftest
if ($LASTEXITCODE -ne 0) { Write-Error "selftest failed."; exit 1 }

if (-not (Test-Path "policy.json")) {
  Copy-Item policy.example.json policy.json
  Write-Host "Created policy.json (edit allowed_repos before use)."
}

if ($useForgejo) {
  Write-Host ""
  Write-Host "=== Forgejo Local Provider Mode (Zero GitHub) ==="
  if (-not [string]::IsNullOrWhiteSpace($env:FORGEJO_TOKEN) -or -not [string]::IsNullOrWhiteSpace($env:FORGEJO_TOKEN_FILE)) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    & $binPath auth-status --provider forgejo
    $ErrorActionPreference = $prevEap
  } else {
    Write-Host "Set FORGEJO_URL and FORGEJO_TOKEN (or FORGEJO_TOKEN_FILE), then run:"
    Write-Host "  $binPath auth-status --provider forgejo"
  }
} else {
  $ghExe = Find-Gh
  if (-not $ghExe) {
    Write-Host "GitHub CLI (gh) not found. Installing via winget..."
    if (Get-Command winget -ErrorAction SilentlyContinue) {
      winget install --id GitHub.cli -e --source winget --accept-package-agreements --accept-source-agreements
      $ghExe = Find-Gh
    }
  }
  if ($ghExe) {
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    # Not `gh auth status`: it fails if any other signed-in account has an expired token.
    & $ghExe api user --silent 2>$null | Out-Null
    $ghRc = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    if ($ghRc -ne 0) {
      Write-Host "Launching browser GitHub OAuth sign-in (no manual PAT needed)..."
      & $ghExe auth login --web --git-protocol https
      if ($LASTEXITCODE -ne 0) { Write-Error "gh auth login failed."; exit 1 }
    }
    Write-Host ""
    Write-Host "=== Live GitHub OAuth Status ==="
    & $binPath auth-status
  } else {
    Write-Host "Note: GitHub CLI (gh) not installed. Use --provider forgejo for self-hosted Forgejo."
  }
}

Write-Host ""
Write-Host "Ready! Native binary: $binPath"
Write-Host "  1. Forgejo MCP config:    $binPath mcp-config --provider forgejo"
Write-Host "  2. GitHub MCP config:     $binPath mcp-config"
Write-Host "  3. Chat (local Forgejo):  `$env:FORGEJO_URL='http://127.0.0.1:3000'; `$env:FORGEJO_TOKEN='...'; $binPath chat --provider forgejo --backend local-openai --base-url http://127.0.0.1:8080/v1"

