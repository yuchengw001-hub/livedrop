$ErrorActionPreference = 'Stop'
$probeExecutable = Join-Path $PSScriptRoot 'livedrop-probe.exe'
if (-not (Test-Path -LiteralPath $probeExecutable -PathType Leaf)) { throw 'Missing livedrop-probe.exe beside launcher.' }
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
Write-Host 'LiveDrop 阶段 0 技术验证工具（未签名，尚非跨屏产品）'
Write-Host '本工具不接收远端输入，不传输剪贴板或文件。请在普通用户桌面运行。'
while ($true) {
    Write-Host ''
    Write-Host '1. 屏幕与系统检查'
    Write-Host '2. TLS 1.3 本机加密认证检查'
    Write-Host '3. 鼠标注入检查（极小反向位移，不点击）'
    Write-Host '4. 键盘检查（F24，执行前需输入 TEST）'
    Write-Host '5. 安全恢复检查（F24 / Ctrl+Alt+F10，执行前需输入 TEST）'
    Write-Host '6. 观察本机物理输入 10 秒（仅类别计数）'
    Write-Host 'Q. 退出'
    $selection = Read-Host '请选择'
    if ($selection -eq 'q') { break }
    $action = switch ($selection) {
        '1' { 'inspect' }
        '2' { 'tls-self-test' }
        '3' { 'inject-test' }
        '4' { 'keyboard-test' }
        '5' { 'safety-test' }
        '6' { 'capture' }
        default { $null }
    }
    if ($null -eq $action) { Write-Host '请选择 1–6 或 Q。'; continue }
    & $probeExecutable $action
    if ($LASTEXITCODE -eq 0) { Write-Host '本项通过。' } else { Write-Host ('本项未通过，退出码：' + $LASTEXITCODE + '。请保留上方原因。') }
}
