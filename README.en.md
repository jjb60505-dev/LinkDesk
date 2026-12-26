# LinkDesk

[中文](README.md) | **English**

[![Release](https://img.shields.io/github/v/release/jjb60505-dev/LinkDesk?style=flat-square)](https://github.com/jjb60505-dev/LinkDesk/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/jjb60505-dev/LinkDesk/ci.yml?branch=main&style=flat-square&label=CI)](https://github.com/jjb60505-dev/LinkDesk/actions/workflows/ci.yml)
[![License: GPL-3.0-or-later](https://img.shields.io/badge/License-GPL--3.0--or--later-blue.svg?style=flat-square)](./LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4?style=flat-square)](#quick-start)

**Turn two Windows PCs connected by one Ethernet cable into a single local workspace.**

LinkDesk is a local-first, open-source (GPL-3.0) Windows dual-PC direct-link workbench built with **pure Rust + Tauri 2**:

- **Dual-PC Control Hub** — side-by-side live hardware summary, 3-tier brightness (WMI → DDC/CI → Gamma), hardware RGB Gamma eye-care color temperature (`6500K → 2700K`), volume sync.
- **Extended Virtual Display (`LDD1` / `LDJ1`)** — lossless `128×128` BGRA+LZ4 dirty-tile mode for crisp text (0 bytes idle), adaptive 60fps video mode, reverse input control.
- **Pure WASAPI Audio & Mic Matrix** — route system audio, microphones, or individual apps (`Process Loopback`) to any speaker/virtual mic across both PCs in one click, with VU meters, gain, and acoustic delay tuning.
- **Pure Rust KVM & Clipboard** — `WH_MOUSE_LL` / `WH_KEYBOARD_LL` + `SendInput` daemon with corner deadzone, emergency release (`Ctrl+Alt+Shift+Q`), text & PNG image clipboard sync.
- **Dual-Pane File Workbench** — strict allowlist + path-traversal protection, resumable concurrent transfers, SHA-256 verification, HTTP `206` previews, incremental folder sync.
- **One-Click Windows ICS & Link QoS** — share Internet over the direct cable and automatically throttle bulk transfers during active display/KVM/audio sessions.
- **AI Compute Scheduler & 15 Built-In MCP Tools** — GPU/CPU/VRAM monitoring, managed ComfyUI/Ollama/Jupyter services, Fail-Closed approval prompts for risky commands, TLS 1.3 port tunnels, `--mcp-stdio` & `/mcp`.
- **Daily-Driver Polish** — single instance, silent `--minimized` autostart, rich tray menu, and 3-second peer hot self-updates over TLS 1.3.

> All traffic stays strictly peer-to-peer on your LAN / direct Ethernet link with **6-digit TOFU pairing + TLS 1.3 (`rustls` + `ring`)**. No cloud relay, no telemetry.

---

## Quick Start

1. **Download & install** `LinkDesk_0.1.0_x64-setup.exe` (current-user installer, no admin required) or portable `LinkDesk-win64.zip` from the [latest Release](https://github.com/jjb60505-dev/LinkDesk/releases/latest) on both Windows PCs.
2. **Pair** the two PCs over a direct Ethernet cable (or same LAN) using the **6-digit pairing code** under *Devices*.
3. **Collaborate** from the *Workspace* hub, or toggle KVM, Extended Display, Audio Matrix, File Workbench, ICS Network Sharing, and MCP Compute on demand.

> **SmartScreen note**: Release binaries are currently unsigned. Verify file hashes against `SHA256SUMS.txt` on the release page or build from source below.

---

## Screenshots

### Workspace Home (Brightness, Eye-Care, Volume & Dual-PC Sync)
![LinkDesk Workspace](docs/screenshots/workspace.png)

### Extended Virtual Display
![LinkDesk Extended Display](docs/screenshots/display.png)

### Audio & Microphone Routing Matrix (Pure WASAPI)
![LinkDesk Audio Matrix](docs/screenshots/audio.png)

### AI Compute Collaboration & MCP Bridge
![LinkDesk Compute & MCP](docs/screenshots/compute.png)

---

## Default Ports

| Port | Protocol | Purpose |
| :--- | :--- | :--- |
| `45820` | UDP | Direct-link-first discovery & build fingerprint beacon |
| `45821` | TCP + TLS 1.3 | Control plane, pairing, RPC, KVM & extended display channels |
| `45822` | TCP + TLS 1.3 | File streaming, port tunnels, PCM audio, hot updates & speedtest |
| `45830` | TCP (`127.0.0.1`) | Bearer-authenticated desktop IPC, WebSocket & `/mcp` |

## Build From Source

Use the packaging script instead of bare `npx tauri build` (Tauri bundles `apps/desktop/src-tauri/bin/linkdesk-daemon.exe`):

```powershell
# Build release binaries + portable zip (skip 25-stage E2E)
powershell -ExecutionPolicy Bypass -File scripts/build-and-package.ps1 -SkipE2E

# Build release binaries + portable zip + NSIS installer (skip E2E)
powershell -ExecutionPolicy Bypass -File scripts/build-and-package.ps1 -SkipE2E -WithInstaller

# Full pipeline: unit tests + release build + 25-stage E2E + Zip & NSIS + SHA256SUMS.txt
powershell -ExecutionPolicy Bypass -File scripts/build-and-package.ps1 -WithInstaller

# Static checks
cargo clippy --workspace --all-targets -- -D warnings
cd apps/desktop && npm run build
```

## License

Licensed under [GPL-3.0-or-later](./LICENSE).
