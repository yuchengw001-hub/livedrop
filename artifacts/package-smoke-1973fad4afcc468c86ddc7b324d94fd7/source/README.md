# LiveDrop · 阶段 0 技术探针

Windows 与 macOS 局域网跨屏协作项目。当前交付是可运行的技术验证程序，**不是已经可用的跨屏产品**。没有桌面 UI、远程输入、剪贴板或文件传输；未进行双机验收。完整阶段状态见 [技术验证报告](docs/phase-0-report.md)。

## 已验证范围

- 本机 Windows 原生屏幕枚举、低级鼠标/键盘钩子、带标记输入注入及 F24 释放状态。
- Windows loopback 上 TLS 1.3 双向证书认证；拒绝未知客户端和服务器；限长协议帧。
- 本机 TCP 关闭、心跳超时、普通错误返回触发真实 F24 释放；注入回切热键后观察系统消息并验证清理后重新注册。
- 坐标映射与回切释放逻辑测试，尚未接入远端输入。
- macOS 原生探针已提供源码，**未在 Mac 编译或运行**。最低支持版本未确定。

## 构建与运行

需要 Rust stable、Windows MSVC Build Tools，或 Mac 上的 Xcode Command Line Tools。依赖版本锁定于 Cargo.lock；本机依赖缓存齐全，已离线构建成功。其他机器首次构建需要下载 crates，之后可加 `--offline`。

```text
cargo build --workspace --locked
cargo test --workspace --locked
cargo run -p livedrop-probe --locked -- inspect
cargo run -p livedrop-probe --locked -- tls-self-test
```

Windows 可运行 `powershell -ExecutionPolicy Bypass -File scripts/verify.ps1`，将检查输出保存到忽略目录 `artifacts/`。这里只为执行仓库本地脚本设置当前进程的执行策略，不更改系统策略或权限。

本机原生交互验证应在普通用户桌面的终端运行，不能用沙箱/服务会话失败结果推断操作系统不支持：

```text
cargo run -p livedrop-probe --locked -- capture
cargo run -p livedrop-probe --locked -- inject-test
cargo run -p livedrop-probe --locked -- keyboard-test
cargo run -p livedrop-probe --locked -- safety-test
```

- `capture` 观察 10 秒，始终放行本机物理输入，只保存类别计数。
- Windows `inject-test` 发送两次极小反向鼠标位移，不点击；系统加速度/屏幕边界可能影响实际位移，不保证像素级回到原位。Mac 发送当前位置的鼠标移动事件。
- `keyboard-test` 另需输入 `TEST`：Windows 发送 F24，Mac 发送 F20 的按下/释放；如果已绑定这些键，可能触发快捷操作，应先关闭相应绑定。
- Windows 专用 `safety-test` 也需输入 `TEST`：验证本机回环 TCP 关闭、心跳超时和普通错误返回后的 F24 原生释放，以及系统 Ctrl+Alt+F10 消息和资源重新注册。没有远端输入指令通道，不代表真实双机断网已验收。
- Windows `Ctrl+Alt+F10` / Mac `Ctrl+Option+F10` 停止探针；Mac 功能键设置可能要求 Fn。每次输入探针最多 10 秒，且不抑制本机物理输入。回切快捷键真人触发仍待验收。
- 输入探针与网络探针相互独立，**网络消息不能触发系统输入**。

## 双机加密探针

详见 [双机验收步骤](docs/real-device-checklist.md)。公钥证书需在可信渠道交换，双方核对完整 SHA-256 指纹并确认；私钥只存在进程内存，退出即丢弃。每次重新运行都重新生成身份，公钥输出路径必须不存在。它是阶段 0 的临时手工信任实验，不是阶段 1 的持久配对系统。

## 验证包与 Mac 脚本

`artifacts/LiveDrop-stage0-windows.zip` 是未签名的 Windows release 探针包，解压后双击 `Run-Probe.cmd`，无需 Rust/Node。它是开发验收工具，不是安装包或正式产品。包含真实依赖许可，不包含原始诊断记录或密钥。

`artifacts/LiveDrop-stage0-source.zip` 是可在 Mac 构建的源码快照。在真实 Mac 解压后运行 `bash scripts/verify-macos.sh`；加 `--native` 可顺序进行权限与原生交互验证。需要 Rust、Xcode Command Line Tools，首次构建需要联网。脚本经过 shell 语法检查，但未在 Mac 运行，不能据此声称支持 macOS。

重新打包命令：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-probe.ps1`；脚本拒绝覆盖旧包，重新生成前应移动旧包留存。源码与依赖许可生成只读取本地文件，原始日志留在忽略目录。

## 项目状态与边界

按用户报告先做 Rust + 原生 API 验证，通过后再决定 Tauri UI。Windows UAC、安全桌面和 macOS 隐私权限不会被绕过。软件不合并操作系统桌面；Finder/Explorer 原生跨机拖放不属于 MVP。应用最低版本、IME、实际 Retina 映射和签名公证均需真实设备证据。

尚未选择项目开源许可证，未添加 LICENSE；发布/复用授权由维护者确定。第三方依赖保留其自身许可，候选与来源见 [技术选型](技术选型.md)。
