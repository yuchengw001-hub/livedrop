# Windows 拖放复核（2026-10-20）

## 结论

Windows 双向文件/文件夹拖放在技术上可行：项目中真实 Shell DropTarget 和跨进程 COM 的隔离复制测试本次通过。但当前 0.2.9 不能据此标为完成双机验收，也不能确认用户报告的复制停滞、残留浮标、共享失效全部修复。此次只做复核，不发布另一个未经双机验证的版本。

## 当前代码仍存在的体验缺口

1. 回拖存在提前松手取消窗口。`engine.rs` 的 `Message::DragReturn` 要求物理左键仍按住，随后 `prepare_local_drag()` 再检查一次；`native_drag.rs::perform` 启动前又检查左键。0.2.9 的 `feedback_seen` 修复只覆盖进入该函数并通过入口检查之后的松手，未覆盖之前的排队/握手阶段。简单删除这些检查也不安全：没有保存用户松手落点，延迟启动可能投递到鼠标后来移动的位置。需要以拖放事务记录交接、真实释放及落点，取消与释放分开；不得通过伪造持续按住掩盖。
2. 现有文件夹传输是整批打包、传输、校验、展开，再 `VirtualFiles::ready` 一次性开放内容。Shell 可以先展示复制窗口，但内容读取会等待整批就绪；这不等于逐文件边传边填充。等待并不能证明死锁，也不能据此解释用户所有卡死。真正逐文件填充需要逐文件校验和就绪状态，而不是降低完整性检查。
3. 数据传输与 Windows 目标复制是两步。100% 网络字节数不能代替 `EndOperation` 的目标完成回执。队列中某一条“完成”不能证明当前失败的另一条回拖成功。
4. GUI 返回、输入租约、OLE 会话和数据读取有多个独立状态。0.2.9 已修改回切等待 DROP 确认、Grant 期间丢失松手等路径；此次代码复核没有证实它们足以解释或解决全部现场故障。

## 测试证据与原验收问题

本次执行：

```
cargo test -p livedrop-session-core --test session --locked
cargo test -p livedrop-windows --lib native_virtual::tests --locked -- --ignored --test-threads=1 --nocapture
```

结果：会话测试 26 通过、1 个测时测试未运行；真实 Shell/COM 测试 3 通过（其中跨进程测试还启动了一个同名子进程测试）。无测试失败。测试使用临时文件及本机连接；本次未注入系统鼠标键盘事件、未升级或关闭用户应用。

- `return_handoff_released_before_priming_does_not_queue_native_drag` 注入 `fail_prime`，断言安全取消、不排入原生拖放。它是安全测试，不是提前松手成功落盘的证明。
- `release_before_feedback_resolves_target_before_dropping_without_new_press` 从 OLE 回调层开始，不能覆盖 `perform` 之前的入口取消窗口。
- TLS 会话测试与实际 Shell 测试各自通过，仍缺“真实物理鼠标 → 低级钩子 → 两台电脑网络 → 对端 Explorer → 松手 → 返回控制 → 最终目标内容一致”的联合验收。
- 跨进程 Shell 测试确实验证了延迟内容和最终文件字节一致，说明无需将整个 COM 路线推倒重来；它不涵盖所有桌面、窗口、显示缩放及用户操作时序。

## 修复与验收顺序

先锁定正常本机拖出、普通鼠标键盘共享的基线，再对回拖建立独立事务，保存释放和取消原因、每阶段时间，诊断不含文件内容、键盘内容或剪贴板明文。对网络传输完成和目标落盘分别记录状态。对交接前、排队时、首次反馈前、内容未就绪时松手，以及落下后立即回切分别回归。

双机验收必须覆盖双方向：小文件、含空目录文件夹、大文件；同一鼠标拉回；松手立即返回；取消/断开后输入恢复；最后比较目标 SHA-256 并确认源文件保留。没有此证据，不称稳定版、不以增加测试数量代替可用性。

## 官方依据

Microsoft 的 IDataObjectAsyncCapability 明确支持由拖放目标协商后台读取数据；它提供的是异步数据机制，不自动延续跨电脑的 Explorer 会话。

https://learn.microsoft.com/en-us/windows/win32/api/shldisp/nn-shldisp-idataobjectasynccapability
