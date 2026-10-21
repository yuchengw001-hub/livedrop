# 开发与验证

当前优先 Windows 11 x64。Rust stable、MSVC Build Tools、Cargo.lock；原生客户端在 apps/windows。先阅读 SECURITY.md 和 docs/windows-development-report.md，保留用户明确授权、回切/释放、身份认证及字段校验边界。

修改后运行 `scripts/verify-windows.ps1`。显式的原生输入/隔离剪贴板测试用 `-Native`，在正常用户桌面执行；不得把沙箱限制当平台兼容结论。协议、剪贴板去环、网络丢失和文件路径/续传变更必须有对应测试。原生交互测试不得覆盖用户剪贴板或在未授权设备注入输入。

新机器验收结果记录实际 Windows 版本、方向、屏幕布局、缩放、网络条件和应用/IME，不以虚拟适配器测试冒充物理双机。发布包用 scripts/package-windows.ps1，解压检查用 scripts/verify-windows-package.ps1，不打包身份、日志、证书、用户文件或开发目录。

不提交密钥、签名证书或个人路径。项目开源许可证由维护者确定后再公开发布，不自行宣称已签名或已公证。
