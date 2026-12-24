# run-rustkit.ps1 - Run HiWave with RustKit hybrid mode
#
# This script builds and runs the default Windows build. WebView2 draws the web pages and the
# browser UI; the RustKit crates are linked but do not draw. For RustKit use run-native-win32.ps1.
#
# Usage:
#   .\scripts\run-rustkit.ps1 [cargo-args...]
#
# Examples:
#   .\scripts\run-rustkit.ps1           # Build and run (debug)
#   .\scripts\run-rustkit.ps1 --release # Build and run (release)

$ErrorActionPreference = "Stop"

Push-Location $PSScriptRoot\..

Write-Host "Building HiWave with RustKit hybrid mode..." -ForegroundColor Cyan
cargo build -p hiwave-app --no-default-features --features rustkit $args

Write-Host "Running HiWave (RustKit hybrid mode)..." -ForegroundColor Green
cargo run -p hiwave-app --no-default-features --features rustkit $args

Pop-Location

