$ErrorActionPreference = "Stop"

Write-Host "[1/3] Building MacDock release binary..." -ForegroundColor Cyan
cargo build --release --bin macdock

Write-Host "[2/3] Building MacDock-Setup installer..." -ForegroundColor Cyan
cargo build --release --features installer --bin MacDock-Setup

Write-Host "[3/3] Syncing MacDock-Setup.exe to root folder d:\Doc-MacOs..." -ForegroundColor Cyan
Copy-Item -Force "target\release\MacDock-Setup.exe" "MacDock-Setup.exe"
if (Test-Path "MacDock.exe") { Remove-Item -Force "MacDock.exe" }

Write-Host ""
Write-Host "Done! Single installer file in root folder:" -ForegroundColor Green
Get-Item "MacDock-Setup.exe" | Select-Object FullName, @{Name='SizeMB';Expression={[math]::Round($_.Length/1MB, 2)}}, LastWriteTime | Format-Table -AutoSize
