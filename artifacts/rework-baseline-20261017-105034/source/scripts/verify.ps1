$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
New-Item -ItemType Directory -Path 'artifacts' -Force | Out-Null
$evidencePath = Join-Path (Get-Location) ('artifacts/verification-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.txt')
Start-Transcript -Path $evidencePath
try {
    $checks = @(
        @('fmt', '--all', '--', '--check'),
        @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings'),
        @('test', '--workspace', '--locked'),
        @('build', '--workspace', '--locked'),
        @('run', '-p', 'livedrop-probe', '--locked', '--', 'inspect'),
        @('run', '-p', 'livedrop-probe', '--locked', '--', 'tls-self-test')
    )
    foreach ($checkArgs in $checks) {
        Write-Host ('> cargo ' + ($checkArgs -join ' '))
        & cargo @checkArgs
        if ($LASTEXITCODE -ne 0) { throw ('Check failed with exit code ' + $LASTEXITCODE) }
    }
    Write-Host 'PASS: automatic checks complete. Native input and real-device checks are separate.'
} finally { Stop-Transcript }
