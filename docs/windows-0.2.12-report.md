# Windows 0.2.12 拖放消息循环与取消清理

2026-10-20。用户确认鼠标可跨屏，文件拖出卡住；不将监听地址错误当作拖放故障的唯一原因。

## 修复和证据

`native_drag.rs` 的 GiveFeedback 在松手后调用 pulse，pulse 又发 WM_LBUTTONUP，导致 OLE 再次 GiveFeedback。真实拒收目标测试在旧逻辑下产生 16,335 次 DragOver 并触发新增消息数量断言失败；移除回调内 pulse 后通过。保留 GUI 定时器中的取消/松手唤醒，不改变正常键鼠捕获、坐标映射或转发策略。

包含此前未发布的任务取消修复：QueryContinueDrag/pulse 检查 VirtualFiles 的持久 Cancelled 状态，而非只依赖会话可能清零的全局标志。已有回归曾在旧逻辑下返回 S_OK 而非 CANCEL，现通过。真实 OLE 测试检查预览 HWND 已销毁，不仅检查运行标志。

保留此前未发布的可选 `--drag-trace`（后台有界队列、2 MiB 上限、固定阶段与数字状态），以及单独保存 listener_error、防止重试覆盖拖放错误的修改。没有自动改 IP 或清空配对。

## 测试

- `cargo fmt --all`；`scripts/verify-windows.ps1 -Native -Gui` 全部通过，日志 `artifacts/windows-check-20261020-141436.txt`。当时版本号仍为 0.2.11，之后仅变更版本与交付文档。
- workspace 单元/集成测试；真实 Windows 文件夹复制；提前松手；取消；跨进程 IDataObject；键鼠注入/断线释放；热键线程；剪贴板；配对 UI 均通过。
- 增加远端鼠标模式的实际 DoDragDrop/Shell 测试；本机回拖模式同样改为松手后一秒才准备好内容。检查内容字节、空目录、源文件保留、Shell EndOperation 成功和窗口销毁。
- 先前两个完整回归分别在原生坐标与控制交接失败，日志 `windows-check-20261020-141115.txt`、`windows-check-20261020-141236.txt` 保留。发现测试发送端/接收端共用 WinDesktop，发送端定时归位会争用接收端的真实光标。测试发送端改为不操作本机光标，接收端仍使用真实 WinDesktop/TLS/SendInput；测试设置与应用相同 DPI。未修改生产输入逻辑来满足断言。较早控制交接失败没有独立证明唯一原因，不隐去。

## 范围与后续验收

交付包 `artifacts/LiveDrop-Windows-0.2.12.zip`，SHA-256 `157D7A0FC46CE4BF68671626D93753475C18BF6A35A7625528C35666B9D48164`。打包重新构建 0.2.12，解压后的白名单、EXE 哈希、ASCII 启动器、静态 CRT 和真实 GUI 启动/退出检查通过。解压检查目录 `artifacts/windows-package-check-0745f6c712b34b8dbcce7c61f91e875f`。阶段日志保存在 `artifacts/drag-0.2.12-evidence`。

代码：native_drag.rs、native_virtual.rs（诊断）、native.rs（诊断）、main.rs（诊断入口）、gui.rs（监听提示）；core virtual_files.rs、diagnostics.rs、engine.rs（诊断与监听错误分离）；tests/session.rs、tests/native_session.rs；验证/打包脚本及版本文档。

当前证明的是可复现消息循环和取消错误已修正、本机原生回归通过。没有两台真实 Windows 桌面 Explorer 的最新通过证据，不宣称全部现场卡顿已解决。下一步同版本两端验收：普通跨屏键鼠、本机拖出文件夹、同鼠标拖回对端文件夹、松手立即返回、复制中正常点击、Esc/F10 取消。源交接前已松手仍可能取消；大文件仍需整批传输校验。Mac 保持暂停。
