# Mac 与 Windows 互通：实施边界与第一阶段

2026-10-17。用户要求保留Windows已提到的全部功能，不将阶段0探针当成Mac成品。客户无需逐个型号定制。

## 目标与兼容范围

计划提供Apple silicon arm64和Intel x86_64原生构建，并在依赖都可用时合并Universal应用；最低macOS版本以SDK部署约束和实际验收确定，不先宣传全版本兼容。Apple官方通用二进制说明：https://developer.apple.com/documentation/apple-silicon/building-a-universal-macos-binary 。这是构建方式，不是“所有Mac都测试通过”的依据。

第一台由用户图片确认的测试设备：MacBook Air M1（2020），16GB，macOS Tahoe 26.6.2，内建Retina 2560×1600。仅记录测试必需信息，不记录个人名称或序列号。Intel和其他macOS版本还需要相应环境测试。

最终验收必须覆盖：

| 功能 | 共用部分 | Mac原生工作/验收 |
| --- | --- | --- |
| 安全配对与连接 | TLS1.3 mTLS、指纹核对、信任撤销、心跳、消息限制 | Keychain保存身份、配对/权限状态UI、网络许可 |
| 双向鼠标/键盘 | 业务租约、边缘/断线保护、按下状态释放 | CGEventTap与CGEvent注入、物理/注入过滤、Retina坐标、修饰键/IME、可靠紧急返回 |
| 纯文本复制粘贴 | 方向、序列、重试、去环 | NSPasteboard读写、用户新内容优先 |
| 文件与文件夹 | 分块、SHA-256、归档、路径/类型限制、取消 | 普通发送面板、接收目录、APFS大小写/Unicode和安全路径 |
| 文件右键复制粘贴 | 双方单独授权、后台文件同步与就绪发布 | Finder复制的fileURL/剪切语义，接收后发布本机fileURL；不能把CF_HDROP直接给Finder |
| 原生拖放及同一鼠标回拖 | 载荷/目录描述、文件内容、控制交接 | NSDraggingSession/NSFilePromiseProvider等AppKit机制，跨边缘载荷获取、落点/取消与图标；不得把Win32 OLE直接复用为Mac实现 |
| 分发 | 核心版本与协议兼容 | .app/DMG、稳定Bundle ID、两种架构、Developer ID签名/公证及权限持久性 |

鼠标跨屏与Finder/Explorer文件拖放分别实现和验收。目标包含全部功能，但尚未验证的系统能力不提前宣传；文件面板保持可用，不把探针冒充客户端。不绕过辅助功能、输入监控、Windows UAC或系统安全界面。

## 当前环境与本轮实作

当前执行端只有Windows、MSVC和Rust，安装的Rust目标只有x86_64-pc-windows-msvc；未发现Swift或Xcode。用户提供图片并不等于获得Mac执行环境。无法在此验证Mac AppKit、TCC权限、Finder、Apple SDK链接或公证。

已经把生产业务模块从apps/windows/src移动到crates/session-core：engine、protocol、link、files、bundle、virtual_files、diagnostics。Windows前端通过原路径re-export引用同一个核心，没有复制一份独立Mac协议。32项共用核心与会话测试随迁，包含加密、输入释放、文本去环、文件断点续传、路径保护、目录与文件剪贴板/回拖状态逻辑；它们不会证明Mac原生输入或Finder行为。

Windows原生输入、OLE、DPAPI、界面继续在apps/windows。核心默认设备名/主目录按平台选择，未给Mac保留Windows的USERPROFILE默认路径。协议仍v4，未更改或覆盖已发出的0.2.5 ZIP，也没有关闭用户当前程序。

CI增加Apple silicon与Intel的共用核心编译目标；macOS现有任务会运行迁入的会话测试。当前无已执行远程CI证据，不能把工作流文件当Mac编译通过。scripts/verify-macos.sh明确排除Windows前端，先验证共用核心和原生阶段0，明确不是完成客户端。

## 阶段与通过条件

1. 当前：共用核心整理，Windows完整回归，保留现有交付包。
2. 在真实Mac上验证现有阶段0输入/权限/显示探针及共用核心，输出已验证/受限/不可承诺报告。探针不算产品。Mac构建环境需要Xcode命令行工具与Rust，这是开发机要求，不要求客户安装。
3. Mac实际客户端：原生权限引导、配对、连接、鼠标键盘、剪贴板、文件队列及Keychain。必须使用与Windows相同生产会话，不能只做按钮演示。
4. Finder文件复制粘贴、原生拖放与同鼠标回拖逐项接入和双向真实验收，测试文件内容、空目录、取消、网络中断和源保留。
5. 两种架构构建与运行、兼容版本矩阵、.app/DMG和签名公证；未签名时如实标注。

在第2步没有实际Mac结果前，不宣布Mac端可用，不生成只有Windows程序或探针改名的Mac交付包。
