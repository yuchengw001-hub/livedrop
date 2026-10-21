# 0.2.9 拖放松手与鼠标返回的回归

用户已确认0.2.8失败：回拖提示0x40101、原因“展示前松手或队列不可用”；正常本机拖出也停在复制界面，松手后鼠标返回仍带文件图标。不是用户落点选择错误，也不能以此前检查通过声称现场已解决。

## 已查实的代码问题与修改

1. `apps/windows/src/native_drag.rs`：旧QueryContinueDrag在首次GiveFeedback前遇到已松手，present()返回false，直接取消。改为等待首个反馈确认落点，再以真实松手请求DROP；松手后不再合成新按下。按下交接检查期间发生松手也按释放处理。队列失败单独归类并安全取消，显式Esc/断开/撤权仍取消。
2. `crates/session-core/src/engine.rs`、`apps/windows/src/native.rs`：旧边缘回切直接Shared.local()，能在目标确认DROP之前取消整个拖放并过早撤掉控制租约。改为FIFO Hook::Return，先发送此前的松手，再立即恢复本机指针，等目标确认落下后退役租约；文件后台复制独立继续。2秒未确认则取消并保留本机控制/连接。显式紧急返回仍可以取消，不削弱安全回切。
3. 源端在PENDING等待Grant期间松手，只更新物理状态而没有发送输入消息；旧Grant路径又将接收端保留为按住，可能留下浮标。现在收到合法Grant后补发已松开的左键状态，不补造按下。

修改范围还有`crates/session-core/tests/session.rs`、`apps/windows/src/native_virtual.rs`中的跨进程检查、Windows Cargo/锁文件、验证/打包脚本及文档。新增Com_Marshal仅供跨进程验证调用已有Windows系统API，不加入第三方实现或改动虚拟文件对象的生产线程模型。Mac工作保持暂停。

## 对照证据与限制

- `artifacts/windows-early-release-callback-before-fix.txt`：暂时恢复旧松手取消分支，同一回调检查返回0x40101而失败，finally还原修复。早先尝试原生窗口旧分支对照因物理按键未释放的前置条件失败，记录`windows-early-release-before-fix.txt`，该记录的“EXPECTED FAILURE”文字不构成缺陷复现证据。
- `artifacts/windows-copy-return-before-fix.txt`：暂时恢复立即local取消语义，同一加密会话检查发现目标已在确认DROP前回LOCAL而失败；finally还原修复。
- 修后新增普通回调检查、提前松手实际DoDragDrop/Shell文件夹落盘（无新按下）、双向松手立刻回切且复制继续、缺少落下确认超时、Grant前松手补发检查通过。
- 新增独立进程Shell接收：用真实COM进程间封送，内容延迟1秒到达，等待实际字节匹配及异步成功确认。合成文件夹、空目录和内容确实落盘。首次检查误以“文件存在”代表复制完成，读到Shell预分配的零字节内容而失败；已改为内容及完成回执验证，不把预分配当成功或当成生产故障复现。未证实COM线程模型是现场原因，因此未擅自重构生产COM线程模型。
- 迭代首次完整检查被Clippy的collapsible_if阻断（windows-check-20261017-165716.txt），已修正。后续完整记录及包哈希见进度与决策。

这些检查覆盖真实Windows Shell、COM跨进程及双向TLS会话；仍没有两台真实电脑Explorer手工验收，不能承诺图标残留、复制停滞等全部现场现象都已消失。

## 升级及验收

Windows0.2.9，协议保持v4。建议两台一起退出旧版后覆盖原目录，保留配对与身份；不要另开多个运行实例。重新连接、开启共享与原生拖放实验。先小文件本机拖到对端，松手马上把鼠标移回来，检查目标内容完成且浮标消失；再以同一鼠标从对端拖小文件/文件夹回来。随后验证普通跨屏和键盘，最后再测大文件后台复制。出现问题保留具体诊断；不删除用户配置，不关闭整个防火墙。
