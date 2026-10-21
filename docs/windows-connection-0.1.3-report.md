# 0.1.3 连接失败恢复与实机网络诊断

2026-10-17，用户提供两端 0.1.2 截图：顶部一直“正在连接并验证设备身份”，底部已经“连接失败”，连接按钮禁用。当前任务仍为真实 Windows 双机可用性验证，尚未通过。

## 修复

- `engine.rs` 的 TCP 失败分支此前只写错误、没有离开连接中状态；GUI 又按状态文案决定是否禁用重试。现增加独立 `Shared::connecting`，覆盖 TCP、TLS/Hello、会话结束与断开。失败状态与错误同时更新；GUI 按真实标志控制按钮。
- TCP 错误用固定文案区分拒绝连接、超时、网络权限及本机地址不可用，不输出用户输入或远端消息内容。
- 双方同时点击连接时，握手阶段根据已信任证书指纹的稳定顺序保留一个方向；不替换已认证会话，重复连接命令不破坏已连会话。双向认证、证书固定与 Hello 版本校验保持。
- `View::listener` 与设置页实际监听状态对应；网络地址改变时清除。`gui.rs` 文本不变不重绘，静态/只读控件使用不透明背景，处理截图中的文本叠影。
- 修改 `gui/pages.rs`、`tests/session.rs`、版本/锁文件、打包脚本及当前使用说明；未更改输入注入与文件安全底层。

## 验证

工作目录 `E:\Aengt\LiveDrop`，没有 Git 元数据。实际命令：

```powershell
cargo check -p livedrop-windows --offline
cargo fmt --all
cargo test -p livedrop-windows --test session --locked
& scripts/verify-windows.ps1 -Gui
& scripts/package-windows.ps1
& scripts/verify-windows-package.ps1
```

完整最终记录：`artifacts/windows-check-20261017-111755.txt`。格式、Clippy、release、37 项常规测试以及 1 项明确启用的隔离 GUI 测试通过，共 38 项不同测试。两个原生输入/独立剪贴板测试本轮未启用。

新增会话用例验证对端尚未监听时失败后可重试、对端启动后无需重新配对可认证；8 组双端同时连接并发送剪贴板数据，重复连接不会中断已连会话。GUI 回归在私有测试桌面验证真实弹窗的否/是、保存边界，并新增失败后顶部退出连接中、重试按钮恢复。都是本机测试，不是物理双机验收。最初失败用例只接受“拒绝”，Windows 测试环境也可能返回超时，已按这两个合法失败类别验证；未修改系统设置让用例通过。

最终解压包白名单、EXE 哈希、x64/静态 CRT 和真实 GUI 启动退出通过。ZIP：`artifacts/LiveDrop-Windows-0.1.3.zip`。

```text
SHA-256 4CD1BCE386738F70EFE7991EA418B210804E71F81B664A5B71F50CD92F86CCFA
```

## 实际两台设备的现场结果

本机 192.168.9.128:45871：netstat 确认监听。用户提供另一台 192.168.9.190:45871 的 LISTENING 输出，并确认其实际 IPv4 与设置地址一致。

本机对另一台的 TCP 检查先返回拒绝，随后复核超时；ping 到另一台成功（2 ms），ARP 有邻居，局域网直连路由存在。本机当前网络类别 Public；只读查得当前 0.1.2 可执行文件有启用的 Public 入站 Allow 规则。不能由此推断另一台规则，也不能把 ping 成功等同 TCP 服务可达。尚在等待用户反向 Test-NetConnection 的最终 True/False。没有关闭防火墙、增加规则、改网络类别或跳过 TLS。

下一步继续核对实际 TCP 失败原因。保留现场正在监听的进程，不在反向检测期间擅自换进程使检测失真。0.1.3 修复已就绪，但网络问题未解决，暂不宣称物理双机通过。
