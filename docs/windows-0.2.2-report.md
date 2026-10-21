# Windows 0.2.2 文件拖放入口修复与验证

用户现场：0.2.1键盘及鼠标低延迟已改善。开启并保存拖放开关后仍反馈：左→右只过光标，松手后无文件夹；右→左拖文件到边缘不能过去。因此文件原生拖放在现场仍未通过，鼠标能力不能当文件能力的验收。

## 实现

`apps/windows/src/native_drag.rs` 的边缘接收窗口由STATIC标签改为专用LiveDropDragEdgeV1窗口类。旧STATIC窗口会被WindowFromPoint跳过，即使RegisterDragDrop成功，也不能据此假定Explorer能找到它。新窗口通过WM_NCHITTEST返回HTCLIENT，WM_MOUSEACTIVATE返回MA_NOACTIVATE；保持现有细窄边缘区、双端授权、方向和可见性控制，避免抢激活。未改动已经改善的普通鼠标边缘等待、事件合并、TLS立即冲刷等逻辑。

`apps/windows/src/engine.rs` 对收到的Take拖放ID增加与当前准备元数据ID的一致性校验，不能仅因存在任意虚拟文件对象就接收别的拖放请求。`apps/windows/tests/session.rs` 将原目录交接检查扩展为两个方向，分别验证左/右切换参数、目录与空目录、内容校验、鼠标松开事件和源保留，再返回本机。

`native_drag.rs` 新增显式原生回归测试，使用独立子进程和短暂存在的自有测试窗口，不注入键鼠、不操作用户文件。创建旧STATIC窗口并确认被命中查询跳过；新窗口左右两侧均命中；从真实Shell文件数据对象取得合成来源目录，验证DragFiles命令及取消。该测试不是两台设备Explorer连续拖放测试。最初尝试不可见私有桌面，但WindowFromPoint在那里对新旧窗口均返回空，不能区分产品行为；因此改到真实桌面的自有短时窗口做新旧对照，避免把无效测试当证据。编译过程中补齐COLOR_HIGHLIGHT所在命名空间后通过。

`apps/windows/Cargo.toml`、`Cargo.lock`更新0.2.2；`scripts/verify-windows.ps1`加入边缘回归；打包及包检查脚本更新0.2.2。README、用户说明、版本说明、技术选型及进度文件更新，旧包和历史报告保留。

## 验证

执行 `cargo fmt --all`、`cargo check -p livedrop-windows --all-targets`、`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows.ps1 -Native`。

完整日志：`artifacts/windows-check-20261017-151147.txt`。46项常规+8项显式原生/GUI/测量，共54项独立检查通过；fmt、Clippy零警告和release通过。原生F24注入/断线释放、隔离剪贴板、真实Shell目录落盘、异步取消、配对弹窗仍通过。新左右命中测试及双向加密目录会话通过。普通鼠标无新增人为等待。

本机回环测量控制确认p50=2.548ms/p95=3.790ms，鼠标消息p50=2.113ms/p95=3.107ms；只用于观察本机回归，不含物理捕获、LAN、实际注入和显示。用户已确认鼠标体感改善，仍不宣传零延迟。

打包：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-windows.ps1`；包检查：`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows-package.ps1`。交付 `artifacts/LiveDrop-Windows-0.2.2.zip`，沿用静态CRT、五文件白名单、二进制一致性与解压GUI启动检查。未签名。

## 下一步及限制

用户两台都退出旧程序，把新包文件覆盖到各自原程序目录，确认标题0.2.2，保留身份和信任；双方显示拖放已开启且共享启用。各方向先拖一个小文件夹至另一台桌面/普通目录空白处，验证目录、内容、完成状态，再测试大文件和取消/断网。如果仍失败，按提示阶段继续查，不能宣布原生拖放已完成。遇卡住先松开左键、Ctrl+Alt+F10回本机。

当前仍先传元数据、后台完整缓存与校验后提供内容；非所有软件支持异步虚拟文件，目录出现不等于完成。8GiB/2048条目等实验限制保留。没有绕过系统权限、默认自动授信或开放公网。Mac后置。

依据：[Microsoft WindowFromPoint](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-windowfrompoint)、[WM_NCHITTEST](https://learn.microsoft.com/en-us/windows/win32/inputdev/wm-nchittest)。静态窗口被跳过已由本机原生新旧对照确认；修复能否解决现场两个方向的全部症状仍须实机验收。
