$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$projectRoot = (Get-Location).Path
New-Item -ItemType Directory -Path 'artifacts' -Force | Out-Null
& cargo build -p livedrop-probe --release --locked
if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }
& (Join-Path $PSScriptRoot 'generate-notices.ps1')
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
function Write-ProbeArchive {
    param([string]$ArchiveName, [hashtable]$Entries)
    $zipPath = Join-Path $projectRoot ('artifacts/' + $ArchiveName)
    # CreateNew deliberately refuses to overwrite an earlier deliverable.
    $stream = [IO.File]::Open($zipPath, [IO.FileMode]::CreateNew)
    $archive = New-Object IO.Compression.ZipArchive($stream, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($entryName in ($Entries.Keys | Sort-Object)) {
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $Entries[$entryName], $entryName, [IO.Compression.CompressionLevel]::Optimal) | Out-Null
        }
    } finally { $archive.Dispose(); $stream.Dispose() }
    Write-Host ('Created ' + $zipPath)
    Get-FileHash -LiteralPath $zipPath -Algorithm SHA256
}
$sourceEntries = @{}
foreach ($relativeRoot in @('apps', 'crates', 'docs', 'scripts', '.github')) {
    foreach ($sourceFile in (Get-ChildItem -LiteralPath (Join-Path $projectRoot $relativeRoot) -File -Recurse)) {
        $relativeName = $sourceFile.FullName.Substring($projectRoot.Length + 1).Replace([char]92, [char]47)
        $sourceEntries[$relativeName] = $sourceFile.FullName
    }
}
foreach ($name in @('Cargo.toml', 'Cargo.lock', '.gitignore', 'README.md', '技术选型.md', '痛点与目标.md', '测试清单.md', '进度与决策.md', '演示脚本.md')) {
    $sourceEntries[$name] = Join-Path $projectRoot $name
}
$windowsEntries = @{
    'livedrop-probe.exe' = Join-Path $projectRoot 'target/release/livedrop-probe.exe'
    'Run-Probe.cmd' = Join-Path $projectRoot 'scripts/Run-Probe.cmd'
    'run-probe.ps1' = Join-Path $projectRoot 'scripts/run-probe.ps1'
    '使用说明.md' = Join-Path $projectRoot 'docs/windows-probe-guide.md'
    'THIRD-PARTY-NOTICES.txt' = Join-Path $projectRoot 'artifacts/THIRD-PARTY-NOTICES.txt'
}
Write-ProbeArchive 'LiveDrop-stage0-windows.zip' $windowsEntries
Write-ProbeArchive 'LiveDrop-stage0-source.zip' $sourceEntries
