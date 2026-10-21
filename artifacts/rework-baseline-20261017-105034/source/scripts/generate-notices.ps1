param([ValidateSet('livedrop-probe','livedrop-windows')][string]$PackageName = 'livedrop-probe')
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$metadataJson = & cargo metadata --locked --offline --format-version 1 --filter-platform x86_64-pc-windows-msvc
if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed.' }
$metadata = ($metadataJson -join "`n") | ConvertFrom-Json
# Metadata may include inactive optional packages. cargo tree selects the actual
# release binary's normal/build graph under the same target and feature flags.
$usedPackages = New-Object 'System.Collections.Generic.HashSet[string]'
$treeLines = & cargo tree -p $PackageName --target x86_64-pc-windows-msvc --locked --offline --edges normal,build --prefix none --format '{p}'
if ($LASTEXITCODE -ne 0) { throw 'Cargo dependency tree failed.' }
foreach ($treeLine in $treeLines) {
    if ($treeLine -match '^([a-zA-Z0-9_-]+) v([^ ]+)') { [void]$usedPackages.Add($Matches[1] + ' ' + $Matches[2]) }
}
$text = New-Object Text.StringBuilder
[void]$text.AppendLine('LiveDrop Windows - third-party dependency notices')
[void]$text.AppendLine('Project license is pending maintainer selection. Dependencies retain their own licenses.')
[void]$text.AppendLine('Includes resolved Windows dependencies and build dependencies. No private keys or local paths included.')
$missingLicenses = @()
foreach ($package in ($metadata.packages | Where-Object { $_.source -like 'registry+*' -and $usedPackages.Contains($_.name + ' ' + $_.version) } | Sort-Object name,version)) {
    $crateRoot = Split-Path $package.manifest_path
    $licenses = @(Get-ChildItem -LiteralPath $crateRoot -File -Recurse | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE|COPYRIGHT|UNLICENSE)([.-]|$)' } | Sort-Object FullName)
    if ($package.license_file) {
        $declaredPath = Join-Path $crateRoot $package.license_file
        if (Test-Path -LiteralPath $declaredPath -PathType Leaf) { $licenses = @($licenses) + @(Get-Item -LiteralPath $declaredPath) }
    }
    $licenses = @($licenses | Sort-Object FullName -Unique)
    if ($licenses.Count -eq 0) { $missingLicenses += ($package.name + ' ' + $package.version); continue }
    [void]$text.AppendLine("`n============================================================")
    [void]$text.AppendLine($package.name + ' ' + $package.version)
    [void]$text.AppendLine('Declared license: ' + $package.license)
    [void]$text.AppendLine('Source: ' + $package.repository)
    foreach ($file in $licenses) {
        [void]$text.AppendLine("`n--- " + $file.FullName.Substring($crateRoot.Length + 1).Replace([char]92, [char]47) + ' ---')
        [void]$text.AppendLine([IO.File]::ReadAllText($file.FullName))
    }
}
if ($missingLicenses.Count -gt 0) { throw ('Missing dependency license text: ' + ($missingLicenses -join ', ')) }
New-Item -ItemType Directory -Path 'artifacts' -Force | Out-Null
$noticePath = Join-Path (Get-Location) 'artifacts/THIRD-PARTY-NOTICES.txt'
[IO.File]::WriteAllText($noticePath, $text.ToString(), (New-Object Text.UTF8Encoding($false)))
Write-Host ('Generated third-party notices: ' + $noticePath)
