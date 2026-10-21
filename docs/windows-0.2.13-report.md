# Windows 0.2.13 初始化保护与诊断

2026-10-20。现场证据见 windows-0.2.12-field-investigation.md，不能将图标查询或 Windows 内部等待认定为已证实的唯一根因。

生产修改只在 apps/windows/src/native_drag.rs：在对象/预览初始化前后校验连接、授权、锁定、控制模式、全局取消和持久任务取消；预览不再同步调用 SHGetStockIconInfo，改用不需销毁的共享系统图标；增加细分阶段日志；取消原因15显示具体任务取消。没有修改正常键鼠转发、控制确认协议或两秒控制超时。

新增 cancelled_during_setup_cannot_start_a_late_modal_loop，覆盖两种控制模式及全局标志复位后仍须遵守文件任务取消。测试不能替代完整的实机时序重现。

执行 `scripts/verify-windows.ps1 -Native -Gui` 完整通过，日志 artifacts/windows-check-20261020-144331.txt。包括 fmt、Clippy、workspace、release、真实原生输入/断线释放、剪贴板、取消/白框销毁、两种指针模式的延迟内容文件夹复制、提前松手、跨进程 Shell 完成回执和配对界面。执行时源码版本仍为0.2.12；此后仅更新版本/文档及将诊断启动器加入包。

新包为双机诊断回归用途，不宣称此前多次实机失败已全部修好。两端均使用包内 Start-Drag-Diagnostic.cmd；一次失败后保存两端日志，按新增 data-create/data-ready、preview-*、ole-loop-start、ole-first-query/feedback 定位停顿。日志不含内容，2MiB上限；旧包、旧日志与配对配置保留。
