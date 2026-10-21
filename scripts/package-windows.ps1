$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
& cargo build -p livedrop-windows --release --locked
if ($LASTEXITCODE -ne 0) { throw 'Windows release build failed.' }
& (Join-Path $PSScriptRoot 'generate-notices.ps1') -PackageName livedrop-windows
$workspaceRoot = (Get-Location).Path
$packageRoot = Join-Path $workspaceRoot 'artifacts/LiveDrop-Windows-0.2.13'
if (Test-Path -LiteralPath $packageRoot) { throw 'Package already exists; preserve or move the previous artifact before rebuilding.' }
New-Item -ItemType Directory -Path $packageRoot | Out-Null
Copy-Item -LiteralPath 'target/release/LiveDrop.exe' -Destination $packageRoot
Copy-Item -LiteralPath 'docs/windows-user-guide.md' -Destination (Join-Path $packageRoot '使用说明.md')
Copy-Item -LiteralPath 'docs/windows-release-notes.md' -Destination (Join-Path $packageRoot '版本说明.md')
Copy-Item -LiteralPath 'artifacts/THIRD-PARTY-NOTICES.txt' -Destination (Join-Path $packageRoot 'THIRD-PARTY-NOTICES.txt')
[IO.File]::WriteAllText((Join-Path $packageRoot 'Start-LiveDrop.cmd'), "@echo off`r`nstart `"`" `"%~dp0LiveDrop.exe`"`r`n", [Text.Encoding]::ASCII)
Copy-Item -LiteralPath 'scripts/Start-Drag-Diagnostic.cmd' -Destination $packageRoot
Add-Type -AssemblyName System.IO.Compression.FileSystem
$zipPath = Join-Path $workspaceRoot 'artifacts/LiveDrop-Windows-0.2.13.zip'
[IO.Compression.ZipFile]::CreateFromDirectory($packageRoot,$zipPath)
$hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash
[IO.File]::WriteAllText((Join-Path $workspaceRoot 'artifacts/LiveDrop-Windows-0.2.13.sha256.txt'),$hash + '  LiveDrop-Windows-0.2.13.zip' + [Environment]::NewLine,[Text.Encoding]::ASCII)
Write-Host ('Packaged ' + $zipPath + ' SHA256=' + $hash)
