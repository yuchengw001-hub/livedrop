$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
Add-Type -AssemblyName System.IO.Compression.FileSystem
$projectRoot = (Get-Location).Path
$smokeRoot = Join-Path $projectRoot ('artifacts/package-smoke-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $smokeRoot | Out-Null
foreach ($kind in @('windows', 'source')) {
    $zipPath = Join-Path $projectRoot ('artifacts/LiveDrop-stage0-' + $kind + '.zip')
    $archive = [IO.Compression.ZipFile]::OpenRead($zipPath)
    try {
        foreach ($entry in $archive.Entries) {
            $parts = $entry.FullName.Split([char]47, [char]92)
            if ($parts -contains '..' -or [IO.Path]::IsPathRooted($entry.FullName)) { throw 'Unsafe archive entry.' }
            if ($entry.FullName -match '(?i)(^|/)(target|artifacts|[.]git)/|[.](key|pem|der)$') { throw ('Development data leaked into archive: ' + $entry.FullName) }
        }
    } finally { $archive.Dispose() }
    $destination = Join-Path $smokeRoot $kind
    [IO.Compression.ZipFile]::ExtractToDirectory($zipPath, $destination)
}
$windowsRoot = Join-Path $smokeRoot 'windows'
$executable = Join-Path $windowsRoot 'livedrop-probe.exe'
$builtHash = (Get-FileHash -LiteralPath 'target/release/livedrop-probe.exe' -Algorithm SHA256).Hash
if ((Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash -ne $builtHash) { throw 'Packaged executable differs from tested release build.' }
Push-Location $windowsRoot
try {
    # Run the actual CMD entry point with redirected interactive choices.
    $menuOutput = @('1', '2', 'q') | & .\Run-Probe.cmd
    $menuOutput | Write-Host
    if ($LASTEXITCODE -ne 0 -or ($menuOutput -join "`n") -notmatch 'PASS: TLS1.3 mutual authentication' -or ($menuOutput -join "`n") -notmatch 'platform=windows') { throw 'Packaged launcher or probes failed.' }
} finally { Pop-Location }
$sourceRoot = Join-Path $smokeRoot 'source'
# Reuse the local Cargo target cache while proving the extracted source stands alone.
& cargo check --workspace --locked --offline --manifest-path (Join-Path $sourceRoot 'Cargo.toml') --target-dir (Join-Path $projectRoot 'target/package-smoke')
if ($LASTEXITCODE -ne 0) { throw 'Extracted source failed cargo check.' }
Write-Host ('PASS: package contents, extracted CMD launcher, release hash, and extracted source build. Evidence directory: ' + $smokeRoot)
