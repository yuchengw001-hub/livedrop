# Windows 0.2.1 边缘响应与原生文件夹拖放修复

用户现场确认键盘已通，鼠标到边缘仍需等待；双方已勾选并保存原生拖放，但光标过去后没有文件夹。因此输入跨屏与文件拖放必须分开验收，0.2.0 未通过现场文件夹验收。本次不声称两台实机问题已经解决。

## 根因和修改

`native.rs`、`engine.rs`、`storage.rs`、`gui/pages.rs`、`gui.rs`：旧版默认/旧配置保留60~250ms停留，且第一条边缘事件只计时，必须有后续移动才能切换。新增真正0ms第一事件触发，默认立即切换；旧配置首次迁移0ms，之后尊重用户自选停留。回切防抖从1000ms缩短到120ms。新增配置版本字段不重置证书、身份或设备信任。可配置延迟仍是可选项；默认不再依赖停留计时。

`link.rs`、`engine.rs`：把发送冲刷从 poll 中抽成独立方法，每轮业务处理后立即冲刷队列，控制请求、确认、输入不用再等下一轮轮询；保持TLS1.3认证、非阻塞IO、队列边界和TCP_NODELAY。没有改成明文UDP、预测点击或跳过控制授权。

`native_drag.rs`、`engine.rs`、`native.rs`、`gui.rs`：旧版仅在 QueryContinueDrag 内通知源端就绪，该方法依赖键鼠状态变化，存在双方互等风险。改为初始 GiveFeedback 可通知，一次原子提交；QueryContinueDrag作为兼容后备。旧版用OLE线程传入的键状态判定放下，跨线程注入后可读到旧状态；改用经认证且持有正确控制租约的远端按钮状态。未收到左键松开不丢弃/放下，早松/取消/断线/本机夺回仍走取消释放。任务入队后 PostMessage 唤醒UI，移除最多200ms的UI刷新等待。显示双方开关状态及原生拒收/错误原因。

`tests/session.rs`、`storage.rs`、`native.rs`、`native_drag.rs`、`native_virtual.rs`：新增即时边缘、旧配置迁移标识、初始反馈先授予、旧OLE状态不能提前丢弃/放下、协议松开状态的回归检查。新增真实 Shell DropTarget 测试：在临时目录创建合成来源，通过实际 IShellItem/IDropTarget 先接受未就绪的目录数据，再使内容就绪，验证目标目录、空目录和文件落盘，并收到异步完成通知。未操作用户真实文件。不同于仅测试自定义接口返回数据，但仍不等于两台物理设备连续鼠标拖放验收。

## 命令及结果

`cargo fmt --all`；`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows.ps1 -Native`：最终通过，完整日志 `artifacts/windows-check-20261017-121522.txt`。46项常规检查+7项显式原生/GUI/测量=53项独立检查。Clippy零警告、release通过；真实F24注入及断线释放、隔离剪贴板、真实Shell目录落盘、COM异步及取消、配对弹窗均通过。验证脚本现在把 Cargo 两个输出流都写入日志，避免只留下命令而漏掉测试结果。

中间曾因测试模块位置触发Clippy，移动模块后通过；新延迟夹具初次未授权接收端，正确被应用拒绝，修正夹具授权后重跑全部检查。没有放宽产品授权逻辑。

同机加密回环50次：控制确认p50=2.372ms、p95=3.760ms、max=3.833ms；鼠标消息送达p50=2.160ms、p95=3.483ms、max=4.659ms。sleep(1ms)实测p50=1.573ms、p95=1.787ms，因此未臆测本机存在15ms定时器卡顿，未修改全局计时器、管理员权限、进程优先级或省电策略。这些数字从内存钩子队列到会话确认/内存接收端测得，不含真实物理捕获、网络、系统注入或屏幕刷新，不可宣传为实际双机延迟。

打包命令：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-windows.ps1`；包验收：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows-package.ps1`。产物 `artifacts/LiveDrop-Windows-0.2.1.zip`，沿用未签名、静态CRT、5文件白名单、解压GUI启动及哈希校验流程。旧包保留。

## 下一步实机验收

双方关闭旧版，完整解压0.2.1，保留原配置并连接；设置确认“立即切换 · 无需停留”、双方拖放已开启。先普通鼠标快速来回测试，再拖含一个小文件与空子目录的普通本地文件夹，在另一台桌面/普通文件夹空白处松手，检查进度与结果；如果失败，记录界面准确错误文本。保留 Ctrl+Alt+F10、本机夺回和一键断开。之后再测大文件、取消/断网、同名冲突、中文输入法及Wi-Fi抖动。Mac仍后置。

仍是目录先元数据、全缓存校验后提供内容；数据量、磁盘和网络决定完成速度，目录出现不等于完成。不会以模拟/本机结果声称现场拖放可用，也不承诺零延迟或所有应用兼容。

依据：[Microsoft DoDragDrop](https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-dodragdrop) 明确区分初始反馈与按键状态变化回调；[Microsoft 异步 Shell 传输](https://learn.microsoft.com/en-us/windows/win32/shell/datascenarios)；[Rust 标准库 Windows sleep实现](https://github.com/rust-lang/rust/blob/main/library/std/src/sys/thread/windows.rs)。这些为设计依据，现场原因仍由复测确认。
