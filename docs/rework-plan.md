# LiveDrop 分阶段实施计划（2026-10-17）

## 基线
- 路径：E:\Aengt\LiveDrop；当前目录无 .git，分支/提交/未提交状态无法取得。
- 修改前备份与 SHA-256：artifacts/rework-baseline-20261017-105034/。
- Rust/Cargo 1.99.0；锁定依赖；cargo test --workspace --locked --offline：35 通过、2 原生测试忽略、0 失败。
- 不运行输入注入/剪贴板原生测试来冒充双机验收；用户有第二台 Windows 和 Mac，可在交付构建后配合。

## 文件级计划
1. apps/windows/src/protocol.rs、engine.rs：明确双方布局与输入授权确认；按会话版本确认，冲突不启用控制；保留 mTLS、配对指纹、租约与释放路径。协议变更会明确要求两端同一构建。
2. apps/windows/src/workflow.rs（新增）、gui.rs：统一页面状态；欢迎→配对→左右布局→连接/暂停/错误；主操作随状态变化；高级诊断折叠；文件发送保持原有命名和功能。布局按客户区计算并支持滚动、分数 DPI 和键盘导航。
3. apps/windows/tests/session.rs 与新状态/布局单元测试：复用 loopback 仿真桌面，检查授权、布局冲突、迟到确认和安全收回；结果仅标模拟/loopback。
4. apps/windows/src/native.rs：保留按键释放后切换的保护；核对紧急热键注册与输入账本，不将鼠标长按直接当文件拖放。
5. docs/rework-validation.md、docs/windows-user-guide.md、进度与决策.md、技术选型.md：记录实际命令/退出码、支持范围、未测项与双机操作步骤。
6. 原生文件拖放：独立 OLE 原型里程碑。先验证 IDataObject/IDropTarget/DoDragDrop、异步传输与目标提交；不将窗口拖入发送/边缘发送改名为跨机原生拖放。
7. Mac：当前仅 apps/probe/src/macos.rs 探测；独立客户端里程碑，真实权限由用户明确授予。

## 检查和交付
- 在本目录运行 cargo fmt --all -- --check、cargo clippy --workspace --all-targets --locked --offline -- -D warnings、cargo test --workspace --locked --offline、cargo build -p livedrop-windows --release --locked --offline；分别保存日志和退出码。
- 当前工具没有原生桌面操作/截图通道；源码布局检查不等于 100/125/150/200% 实窗截图通过。缺失证据标未测。
- 不发布、不上传、不推送；不覆盖旧截图和旧发行包；可运行构建交付本地产物与哈希。
- Windows 两台单显示器物理验收、中文 IME、跨边缘文件目标落点、Mac 互通在真实操作前一律标未测/不支持。
