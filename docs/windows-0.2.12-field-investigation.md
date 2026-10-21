# 0.2.12 双机失败日志调查（修改未发布）

用户指定第一份为本机，第二份为对端；副本保存在 artifacts/drag-0.2.12-field-failure/local.log、peer.log。各日志为独立进程的相对微秒时间，不能直接互减或声称已校时。

## 实机证据

本机 edge-enter 37046921 → peer-drag-ready 37053220 → payload-packed 成功 37055380 → edge-leave 37057067 → session-cancel-drag 39056175。准备确认后约 2.003 秒取消，没有 target-presented/首次反馈。

对端 ole-enter 42394108 → payload-unpacked 成功 42411086 → payload-verified 42411348 → session-cancel-drag 44384221 → ole-cancel 15 86937138 → ole-exit 86937330 → target-finished false。进入处理后约 17 ms 内容校验成功，约 1.990 秒后取消，约 44.543 秒后才记录原生取消退出。

不是文件大小导致此次等待；文件实际已经就绪。ole-enter 位于 IDataObject/预览创建之前，不能区分初始化阻塞与 DoDragDrop 内阻塞。此段没有 ole-pump，也没有 ole-first-feedback；不能将“图标查询阻塞”或“等待鼠标事件”当已证实根因。首次反馈才发就绪确认的设计存在依赖风险，但本次尚未改变确认协议或控制超时。

## 未发布改动

仅 native_drag.rs：
- 在初始化前后检查同一文件任务是否仍有效（连接、授权、锁定、模式、全局取消、持久文件取消）。初始化期间任务已取消时，直接返回，不再进入新的 DoDragDrop。
- 预览图标改用共享系统资源 LoadIconW，去掉交接 UI 线程里的同步 SHGetStockIconInfo。属于移除阻塞风险，不声称已证明此 API 是现场唯一根因。共享图标不 DestroyIcon。
- 增加 data-create/ready、preview-create/icon-begin/icon-end/ready、ole-loop-start、ole-first-query 分段诊断。取消原因 15 显示“文件任务已取消”，不再笼统显示 Windows 返回。
- 新增两种控制模式下的初始化取消单元测试。

fmt、Windows lib 单元测试 9 通过（12 项原生检查未执行）、Clippy -D warnings 通过。本机 LiveDrop PID 38800 仍运行，已请用户退出两端后再进行交互原生回归，未抢占热键、未关闭用户进程。现存 0.2.12 ZIP 未修改，无新包。当前源码版本仍为 0.2.12，不能以此版本名覆盖已发布包。
