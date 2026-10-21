# Windows 0.2.4：受控电脑回拖与拖动图标

用户现场证据：0.2.3 本机文件可以拖到另一台，但跨屏后的跟随图标消失；同一个鼠标控制对方时无法把对方文件拖回来。前者缺少接收端视觉反馈，后者是控制租约的返回逻辑先于远端 OLE 载荷交接。

## 实现

- `native.rs`：双方同意原生拖放且物理左键按住时，保留远端输入，把坐标送到远端边缘载荷入口；正常空手回切仍立即返回。
- `native_drag.rs`：受控 RECEIVING 状态也允许边缘读取真实 CF_HDROP，要求认证会话的左键按住。本地回拖 OLE 源使用本机物理按钮状态，跨屏发送仍使用认证输入状态。增加不激活、不捕获输入的类型图标/名称浮标，随反馈更新位置并在退出时销毁。
- `engine.rs`、`protocol.rs`：元数据关联原控制租约，回拖只允许原物理鼠标控制端接收。源端取消原拖动、释放注入状态，退役原租约；本地原生拖放承担目标位置。旧租约输入不能再注入。协议 v3，双方必须 0.2.4。
- `apps/windows/Cargo.toml`、`Cargo.lock`：0.2.4；启用 Windows Shell 图标所需的已有 windows crate 特性。没有引入新的第三方依赖。
- `apps/windows/tests/session.rs`：双向受控目录回拖（真实加密传输/磁盘，输入与桌面由 MemoryDesktop 代替）、退役后输入、空目录/内容/源文件保留、回拖断开取消。
- 原生检查：左右边缘命中、受控状态下真实 Shell IDataObject 进入、物理按钮结束条件、浮标可见/透明不激活/销毁、Windows Shell 实际异步目录落盘。

## 命令与结果

`cargo fmt --all`、`cargo check -p livedrop-windows --all-targets`、定向 session 测试用于迭代。最终 `powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows.ps1 -Native` 完整通过，日志 `artifacts/windows-check-20261017-154254.txt`。fmt、Clippy -D warnings、workspace 测试和 release 均通过。50 常规加 8 显式原生/GUI/本机测量，共 58 项独立检查；子进程包装输出不重复计数。

## 限制与下一步

只确认本地路径的测试证据，不能把 MemoryDesktop 会话测试当真实双机完整验收。需两台升级后，用同一个鼠标依次完成本机→对方、对方→本机，核对目标内容和空目录、源文件保留，再试取消和断开。跨屏浮标是通用文件/文件夹类型图标加名称，不传源电脑的缩略图。跨边缘前的读取/元数据交接有耗时，不承诺零延迟；文件大小、数量、网络和磁盘仍决定后台复制速度。

保留 TLS 1.3 双向身份验证、显式输入及拖放授权、紧急返回、限长/路径/内容校验。不控制高权限安全界面。沿用原本虚拟文件缓存及实验限制，仍需目标接受异步 Windows 拖放。
