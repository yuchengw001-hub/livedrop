# Windows 0.2.11：输入线程和拖放状态修复

2026-10-20。用户确认 0.2.10 仍有拖放卡住。以下区分已复现的代码错误、结构性风险与尚未取得的现场证据。

## 已复现并修正

1. 待目标确认的拖放已把鼠标设为 LOCAL/IDLE，但保留 return_after_drop 与控制租约。Shared.local 原来只在非 IDLE 时取消，所以紧急返回无法结束这个等待。新增显式返回请求，由会话线程处理。新增 emergency_return_cancels_unacknowledged_drop_and_restores_switching 在旧实现超时失败，修正后通过；已接受的后台复制仍可继续。
2. drag_in 一直存活到后台复制结束，原实现把这段期间所有普通左键都吞掉。现仅在拖放尚未被接受时使用专属拖放按键处理；已接受的复制恢复普通输入路径。
3. 再次跨屏时，尚存活的 drag_out 导致重置拖放阶段并额外补发左键释放。现已接受的后台复制不会重新激活拖放。增强的双方向测试在复制尚未结束时重新跨屏、检查恰好一对点击、返回后再完成复制。旧路径失败，修正后通过。

## 输入线程隔离

原 Hooks 在 GUI STA 安装，与 OLE/Shell 回调共用线程。微软说明低级鼠标钩子在安装线程处理，超时可能静默移除，建议独立线程：https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelmouseproc 。这是已确认的结构风险，尚未取得用户现场钩子被移除的证据，不能称为全部故障的唯一根因。

现在 Hooks 拥有独立消息线程，ThreadHooks 在该线程安装/重装/释放。F10 在输入线程直接请求返回本机；F9 仍转发 GUI 处理。重装通过有超时的线程通信，保持既有设置、配对与授权。新增原生检查模拟拥有者不泵消息，验证独立线程仍处理紧急返回和重装；不合成系统鼠标输入。

## 验证与包

- cargo test -p livedrop-session-core --test session -- --nocapture：27 通过，1 个计时测试按设计忽略；完整脚本随后显式运行计时测试。
- scripts/verify-windows.ps1 -Native -Gui：完整通过，artifacts/windows-check-20261020-115631.txt。包括 fmt、Clippy、workspace、release、原生输入断开释放、隔离剪贴板、真实 Shell 文件夹落盘、OLE 取消和跨进程异步复制。执行时版本仍标 0.2.10；此后只更新版本/文档到 0.2.11，没有再改生产逻辑。
- scripts/package-windows.ps1：重新构建 0.2.11；scripts/verify-windows-package.ps1：白名单、EXE 哈希、静态 CRT 和解压 GUI 启动/退出通过。
- 包 artifacts/LiveDrop-Windows-0.2.11.zip；SHA-256 758CFEA1A85054B88D2ED5972FC4EBAE2268AEA3075F9FCEF5AC587F6346F1D3。

本轮测试开发中一次重编译遇到正在运行的测试 EXE 占用（LNK1104），待该测试退出后重新执行通过；未终止用户程序。

## 尚未完成的验收

当前没有两台真实 Windows Explorer 双向拖放通过的证据，不作为客户稳定版。源拖放在交接入口前松手仍可能取消；整批内容完成校验后才开放流，大文件仍有等待。尚未取得最新卡住时的底部完整提示，不能断言全部现场卡顿已消失。下一步两端更新后先验证普通键鼠，再分别验证本地拖出、同鼠标远端拖回、松手立即回切、复制期间点击及 Ctrl+Alt+F10。Mac 继续暂停。

修改文件：crates/session-core/src/engine.rs、crates/session-core/tests/session.rs、apps/windows/src/native.rs、apps/windows/Cargo.toml、Cargo.lock、scripts/verify-windows.ps1、scripts/package-windows.ps1、scripts/verify-windows-package.ps1、README.md、docs/windows-user-guide.md、docs/windows-release-notes.md、本报告、进度与决策.md。
