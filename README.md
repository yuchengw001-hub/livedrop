# LiveDrop Windows 0.2.13

0.2.13 是初始化取消保护及分段诊断回归包：移除拖放预览的同步 Shell 图标查询，初始化后再次校验任务有效性，取消的任务不再进入新拖放循环。本机完整回归通过，但 0.2.12 的实机长时间等待尚未确认唯一根因，不能视为双机稳定版。详见[本次报告](docs/windows-0.2.13-report.md)。

Windows 双机局域网协作桌面客户端：左右跨屏鼠标、键盘跟随、纯文本剪贴板和文件传输。当前是 **Windows 11 x64 早期内测版**，不再是阶段 0 探针；Mac 后接。

![真实 Windows 客户端窗口](docs/images/windows-0.1.1-home.png)

历史 0.2.9 对照与限制见[上次报告](docs/windows-0.2.9-report.md)。

## 直接运行

解压 `artifacts/LiveDrop-Windows-0.2.13.zip`，双击 **LiveDrop.exe**。线协议仍v4，可与0.2.5–0.2.9连接；本次建议两端都更新到0.2.13。0.2.4及更早不能混用。退出后覆盖原程序目录，保留原配置和身份。无需Rust/Node，普通用户权限运行。程序未签名，尚无正式安装器。

双方选择本机 LAN IPv4，交换配对码，核对完整 SHA-256 后确认信任，任选一端连接。连接后配置对方在左/右侧，双方点击“开始共享鼠标键盘”。高级选项放在设置页。**Ctrl+Alt+F9 切换，Ctrl+Alt+F10 回本机**。剪贴板默认手动，可改双向；文件选择多文件或拖入窗口，接收默认询问。

完整步骤、权限、数据位置和排查见 [使用说明](docs/windows-user-guide.md)，本次界面改版见 [0.1.1 改版报告](docs/windows-ui-0.1.1-report.md)，底层能力证据与限制见 [Windows 交付报告](docs/windows-development-report.md)。

## 当前能力

| 功能 | 实现 |
| --- | --- |
| 安全连接 | TLS1.3、mTLS、固定证书、双方确认信任、DPAPI 加密保存、可撤销 |
| 跨屏输入 | Win32 全局钩子、扫描码/按键/鼠标注入、左右边缘、热键、夺回、断线释放 |
| 文字剪贴板 | Unicode、手动/单向/双向/关闭、限长、哈希/序号、去环、重复复制、忙时重试 |
| 文件 | 多文件队列、分块、进度/速度、取消、前缀核验续传、SHA-256、同名保留与路径保护 |
| 界面 | 原生桌面窗口、分步连接页、屏幕示意、明确控制浮条、暂停与断开、文件选择/拖入、接收确认 |

本机真实 TLS/磁盘业务会话通过；Windows 原生鼠标/按键和独立剪贴板读写已实际执行。**仍没有两台物理 Windows 的完整验收证据**，真实双机边缘、应用/IME、Wi-Fi/睡眠与复杂多屏组合待现场测试。

手动配对码/IP；不含 mDNS、自动重连、图片剪贴板、托盘、开机启动、自动更新或 Mac。不会绕过 UAC/登录屏幕。设置中的原生跨屏拖放实验需双方单独授权并保存，仅复制本地普通文件/文件夹；目标由 Windows 拖放决定。目录出现不代表复制完成，大文件/大量小文件受网络及磁盘速度限制。

## 开发

生产会话核心位于`crates/session-core`，Windows前端复用该核心；Mac仍在接入准备阶段，尚无可用Mac客户端。第一台测试环境为用户提供的M1/macOS 26.6.2，产品计划覆盖Apple芯片和Intel，不按客户型号定制。实施及实际验证边界见[Mac互通计划](docs/macos-product-plan.md)。

Rust stable + Windows MSVC Build Tools；Cargo.lock 固定依赖，Windows x64 静态 CRT。首次构建需下载依赖，本机可离线构建。

```powershell
cargo run -p livedrop-windows --bin LiveDrop --locked
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows.ps1 -Native
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-windows.ps1
```

`-Native` 在正常用户桌面主动验证鼠标/F24 安全释放和隔离剪贴板。运行身份存于当前用户 LocalAppData 的 DPAPI 加密文件；开发证据在忽略目录 artifacts。不记录键盘文字、剪贴板明文或文件内容。打包脚本拒绝覆盖已有包。

`apps/windows` 是当前客户端；`apps/probe` 和基础 crates 保留阶段 0 验证。历史 [阶段 0 报告](docs/phase-0-report.md) 不代表当前功能。项目开源许可证待维护者决定，第三方依赖许可随包提供；未完成在线漏洞数据库审计或签名发布。
