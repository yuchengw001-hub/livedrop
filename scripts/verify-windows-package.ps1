$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
Add-Type -AssemblyName System.IO.Compression.FileSystem
$workspaceRoot=(Get-Location).Path
$zipPath=Join-Path $workspaceRoot 'artifacts/LiveDrop-Windows-0.2.13.zip'
$destination=Join-Path $workspaceRoot ('artifacts/windows-package-check-' + [Guid]::NewGuid().ToString('N'))
$archive=[IO.Compression.ZipFile]::OpenRead($zipPath)
try {
    $expected=@('LiveDrop.exe','Start-LiveDrop.cmd','Start-Drag-Diagnostic.cmd','使用说明.md','版本说明.md','THIRD-PARTY-NOTICES.txt')
    if ($archive.Entries.Count -ne $expected.Count) { throw 'Unexpected package entry count.' }
    foreach ($entry in $archive.Entries) { if ($expected -notcontains $entry.FullName) { throw ('Unexpected package entry: ' + $entry.FullName) } }
} finally { $archive.Dispose() }
[IO.Compression.ZipFile]::ExtractToDirectory($zipPath,$destination)
$executable=Join-Path $destination 'LiveDrop.exe'
if ((Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash -ne (Get-FileHash -LiteralPath 'target/release/LiveDrop.exe' -Algorithm SHA256).Hash) { throw 'Packaged executable differs from release build.' }
$launcher=[IO.File]::ReadAllBytes((Join-Path $destination 'Start-LiveDrop.cmd'))
if (@($launcher | Where-Object { $_ -gt 127 }).Count -gt 0) { throw 'CMD launcher must be ASCII.' }
$pe=[IO.File]::ReadAllBytes($executable)
$peStart=[BitConverter]::ToInt32($pe,60)
if ([BitConverter]::ToUInt16($pe,$peStart+4) -ne 0x8664) { throw 'Expected x64 PE.' }
$optional=$peStart+24
if ([BitConverter]::ToUInt16($pe,$optional) -ne 0x20b) { throw 'Expected PE32+.' }
$sectionStart=$optional+[BitConverter]::ToUInt16($pe,$peStart+20)
$sectionCount=[BitConverter]::ToUInt16($pe,$peStart+6)
function Find-Offset([uint32]$rva) {
    for ($i=0;$i -lt $sectionCount;$i++) {
        $s=$sectionStart+$i*40
        $virtual=[BitConverter]::ToUInt32($pe,$s+12)
        $size=[Math]::Max([BitConverter]::ToUInt32($pe,$s+8),[BitConverter]::ToUInt32($pe,$s+16))
        if ($rva -ge $virtual -and $rva -lt ($virtual+$size)) { return [int]([BitConverter]::ToUInt32($pe,$s+20)+$rva-$virtual) }
    }
    throw 'Invalid PE import RVA.'
}
$imports=Find-Offset ([BitConverter]::ToUInt32($pe,$optional+120))
$dlls=@()
for ($i=0;$i -lt 100;$i++) {
    $nameRva=[BitConverter]::ToUInt32($pe,$imports+$i*20+12)
    if ($nameRva -eq 0) { break }
    $offset=Find-Offset $nameRva
    $end=$offset
    while ($pe[$end] -ne 0) { $end++ }
    $dlls += [Text.Encoding]::ASCII.GetString($pe,$offset,$end-$offset)
}
if (@($dlls | Where-Object { $_ -match '(?i)vcruntime|msvcp|ucrtbase|api-ms-win-crt' }).Count -gt 0) { throw 'Unexpected dynamic MSVC CRT dependency.' }
Write-Host ('System DLL imports: ' + ($dlls -join ', '))
$qaData=Join-Path $destination 'qa-profile'
$process=Start-Process -FilePath $executable -ArgumentList @('--profile',$qaData,'--smoke') -WindowStyle Hidden -Wait -PassThru
if ($process.ExitCode -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $qaData 'profile.dpapi'))) { throw 'Extracted GUI failed to initialize or close correctly.' }
Write-Host ('PASS: package whitelist, executable hash, ASCII launcher, static CRT and extracted real GUI startup. Directory: ' + $destination)
