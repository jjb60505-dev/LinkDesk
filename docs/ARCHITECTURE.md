# LinkDesk 架构与协议设计文档（V4）

本文档记录 LinkDesk 双机千兆直连协同工作台的进程模型、TLS 1.3 复用通道、扩展副屏双模编解码（`LDD1` / `LDJ1`）、纯 Rust WASAPI 双机音频路由、屏幕亮度/护眼引擎、AI 算力智能调度器与热更新自举机制。

---

## 1. 进程模型与生命周期

LinkDesk 采用 **前后端物理隔离、非提权常驻的双进程架构**：

1. **`linkdesk-daemon.exe`（纯 Rust 后台守护进程）**
   - 负责 UDP 直连发现、TLS 1.3 控制/数据/KVM/扩展屏服务、白名单文件引擎、Win32 低层键鼠钩子与注入、扩展副屏抓屏编码、WASAPI 音频捕获/扇出/渲染、屏幕亮度与护眼 Gamma 控制、AI 算力调度/MCP Server（同时支持 `--mcp-stdio` 桥接模式）以及热更新接收。
   - 绑定全部 TCP 监听器（`45821`、`45822`、`45830`）后才原子写入 `%APPDATA%\LinkDesk\runtime.json`（含每次启动随机 256-bit Bearer Token）。
   - 关闭 UI 窗口不中断后台服务；仅在显式退出或热更新替换时平滑停止会话并恢复屏幕 Gamma 色表与静音状态。
2. **`linkdesk-desktop.exe`（Tauri 2 + React + TypeScript 桌面端）**
   - 单实例唤醒监听（`%APPDATA%\LinkDesk\desktop_ui.json`），支持 `--minimized` 零闪屏静默托盘自启。
   - 按页懒加载（`React.lazy` + `Suspense`）降低首屏包体；检测到守护进程重启或热更新后自动重读 `runtime.json` 无缝重连。
   - 检查 `%APPDATA%\LinkDesk\updating.lock`（30 秒内有效）避免与自更新脚本竞态拉起旧守护进程。

---

## 2. 加密通道与复用协议

所有跨机 TCP 通信均运行在 **TLS 1.3 (`rustls` + `ring`)** 上，配对时通过 6 位对称确认码完成 **TOFU 证书指纹绑定**，并交换 256-bit `data_secret` 用于数据面认证：

- **UDP `45820`**：周期广播 `DiscoveryBeacon`（含 `app_version` 与 12 位 `build_fingerprint`），优先绑定有线直连网卡（`192.168.137.x` / `169.254.x.x`）。
- **TCP `45821`（`ChannelKind` 复用，`TCP_NODELAY`）**：
  - `Control`：配对、文件目录 RPC、全局搜索、ICS 网络状态同步、硬件监控、AI 算力任务/托管服务/GUI 操控、音频设备与进程枚举/调参（`QueryAudioInventory` / `SetAudioEndpointState` / `SetAudioSessionState`）、屏幕亮度与护眼控制（`QueryScreenControl` / `ApplyScreenControl` / `ExecuteQuickScreenAction`）。
  - `Kvm`：低延迟 `KvmFrame` 双向流（相对位移、按键、滚轮、边缘穿越与图文剪贴板）。
  - `Display`：全双工流，下行传输 `LDD1` / `LDJ1` 视频帧，上行传输 `DisplayInputEvent` 反向键鼠与 `RequestKeyframe`。
- **TCP `45822`（`DataStreamHeader` 认证数据面）**：
  - `Download` / `Upload`（断点续传、HTTP `206` Range 预览、SHA-256 校验、QoS 令牌桶限速）。
  - `Benchmark`（纯内存千兆吞吐测速）。
  - `TunnelOpen`（加密本地端口隧道，配合 `CountingStream` 统计实时 TX/RX 及活跃连接数）。
  - `AudioPush` / `AudioPull`（48 kHz 立体声 16-bit `LDA1` PCM 实时音频流）。
  - `PushPeerUpdate`（双二进制流式热更新，校验 SHA-256 与 Windows PE `MZ` 魔数后触发脱离自更新）。

---

## 3. 扩展副屏双模自适应协议（`LDD1` ↔ `LDJ1`）

- **抓屏管线**：开启 `Per-Monitor DPI Aware V2`，使用持久化 Top-Down 32-bit DIB Section + `BitBlt(SRCCOPY | CAPTUREBLT)` + `DrawIconEx` 叠加真实光标。
- **双模编码策略（`DisplayStreamMode`）**：
  - **`LDD1`（无损文字脏块）**：`128×128` 网格逐行比对，仅对脏块做 BGRA→RGBA 转换并用 `lz4_flex` 压缩；静止画面 `0 B` 流量。
  - **`LDJ1`（流畅视频帧）**：16 字节帧头 `[b"LDJ1", seq:u32, w:u16, h:u16, quality:u16, flags:u16]` + 自适应质量 JPEG 负载，WebView2 端通过 `createImageBitmap(blob)` 走 GPU 硬件解码绘制到 `<canvas>`。
  - **`Auto` 智能切换**：当单帧脏块占比 `>= 38%` 时自动切换至 `LDJ1` 保证 60fps 流畅播放并大幅压低带宽；画面静止 3 帧后自动补发一帧 `LDD1` 无损刷新，让文字恢复 100% 像素级锐利。

---

## 4. 纯 Rust WASAPI 双机音频路由引擎（`linkdesk-audio-engine` + `AudioHub`）

- **设备与进程发现**：通过 `IMMDeviceEnumerator` 枚举全部激活的 `eRender`（播放）与 `eCapture`（麦克风）端点及形态/虚拟麦特征；跨所有播放端点遍历 `IAudioSessionManager2` 枚举正在发声的软件进程（过滤系统音效与本机 daemon PID 防啸叫）。
- **三种捕获模式**：
  - 整机/设备环回（`AUDCLNT_STREAMFLAGS_LOOPBACK` + 可选 RAII 静音原物理端点，停止即恢复）；
  - 麦克风直采（`eCapture`）；
  - 按软件捕获（Windows 10/11 原生 `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK)`，支持 Include / Exclude 模式）。
- **DSP 与动态扇出**：统一重采样至 **48 kHz 立体声 16-bit PCM（`LDA1`，~192 KB/s）**，支持每目标独立增益、静音与 `0–250 ms` 声学延迟线；支持对运行中的路由动态增删目标设备，并将整机/麦克风路由持久化到 `config.json` 实现开机自动恢复。

---

## 5. 屏幕亮度、护眼与快捷控屏（`screen_ctrl.rs`）

- **三层自适应亮度**：`hardware_wmi`（笔记本背光）→ `hardware_ddc`（`dxva2.dll` 外接显示器 DDC/CI，写入后回读校验防“假成功”锁死 OSD）→ `gamma`（`gdi32.dll` `SetDeviceGammaRamp` 平滑调光，含严格驱动安全下限重试与主屏 `GetDC` 兜底）。
- **护眼滤蓝光**：基于色温曲线（`6500K → 2700K`）实时计算 `[3][256]` 16-bit RGB Gamma 色表并应用到全部桌面显示器；偏好持久化至 `config.json`，开机自动恢复，退出守护进程时自动还原标准色表。

---

## 6. AI 算力智能调度器与安全边界

1. **受控沙箱与最小权限**：所有文件/命令操作严格限定在白名单共享目录；`ShareRegistry` 强制规范化路径校验且绝不向对端暴露本机绝对路径；GUI 截屏/键鼠操控默认关闭，需宿主机手动授权或开启限时通行证。
2. **高危命令 Fail-Closed 审批 + 限时通行证**：确定性规则分类高危命令，挂起等待宿主机全局弹窗人工决定（超时自动拒绝）；限时通行证（15m / 30m / 30m 含 GUI）由 15 秒后台看门狗到期自动回收；Kill Switch 一键终止任务、拒绝所有待审批并撤销通行证。
3. **显存互斥与空闲回收**：标记 `exclusive_gpu = true` 的托管服务启动时自动先停用其他互斥 GPU 服务；15 秒看门狗在满足「LinkDesk 托管 + 0 活跃隧道满阈值 + 0 运行任务且 GPU `< 10%`」三条件时自动回收显存。
4. **安全热更新**：对端仅接受已配对信任设备的 `PushPeerUpdate`（受 `allow_peer_updates` 开关控制）；校验 SHA-256 与 PE `MZ` 头，生成带 UTF-8 BOM 的自更新脚本并以 `CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP` 启动，采用 Windows `rename-on-lock` 替换被 MCP 占用的旧二进制，全程写入 `last-update.log` 并自动清理暂存目录。
