# Windows 0.2.0 开发与验证报告

用户现场已确认 0.1.3 鼠标互控可用，但边缘切换和持续移动都有延迟，并要求键盘输入、文件夹连续跨屏拖放，以及先显示目录、后台补内容。本次实现面向 Windows；Mac 不在本轮交付中。

## 修改

- `apps/windows/src/native.rs`、`engine.rs`：保留真实扫描码输入与按键释放，合并连续移动但在键盘、按钮或滚轮前冲刷移动；轮询由 2ms 降到 1ms。提供快速 60ms/标准 150ms/防误触 250ms，旧设置保留。网络 RTT 探测每两秒，不冒充端到端光标延迟。
- `native_drag.rs`：真实 OLE 边缘 DropTarget 从源 IDataObject 的 CF_HDROP 获取项目。保持按住左键，远端原生循环就绪才授予输入；远端选择真实落点。仅 COPY，源文件保留；普通切换仍拒绝带按键，拖放例外需双方单独授权。
- `bundle.rs`、`virtual_files.rs`、`native_virtual.rs`：先传经过限长/路径校验的目录元数据，再打包、加密传输、整体及逐文件 SHA-256 校验、展开到私有缓存。Windows FileGroupDescriptorW 可先返回名字、结构、大小；FileContents 在异步复制线程等待已校验内容并提供 IStream。同步 UI 读取未就绪内容立即返回 E_PENDING；取消/断线唤醒后台读取。目标是否及何时显示目录由实际 Shell 行为决定，尚待两台设备确认。
- `protocol.rs`：v2 严格消息校验，增加拖放授权、元数据、就绪、放置、结果及 RTT 消息；旧版不得混用。未取消双向认证、固定证书或显式输入授权。
- `gui.rs`、`gui/pages.rs`：保留简化页面，新增速度选项、拖放授权和明确后台状态；队列含大小/进度/速度。设置默认不授权原生拖放。后台复制时仍可返回本机；暂停、撤销或断开会取消。
- `tests/session.rs` 和单元/原生测试：验证授权边界、实际文件夹树、空目录、Unicode、源保留、异步先元数据后内容、取消与目录变化拒绝、移动/键盘顺序、网络 RTT。`scripts/verify-windows.ps1` 加入原生 COM 检查，打包与包检查脚本更新 0.2.0。

## 执行与结果

`cargo fmt --all`，`powershell -NoProfile -ExecutionPolicy Bypass -File scripts/verify-windows.ps1 -Native`：最终通过，日志 `artifacts/windows-check-20261017-115553.txt`。44 项常规测试、5 项显式原生/GUI 检查，共 49 项独立测试通过。Clippy 零警告、release 构建通过。隔离剪贴板未读取/覆盖用户剪贴板；F24 实测经过认证会话注入并在断开后释放。最终补充保存/续传失败时取消异步等待，再重跑全部检查。

最初普通沙箱 DPAPI 测试因用户保护环境失败，移到当前用户环境通过；首次完整检查发现一处多余 u32 转型的 Clippy 警告，修复后全部重跑通过。早期中间版本的通过记录不当作最终结果。

## 边界与待验收

新原生拖放尚未两台物理 Windows 实测，属于实验实现，不能宣称原生拖放已全面可用。用户现场早先鼠标互控成功不等于本版拖放、键盘/输入法或延迟验收。需两端完整升级，先试普通记事本键盘输入，再试小文件及含空目录的文件夹，最后测试大文件、取消、断网、同名冲突。不能只凭本机 COM/会话测试通过宣称用户目标全部完成。

目录先出现改善反馈，不减少数据量。当前全包校验后才交付文件流，尚非逐文件边收边读；大文件必须等待网络、磁盘和校验。缓存有额外空间成本，手动清理须等目标复制结束并退出。部分目标不支持异步，可能拒收；断线/取消可留下目标部分目录，应用显示失败，不伪称原子完成。上限 8 GiB/2048 条目/32 层/100 根项目；具体路径/元数据限制见用户说明。不绕过 UAC/登录界面，不请求不必要的管理员权限。

采用 Microsoft 官方异步 Shell 方案，新增 windows/windows-core 0.61 系列依赖（MIT/Apache-2.0，许可随包生成）；参考 [Shell 数据交换场景](https://learn.microsoft.com/en-us/windows/win32/shell/datascenarios)、[IDataObjectAsyncCapability](https://learn.microsoft.com/en-us/windows/win32/api/shldisp/nn-shldisp-idataobjectasynccapability)、[DoDragDrop](https://learn.microsoft.com/en-us/windows/win32/api/ole2/nf-ole2-dodragdrop)。没有复制第三方 KVM 项目代码。
