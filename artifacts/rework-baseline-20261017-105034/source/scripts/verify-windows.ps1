param([switch]$Native)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
New-Item -ItemType Directory -Path 'artifacts' -Force | Out-Null
$evidence = Join-Path (Get-Location) ('artifacts/windows-check-' + (Get-Date -Format 'yyyyMMdd-HHmmss') + '.txt')
Start-Transcript -Path $evidence
try {
    $checks = @(
        @('fmt','--all','--','--check'),
        @('clippy','--workspace','--all-targets','--locked','--','-D','warnings'),
        @('test','--workspace','--locked'),
        @('build','-p','livedrop-windows','--release','--locked')
    )
    if ($Native) {
        $checks += ,@('test','-p','livedrop-windows','--test','native_session','--locked','--','--ignored','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--test','clipboard_native','--locked','--','--ignored','--nocapture')
    }
    foreach ($check in $checks) {
        Write-Host ('> cargo ' + ($check -join ' '))
        & cargo @check
        if ($LASTEXITCODE -ne 0) { throw ('Verification failed with exit code ' + $LASTEXITCODE) }
    }
    Write-Host 'PASS: selected Windows checks complete. Separate physical two-PC acceptance is still required.'
} finally { Stop-Transcript }
