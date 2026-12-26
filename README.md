# LinkDesk

**中文** | [English](README.en.md)

[![Release](https://img.shields.io/github/v/release/jjb60505-dev/LinkDesk?style=flat-square)](https://github.com/jjb60505-dev/LinkDesk/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/jjb60505-dev/LinkDesk/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/jjb60505-dev/LinkDesk/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg?style=flat-square)](./LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)](#快速开始)

**一根网线，把两台 Windows 电脑合二为一。**

纯本地、开源（GPL-3.0）的 Windows 双机千兆直连协同工作台：**亮度/护眼/音量双机工作台 + 扩展副屏（`LDD1` 无损文字 / `LDJ1` 60fps 视频自适应）+ 纯 Rust 键鼠跨屏与图文剪贴板 + 双端共享文件工作台 + 点哪哪响音频矩阵（Pure WASAPI）+ Windows ICS 一键网络共享 + AI 算力调度 & 15 项内置 MCP 工具**。

> 所有通信均在局域网 / 网线直连内点对点完成，不经过任何云端服务器，采用 **6 位对称配对码 TOFU + TLS 1.3 (`rustls` + `ring`)** 全程加密。

---

## 快速开始

1. **下载安装**：前往 [Releases 最新版本](https://github.com/jjb60505-dev/LinkDesk/releases/latest) 下载 `LinkDesk_0.1.0_x64-setup.exe`（当前用户安装，无需管理员权限）或便携版 `LinkDesk-win64.zip`，并在两台 Windows 电脑上同时启动。
2. **配对直连**：用千兆网线直连两台电脑（或处于同一局域网），打开「设备」页完成一次 **6 位对称配对码** 确认。
3. **即刻协同**：在「工作台」同步亮度/护眼/音量，或按需开启键鼠跨屏、扩展副屏、音频矩阵、文件互传、ICS 网络共享与 AI MCP 服务。

> **SmartScreen 提醒**：当前版本尚未购买 Windows 代码签名证书，首次运行 Windows SmartScreen 或杀软可能提示未知发布者。下载后请对照 Release 中的 `SHA256SUMS.txt` 校验文件哈希，或按下方步骤自行从源码构建。

---

## 界面预览

### 双机工作台（亮度 / 护眼色温 / 音量 / 双屏同步）
![LinkDesk 双机工作台](docs/screenshots/workspace.png)

### 扩展副屏（虚拟扩展屏与空间拓扑）
![LinkDesk 扩展副屏](docs/screenshots/display.png)

### 双机音频控制矩阵（点哪哪响 · Pure WASAPI）
![LinkDesk 双机音频控制](docs/screenshots/audio.png)

### AI 算力协同 & Agent MCP 桥接
![LinkDesk 双机算力协同](docs/screenshots/compute.png)

---

## 核心能力全景

### 1. 双机工作台（Workspace Home · 屏幕与快捷中枢）
- **可视化双电脑卡片**：左右并排呈现本机与对端的实时电脑图标（图标内小屏幕随亮度/护眼色温实时预览）、主机名、本机/对端徽章、直连 IP 与 **实时硬件摘要（CPU / 内存 / GPU 温度与显存）**。
- **三层自适应屏幕亮度控制（10%–100%）**：优先调用笔记本硬件背光（WMI）→ 外接台式显示器硬件 DDC/CI（带写入回读校验）→ 显卡底层 Gamma 平滑调光兜底，确保笔记本与外接显示器均稳定可调。
- **硬件级护眼滤蓝光（6500K → 2700K）**：直接调节显卡 RGB Gamma 色表，零遮罩、零卡顿，内置 **标准原色 / 柔和办公 / 深夜护眼** 三档预设；支持 **一键同步双屏亮度与护眼**、主音量/静音、息屏、锁屏与还原，并支持开机自动恢复护眼与亮度偏好。
- **原有双栏文件互传一键直达**：顶部与底部快捷按钮随时进入完整「双端文件工作台」，一键返回首页。

### 2. 扩展副屏（Extended Virtual Display · `LDD1` / `LDJ1` 智能自适应）
- **把另一台电脑变成第二块扩展显示器**：配合虚拟显示器驱动（`Virtual-Display-Driver / MttVDD`），直接把 Word、PowerPoint、浏览器、IDE 窗口拖到另一台电脑屏幕。
- **双模智能自适应编码**：
  - **智能自适应（默认）**：文档/代码等低动态画面使用 `128×128` 零拷贝 BGRA 脏块 + LZ4 **100% 无损 `LDD1`**，静止画面 **0 字节流量**；大画面播放视频或快速滚动时自动切入 **60fps 流畅视频 `LDJ1`**（WebView2 GPU `createImageBitmap` 硬件加速解码），画面静止后自动刷新一帧无损 `LDD1` 恢复锐利文字。
  - 同时支持手动锁定「纯无损文字 (`LDD1`)」或「流畅视频 (`LDJ1`)」。
- **1:1 自动分辨率匹配 & 双向反向操控**：自动匹配对端物理屏幕分辨率消除黑边与模糊；支持在副屏上直接点击、滚轮、键入投屏过来的窗口；内置专业全屏/窗口 HUD（`F11`、`Ctrl+Alt+Shift+I` 遥测、`Ctrl+Alt+Shift+R` 刷新关键帧、`Esc` 退出）与断线自动重连。

### 3. 点哪哪响 · 双机音频与麦克风控制矩阵（Pure WASAPI）
- **全设备免驱识别**：纯 Rust Windows Core Audio (WASAPI) 实时枚举双机所有扬声器、耳机、显示器 HDMI、虚拟音频通道（自动标记 `🎙️ 虚拟麦入口`）、麦克风与正在发声的软件进程，附带实时 VU 峰值电平表。
- **1 步点亮即发声**：整机声音、每个麦克风、每个正在发声的软件各自成行，右侧平铺双机全部输出设备胶囊按钮——**点亮即刻发声，连点多设备同时发声，再点即关**；支持 **按软件独立捕获（Windows 原生 `Process Loopback`）**、路由期间自动静音原物理设备、每路独立增益（`0%–200%`）与 **0–200 ms 多音箱声学延迟微调**。
- **透明隐私 + 开机自动恢复**：提供独立「允许对端音频共享」「允许对端用麦」「开机恢复路由」开关；对端向本机推流或调用麦克风时顶部高亮提示并支持一键断开；音频活跃时自动触发 QoS 护航防卡顿。

### 4. 纯 Rust 键鼠跨屏与图文剪贴板（KVM）
- **零 JS 热路径延迟**：`WH_MOUSE_LL` / `WH_KEYBOARD_LL` + `SendInput` 驻留在独立纯 Rust 守护进程中。
- **防误触与安全保护**：角落死区（默认 `48 px`）、边缘延迟、光标锁定（`Ctrl+Alt+Shift+L`）、紧急释放（`Ctrl+Alt+Shift+Q`）、第三方跨屏软件只读冲突检测、断线自动重连。
- **双向图文剪贴板**：支持文字与 PNG 截图无损跨机粘贴、免 KVM 文本快传及 24 条历史记录。

### 5. 双端共享文件工作台（File Workbench）
- **严格白名单 + 规范化路径防穿越**：目录级独立「浏览 / 下载 / 上传 / 允许管理」权限，本机绝对路径不对对端泄露。
- **千兆流式互传与断点续传**：单文件、多选、递归文件夹 3 路并发互传，支持跨栏拖拽、偏移断点续传 + 全量 SHA-256 校验、HTTP `206` 流式预览、本机默认程序打开远程文件、全局递归搜索与目录差异增量同步。

### 6. Windows ICS 一键网络共享与智能链路 QoS
- **一线双机共享上网**：内置 Windows Internet 连接共享（ICS）探测与一键开启/恢复（`WLAN → 以太网`），对端上线后收到直连网关提示可一键接入共用网络。
- **智能链路 QoS**：扩展副屏、键鼠跨屏或双机音频活跃时自动对大文件传输令牌桶限速，保障实时画面、键鼠与音频零抖动。

### 7. AI 算力智能调度器与 15 项内置 MCP 工具
- **双机算力协同**：实时监控双机 CPU / 内存 / NVIDIA GPU 温度与显存，支持白名单受控命令执行、加密 TLS 1.3 本地端口隧道（实时 TX/RX 流量计数）、工作区监听实时自动同步（Watch Mode）及显式授权的 GUI 视觉截屏与键鼠操作。
- **智能调度与安全防线**：
  - **托管算力服务（ComfyUI / Ollama / Jupyter 自动发现）**：支持 `exclusive_gpu` 显存互斥抢占、**3 条件空闲显存自动回收**（LinkDesk 托管 + 0 活跃隧道满阈值 + 0 运行任务且 GPU `< 10%`）。
  - **FIFO 任务队列**：超出并发上限自动排队顺序执行。
  - **高危命令 Fail-Closed 人工审批弹窗 + 限时通行证**：识别破坏性命令并弹出宿主机审批（本次放行 / 授予临时通行证 / 拒绝，超时默认拒绝），限时权限到期自动回收，支持一键急停（Kill Switch）。
- **零配置通用 MCP 接入**：内置标准 MCP Server（`--mcp-stdio` 与 `/mcp` Streamable HTTP），提供 **15 项工具** 与一键安装 `linkdesk-compute` Agent Skill，开箱即用兼容 Antigravity / DSH / Claude Code / Cursor。

### 8. 日常主力化打磨：托盘常驻 + 静默自启 + 3 秒一键热更新
- **单实例防多开 + 零闪屏静默开机自启**（`--minimized` + `HKCU\...\Run` 路径一致性检测修复）。
- **富功能系统托盘菜单**：一键显隐主窗口、锁定跨屏指针、停止跨屏/副屏、**一键切换双机护眼模式**、**关闭全部音频路由**、Agent 急停、重启后台服务、仅关界面或完全退出。
- **双机版本对齐与 3 秒一键热更新**：基于双二进制 SHA-256 确定性 12 位构建指纹自动检测版本差异，经现有 TLS 1.3 数据通道直推新版本、校验 SHA-256 与 Windows PE 头、安全避开运行中的 `--mcp-stdio` 桥接并 3 秒平滑替换重启。

---

## 架构与目录结构

```text
crates/
  core-proto/     # linkdesk-proto: 协议帧、TOFU 配对、文件/KVM/扩展屏/音频/控屏/AI算力协议
  discovery/      # linkdesk-discovery: 有线直连网卡优先排序、UDP 广播发现、手动 IP 探测
  file-engine/    # linkdesk-file-engine: 白名单目录、防穿越校验、递归遍历、HTTP Range 解析
  kvm-engine/     # linkdesk-kvm-engine: 纯 Rust Win32 键鼠钩子/SendInput、防误触、冲突检测、剪贴板
  display-engine/ # linkdesk-display-engine: Win32 抓屏、LDD1 无损脏块 / LDJ1 流畅视频、亮度与护眼引擎
  audio-engine/   # linkdesk-audio-engine: 纯 Rust Win32 WASAPI 枚举、Process Loopback、麦克风与 DSP
  daemon/         # linkdesk-daemon: TLS 1.3 服务、AudioHub、算力调度、MCP、ICS、热更新与本地 IPC
apps/
  desktop/        # Tauri 2 + React + TypeScript + Tailwind CSS (Fluent 2 Light, 按页懒加载)
scripts/
  build-and-package.ps1 # 单元测试 + Release 编译 + 25 阶段 E2E + Zip & NSIS 安装包构建
  e2e-verify.ps1        # 双节点全链路自动化端到端验收测试（25 阶段）
```

## 默认端口

| 端口 | 协议 | 用途 |
| :--- | :--- | :--- |
| `45820` | UDP | 直连网口优先的设备发现与版本指纹广播 |
| `45821` | TCP + TLS 1.3 | 控制信令、配对、目录/音频/控屏/算力 RPC、KVM 通道、扩展副屏通道 |
| `45822` | TCP + TLS 1.3 | 大文件流式传输、端口隧道、音频 PCM 流、热更新包与千兆测速通道 |
| `45830` | TCP (`127.0.0.1`) | 桌面端与后台守护进程的 Bearer Token 认证 IPC、WebSocket 与 `/mcp` |

## 从源码构建与验收

> 请勿直接单独运行 `npx tauri build`（Tauri 打包依赖先编译并复制 `apps/desktop/src-tauri/bin/linkdesk-daemon.exe`）。请使用下方脚本一键完成：

```powershell
# 快速构建（跳过 25 阶段 E2E，生成便携包 dist-share/LinkDesk-win64.zip）
powershell -ExecutionPolicy Bypass -File scripts/build-and-package.ps1 -SkipE2E

# 完整构建 + 生成 NSIS 安装包（跳过 E2E）
powershell -ExecutionPolicy Bypass -File scripts/build-and-package.ps1 -SkipE2E -WithInstaller

# 完整发布流水线：单元测试 + Release 双端编译 + 25 阶段双节点 E2E + Zip & NSIS + SHA256 清单
powershell -ExecutionPolicy Bypass -File scripts/build-and-package.ps1 -WithInstaller

# 静态检查（0 警告要求）
cargo clippy --workspace --all-targets -- -D warnings
cd apps/desktop && npm run build
```

## 许可协议

本项目遵循 [GPL-3.0-or-later](./LICENSE) 开源协议。
