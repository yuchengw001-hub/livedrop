# 阶段 0 技术验证报告

2026-10-17 · 交付版本 0.0.1 · **阶段 0 部分验证完成，尚未达到双机验收门槛**。

## 结论

Windows 原生钩子、鼠标/键盘注入、屏幕信息和 Rust 加密通道已有本机运行证据。本轮继续验证了本机 TCP 关闭、心跳超时及普通错误路径后的 F24 原生释放，系统紧急热键消息及清理后重新注册。当前具备继续做真实 Mac / 双机可行性试验的基础；不足以承诺 Windows + macOS 产品已可用。macOS 源码未编译、未运行，签名/公证未执行。阶段 1 尚未开始。

## 环境检查与依赖

初始目录为空且非 Git 仓库。Windows NT 10.0.26200.0，Rust/cargo 1.99.0，唯一目标 x86_64-pc-windows-msvc；Node/Git 可用。MSVC 链接与 ring 原生构建已通过。两块显示器范围分别为 (0,0)-(3840,2160)、(3840,0)-(7680,2160)，DPI 查询均为 192。

没有可访问的真实 Mac、Apple SDK、签名证书或公证凭据，不能生成真实 macOS 运行结果。CI 工作流已写好但没有远端仓库，**没有声称 CI 已运行**。

依赖版本由 Cargo.lock 固定；rustls 仅开启 TLS1.3/ring，不接受未认证客户端，不使用跳过验证的 verifier。候选和许可证见 [技术选型](../技术选型.md)，实施顺序与风险见 [计划](implementation-plan.md)。

## 已实现并验证

| 项目 | 证据 | 范围 |
| --- | --- | --- |
| Windows 屏幕与 DPI 查询 | inspect 成功，返回上述双屏数据 | 当前本机配置，未证明多显示器跨屏控制 |
| Windows 鼠标钩子与注入 | SendInput 两次极小相反位移，tagged_mouse=2 | 原生捕获/注入可观察，不代表实际应用交互验收 |
| Windows 键盘钩子与注入 | F24：tagged_keyboard=2，down=1，up=1；GetAsyncKeyState 检查通过 | 单键本机测试；IME/组合键待测 |
| 注入回流过滤 | 捕获按 Windows injected 标志分支，自己的标记只计入诊断，不进入物理输入计数 | 无网络输入转发器，不能宣称产品输入回环已端到端验证 |
| 会话授权与释放 | 模型单测；本机回环 TCP EOF、心跳超时实际调用 SendInput 释放 F24；普通错误路径守卫清理 | 仅本机受控测试，不代表真实双机网络断开或全部按键/鼠标键验收 |
| 紧急热键与清理 | 注入 Ctrl+Alt+F10，观察真实系统 WM_HOTKEY，检查修饰键释放；销毁后再次注册成功 | 自动注入验证，不代替真人物理触发；F12 因微软保留给调试器而弃用 |
| 坐标映射 | 分辨率变换、边界、负原点、无效参数测试 | 数学逻辑；真实 Windows/Mac HiDPI 单位转换待验 |
| 加密与双向身份 | 本机 TCP 上 TLS1.3 mTLS ping/pong；未知证书因 InvalidCertificate 被拒绝 | 本机回环，不是两台真实设备 |
| 临时手工信任 | 双 CLI 完整指纹确认；错误确认、损坏/超长证书、自配对拒绝；公钥输出不覆盖已有文件 | 不是短码配对 UI、持久信任、密钥安全存储或撤销系统 |
| 协议边界与超时 | 限长 1024、空/截断帧、ALPN/固定证书、停滞/慢速发送测试 | 接入后整个握手与交换共用 5 秒期限；accept 30 秒；只允许固定 probe ping/pong |

输入探针始终放行物理事件，网络探针与输入探针相互独立。测试只输出平台状态、公开证书指纹和事件类别计数；不记录键盘内容、剪贴板明文或文件内容。自动检查 transcript 是本地开发证据，含开发路径，忽略提交；不是产品脱敏诊断包。

## 执行命令与结果

环境命令：`Get-Location`、`rg --files`、`Get-ChildItem -Force`、`Get-Command`、`rustc --version`、`cargo --version`、`rustup show`、`git status --short`。Git 报非仓库是初始状态检查结果。

最终自动检查由 `scripts/verify.ps1` 实际运行：

```text
cargo fmt --all -- --check                                PASS
cargo clippy --workspace --all-targets --locked -- -D warnings PASS
cargo test --workspace --locked                           PASS: 17 tests
cargo build --workspace --locked                          PASS
cargo run -p livedrop-probe --locked -- inspect             PASS
cargo run -p livedrop-probe --locked -- tls-self-test        PASS
```

17 个测试：input-core 4 个、transport 9 个、CLI 集成 4 个，无忽略项。新增真实 TLS 握手拒绝“无客户端证书”和“错误 ALPN”测试。`cargo test --workspace --offline --locked` 和离线 release 构建也已成功。

本地完整 transcript：`artifacts/verification-20261017-095421.txt`。文件名采用执行主机的时钟，仅作文件标识，不作为用户所在时区的测试时间声明。

原生输入命令（在执行沙箱外的正常交互桌面，不提升应用管理员权限）：

```powershell
cargo run -p livedrop-probe --offline -- inject-test
# Exit 0: physical_mouse=0 physical_keyboard=0 tagged_mouse=2 tagged_keyboard=0

'TEST' | .\target\debug\livedrop-probe.exe keyboard-test
# Exit 0: physical_mouse=0 physical_keyboard=0 tagged_mouse=0 tagged_keyboard=2
#         tagged_key_down=1 tagged_key_up=1

'TEST' | .\target\release\livedrop-probe.exe safety-test
# Exit 0: EOF / timeout / ordinary error -> native release observed
#         injected Ctrl+Alt+F10 -> WM_HOTKEY observed; re-register successful
#         tagged_key_down=6 tagged_key_up=6, final tested keys up
```

本机没有观察到物理输入事件计数，不能把注入回读当作真人操作测试。F24 测试采用一次性的本地测试确认，未输入文本内容。

release 原生安全验证记录：`artifacts/native-safety-release.txt`。测试不强杀进程，不能承诺进程被强杀或系统崩溃后的释放。安全测试需要正常交互桌面，沙箱内不作为输入能力的验收环境。

## 验证中发现并处理的问题

1. 沙箱内钩子安装返回 Win32 error 5；在正常交互桌面运行安装成功。没有把沙箱失败标为系统不支持，也没有要求绕过 UAC。
2. 零位移 SendInput 返回成功但未被钩子观察，测试判失败；改为两次极小相反位移且禁用合并后观察到两次标记事件。没有把 API 返回成功当作完整证据。
3. Windows 接受连接继承非阻塞状态，最初 TLS 握手失败。最终使用有明确读写语义的非阻塞封装，并由单一截止时间约束全部握手/消息操作。
4. 从克隆套接字调用 shutdown 未及时打断本机阻塞 recv，超时测试失败。已移除该方案，最终停滞和慢速发送两个用例通过。
5. 编译类型错误和 Clippy 切片建议均已修正；最终静态检查零警告。
6. 微软明确保留 F12 给调试器；默认紧急热键已改为 Ctrl+Alt+F10（Mac 对齐 Ctrl+Option+F10），并验证了系统消息与资源清理。[官方依据](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey)

## 有限制 / 待验证 / 不可承诺

- **有限制**：Windows 输入受 UIPI、安全桌面、会话隔离等影响；macOS 输入受 TCC、Secure Input 和应用签名身份影响。遇到限制应显示原因与回切，不绕过权限。
- **待验证**：Mac 编译与链接；辅助功能/输入监控的申请、授权后和撤销后的行为；事件 tap、注入和退出清理；真实双机加密互认与断网释放；系统睡眠；真人紧急热键；Retina/缩放与修饰键/IME。
- **待验证**：Developer ID、Hardened Runtime、公证与最终 .app 权限身份。当前没有签名、公证、安装包，Mac 最低系统版本未定。
- **不可承诺**：控制登录界面/UAC 安全桌面/全部受保护窗口、合并系统桌面、Finder/Explorer 原生拖放跨设备延续、未经测试的操作系统兼容性。
- **尚未实现**：Tauri UI、mDNS、短码配对、平台安全存储、持久撤销、真实远端输入、剪贴板、文件传输和产品诊断导出。其专门测试在相应阶段实现，不填造通过结果。

## 本次新增文件

- `Cargo.toml`、`Cargo.lock`：三成员 workspace 与依赖锁。
- `apps/probe/Cargo.toml`、`src/main.rs`、`src/windows.rs`、`src/macos.rs`、`tests/pairing_cli.rs`：原生/TLS 命令与双进程测试。
- `crates/input-core/Cargo.toml`、`src/lib.rs`：安全会话模型与坐标映射。
- `crates/transport/Cargo.toml`、`src/lib.rs`：TLS、指纹、帧限制、截止时间与测试。
- `scripts/verify.ps1`（UTF-8 BOM）、`.github/workflows/check.yml`、`.gitignore`：本地检查、待运行 CI、产物忽略。
- README、实施计划、本报告、真实设备清单、技术选型、痛点目标、测试清单、演示脚本、进度与决策。
- 本轮续做：`scripts/verify-macos.sh`、`run-probe.ps1`、`Run-Probe.cmd`、`generate-notices.ps1`、`package-probe.ps1`、`docs/windows-probe-guide.md`：Mac 验证脚本、Windows 原生菜单与验证包、依赖许可整理。Mac 脚本仅做 shell 语法检查，不是 Mac 实测。

所有文件均为新建，没有覆盖已有业务文件。未创建 Git 提交或远端仓库；项目许可证留待维护者决定。

## 下一步

先在一台真实 Mac 执行 [验收清单](real-device-checklist.md)，记录系统/硬件/权限与结果，再与当前 Windows 互换客户端/服务端角色完成双机探针。固定应用身份并验证签名与分发路线后决定 Tauri 接入。阶段 0 门禁通过后，阶段 1 才开始设备发现、持久身份、短码配对和撤销。

## 本轮打包验收补记

`powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/package-probe.ps1` 已生成 Windows release 工具包与源码快照。`scripts/verify-package.ps1` 在 Windows PowerShell 5.1 实际执行通过：检查包内无开发日志/密钥/证书；解压后经实际 CMD 菜单运行 inspect 和 tls-self-test，正常退出；EXE 与已测试 release SHA-256 一致；解压后的源码在独立目录 `cargo check --workspace --locked --offline` 通过。Mac 脚本 `bash -n scripts/verify-macos.sh` 通过，未声称在 Mac 执行。

- Windows 包：`artifacts/LiveDrop-stage0-windows.zip`，SHA-256 `237F0DE5342C148F99455D6B5F3C038A47C88FF69A23607EE77CB02E03B41ACA`。
- 源码快照：`artifacts/LiveDrop-stage0-source.zip`，SHA-256 `4704DF0A2A669457414860B27CF2E177214C3CAD7A1ABCAB5C988182ABDF429B`。
- 原生恢复证据：`artifacts/native-safety-release.txt`；自动检查：`artifacts/verification-20261017-095421.txt`。

Windows 包包含 EXE、ASCII/CRLF CMD、UTF-8 BOM PowerShell 菜单、使用说明和实际依赖的许可文本。没有签名，没有正式安装器。源码快照在最后解压 QA 前生成，代码与已验收版本相同，最后 QA 结论保存在工作区本报告。
