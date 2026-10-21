param([switch]$Native, [switch]$Gui)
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
        $checks += ,@('test','-p','livedrop-session-core','--test','session','--locked','--','--ignored','--exact','local_latency_measurement','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--test','native_session','--locked','--','--ignored','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--test','clipboard_native','--locked','--','--ignored','--nocapture')
    }
    if ($Gui -or $Native) {
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native::edge_tests::input_thread_handles_emergency_return_while_owner_does_not_pump','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native::edge_tests::rearm_restores_hooks_without_revoking_session','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_drag::tests::local_return_ole_loop_exits_on_release_and_cancel','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_drag::tests::local_return_real_input_copies_through_shell','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_drag::tests::remote_pointer_drop_copies_delayed_folder_through_shell','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_drag::tests::local_return_released_before_ole_still_copies_through_shell','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_drag::tests::edge_hit_test_and_file_payload','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_virtual::tests::shell_folder_drop_creates_directory_and_content','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_virtual::tests::metadata_precedes_content_and_async_streams_finish_or_cancel','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_virtual::tests::separate_process_shell_drop_waits_for_content_and_completes','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','native_drag::tests::shell_data_object_roundtrips_local_folder_payload','--nocapture')
        $checks += ,@('test','-p','livedrop-windows','--lib','--locked','--','--ignored','--exact','gui::tests::pairing_confirmation_keeps_ui_responsive_and_saves_only_on_yes','--nocapture')
    }
    foreach ($check in $checks) {
        Write-Host ('> cargo ' + ($check -join ' '))
        # Cargo writes progress to stderr. Record both streams in the transcript
        # and use its exit code, rather than treating progress as a PS error.
        $ErrorActionPreference = 'Continue'
        & cargo @check 2>&1 | ForEach-Object { Write-Host $_ }
        $checkExitCode = $LASTEXITCODE
        $ErrorActionPreference = 'Stop'
        if ($checkExitCode -ne 0) { throw ('Verification failed with exit code ' + $checkExitCode) }
    }
    Write-Host 'PASS: selected Windows checks complete. Separate physical two-PC acceptance is still required.'
} finally { Stop-Transcript }
