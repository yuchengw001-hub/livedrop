# 阶段 0 真实设备验收

此清单未勾选项没有测试证据。不要将测试程序的 PASS 等同于整个产品支持。

## Windows 本机

- [x] 编译、屏幕枚举、DPI 查询成功；本机两块 3840×2160，DPI 查询返回 192。
- [x] 正常桌面下两次标记鼠标注入被低级钩子回读。
- [x] F24 按下/释放各回读一次，GetAsyncKeyState 检查未保持按下。
- [x] 本机 TCP EOF、心跳超时和普通错误路径下，F24 原生释放被回读，最终状态为抬起。
- [x] 注入紧急热键产生真实系统 WM_HOTKEY，修饰键释放；清理后可重新注册钩子与热键。
- [ ] `capture` 时手动移动鼠标、按键，类别计数增长，日志不含键值或文字。
- [ ] 手动按 Ctrl+Alt+F10，10 秒前结束且退出码非零，随后再次运行可注册快捷键。
- [ ] 对用户实际应用验证注入效果；提升权限窗口/UAC/登录界面只记录限制，不尝试绕过。
- [ ] 睡眠唤醒、退出与热键冲突；双显示器返回、不同缩放/旋转的实际坐标。

## Mac 编译与权限

在目标 Mac 安装 Xcode Command Line Tools 与 Rust。保留 `sw_vers`、`uname -m`、Rust 版本和显示器信息，分别记录 Apple Silicon/Intel、实际系统版本，不能推出未测试系统的最低支持版本。

可运行 `bash scripts/verify-macos.sh` 自动执行构建和非交互检查，加 `--native` 依序完成授权引导与交互探针。脚本在本机仅通过 bash 语法检查，尚无 Mac 执行证据。macOS 的 `safety-test` 暂未实现，命令会明确拒绝，不套用 Windows 的通过结果。

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo build --workspace --locked
./target/debug/livedrop-probe inspect
./target/debug/livedrop-probe request-permissions
open 'x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility'
open 'x-apple.systempreferences:com.apple.preference.security?Privacy_ListenEvent'
```

系统设置深链接以实际 macOS 行为为准；失败时手动进入系统设置 → 隐私与安全性。CLI 权限可能归属启动它的终端。用户必须亲自授权；不以 sudo、关闭 SIP 或修改 TCC 数据库解决。

- [ ] **先在未授权状态**：`inspect` 正确显示 false；capture/inject-test/keyboard-test 拒绝执行。
- [ ] 授权辅助功能与输入监控，必要时重启启动终端/程序，再运行 inspect 确认。
- [ ] `capture` 的主动型 event tap 创建成功；手动输入产生类别计数，物理事件正常传递。
- [ ] `inject-test` 的带标记鼠标事件可观察；`keyboard-test` 输入 TEST 后 F20 的按下/释放可观察，系统无遗留按下。
- [ ] Ctrl+Option+F10 可停止，功能键模式需要 Fn 时记录；本机物理输入始终可用。
- [ ] 运行中撤销权限或 event tap 被禁用时停止；退出后不残留 tap。
- [ ] Retina 像素/逻辑尺寸、负坐标、外接屏、不同缩放；记录 Core Graphics 坐标约定。
- [ ] Secure Input、受保护界面、睡眠唤醒等失败如实归类，不能宣称控制登录窗口。

## 双机加密连接

两台机器均构建同一版本。例：Windows 地址 `192.168.1.10`，端口 `45871`，请替换为实际 LAN 地址。选用未存在的 .der 输出名；每次启动产生新身份，不可复用上次公钥。只交换公开 .der 文件，不需要复制任何私钥。

Windows 终端：

```powershell
.\target\debug\livedrop-probe.exe tls-listen 192.168.1.10:45871 windows-public.der mac-public.der
```

Mac 终端：

```sh
./target/debug/livedrop-probe tls-connect 192.168.1.10:45871 mac-public.der windows-public.der
```

1. 两端都停在公钥已写入的提示，使用可信渠道交换 .der 到各自工作目录。
2. 先 Windows 按 Enter，查看 peer 指纹，与 Mac 屏幕打印的 own 指纹逐字核对。键入 `CONFIRM 完整64位指纹`。
3. Windows 显示 Listening 后，30 秒内 Mac 按 Enter，查看 peer 指纹，与 Windows own 指纹核对并完整确认。
4. 双端均输出 PASS。TLS 身份和 ALPN 在应用消息前验证，应用帧上限 1024 字节；建连限时 5 秒，握手+交换共用 5 秒期限。此次只交换固定 ping/pong。
5. 互换 listen/connect 角色重做。防火墙只按需允许所选私有网络地址/端口，不开放公网映射、不关闭系统防火墙。

- [ ] Windows listen → Mac connect 双向认证成功。
- [ ] Mac listen → Windows connect 双向认证成功。
- [ ] 错误确认、不确认、未知/被替换公钥失败，无远程输入能力。
- [ ] 建连时断网、对端退出、等待连接超时，都明确失败并退出。
- [ ] Mac 若出现本地网络隐私提示，记录授权前/后行为，不绕过权限。

## 签名与分发验证（待具备 Mac / 证书）

阶段 0 不提供已签名 .app。先比较普通 CLI 与加固签名 CLI，再在固定 bundle ID 的最终 Tauri .app 上完整重跑权限与输入测试；CLI 授权不能证明 .app 授权可用。

```sh
# 仅在确有自己的 Developer ID Application 身份时执行；替换身份与制品路径。
codesign --force --options runtime --timestamp --sign 'Developer ID Application: YOUR IDENTITY' path/to/LiveDrop.app
codesign --verify --strict --verbose=2 path/to/LiveDrop.app
codesign -d --entitlements :- path/to/LiveDrop.app
# 后续准备已签名 zip/dmg，并在 Keychain 配置真实 notarytool profile 后：
xcrun notarytool submit path/to/LiveDrop.zip --keychain-profile YOUR_PROFILE --wait
xcrun stapler staple path/to/LiveDrop.app
spctl --assess --type execute --verbose=4 path/to/LiveDrop.app
```

- [ ] 无签名、开发签名、Developer ID + Hardened Runtime、已公证四种状态分别记录。
- [ ] 权限首次申请、授权后、撤销后、升级后重测；固定应用身份。
- [ ] Sandbox 可行性单独实验；当前未启用，也未承诺 Mac App Store 分发。
- [ ] 安装/首次启动/卸载和隔离属性下 Gatekeeper 行为；不以删除隔离属性充当公证验收。

## 后续专门测试占位

- [ ] 阶段 2：真实网络断开时所有已注入键/鼠标键释放、回切本机、边缘防抖。
- [ ] 阶段 3：剪贴板来源/哈希/序号去环、重复复制、关闭、方向限制、IME 和快捷键。
- [ ] 阶段 4：文件断点续传、哈希失败、取消、同名、路径穿越、符号链接。

这些模块当前不存在，因此没有为虚构实现写“通过”的测试。
