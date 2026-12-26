import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  Activity,
  Camera,
  Expand,
  Maximize2,
  Minimize2,
  Monitor,
  MousePointerClick,
  PowerOff,
  RefreshCw,
} from "lucide-react";
import { formatSize } from "./FileIcon";
import type { DaemonConnection, DisplaySessionStatus } from "./types";

interface DisplayViewerProps {
  conn: DaemonConnection;
  status: DisplaySessionStatus;
  onExitFullscreen: () => void;
  onStopSession: () => void;
}

type FitMode = "contain" | "native" | "cover";

const MAGIC_L = 0x4c; // 'L'
const MAGIC_D = 0x44; // 'D'
const MAGIC_J = 0x4a; // 'J'
const MAGIC_1 = 0x31; // '1'

function mapMouseButton(btn: number): number | null {
  if (btn === 0) return 0; // left
  if (btn === 2) return 1; // right
  if (btn === 1) return 2; // middle
  return null;
}

export function DisplayViewer({
  conn,
  status,
  onExitFullscreen,
  onStopSession,
}: DisplayViewerProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wsRef = useRef<WebSocket | null>(null);
  const lastMoveSentRef = useRef<number>(0);

  const [wsState, setWsState] = useState<"connecting" | "live" | "reconnecting">("connecting");
  const [isFullscreen, setIsFullscreen] = useState(true);
  const [showBar, setShowBar] = useState(true);
  const [showStats, setShowStats] = useState(false);
  const [fitMode, setFitMode] = useState<FitMode>("contain");
  const [liveCodec, setLiveCodec] = useState<"LDD1" | "LDJ1">("LDD1");
  const [reverseControl, setReverseControl] = useState<boolean>(status.allow_reverse_input);
  const [frameSize, setFrameSize] = useState<{ w: number; h: number }>({
    w: status.width,
    h: status.height,
  });

  useEffect(() => {
    if (!status.allow_reverse_input) {
      setReverseControl(false);
    }
  }, [status.allow_reverse_input]);

  const sendReverseInput = useCallback(
    (payload: Record<string, unknown>) => {
      if (!reverseControl || !status.allow_reverse_input) return;
      const ws = wsRef.current;
      if (ws && ws.readyState === WebSocket.OPEN) {
        ws.send(JSON.stringify(payload));
      }
    },
    [reverseControl, status.allow_reverse_input],
  );

  const canvasNormalizedPos = (clientX: number, clientY: number): { nx: number; ny: number } | null => {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const nx = Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
    const ny = Math.min(1, Math.max(0, (clientY - rect.top) / rect.height));
    return { nx, ny };
  };

  // Sync native borderless fullscreen with `isFullscreen` state; always exit cleanly on unmount.
  useEffect(() => {
    void invoke("set_fullscreen", { fullscreen: isFullscreen }).catch(() => {});
  }, [isFullscreen]);

  useEffect(() => {
    const hideTimer = window.setTimeout(() => setShowBar(false), 3600);
    return () => {
      window.clearTimeout(hideTimer);
      void invoke("set_fullscreen", { fullscreen: false }).catch(() => {});
    };
  }, []);

  // Keyboard escape (`Esc` or `Ctrl+Alt+Shift+E`) exits viewer cleanly; `F11` toggles windowed/fullscreen;
  // `Ctrl+Alt+Shift+I` toggles stats HUD; `Ctrl+Alt+Shift+R` forces keyframe;
  // otherwise forwards keys to host when reverse control is active.
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape" || (e.ctrlKey && e.altKey && e.shiftKey && e.key.toLowerCase() === "e")) {
        e.preventDefault();
        onExitFullscreen();
        return;
      }
      if (e.key === "F11") {
        e.preventDefault();
        setIsFullscreen((v) => !v);
        return;
      }
      if (e.ctrlKey && e.altKey && e.shiftKey && e.key.toLowerCase() === "i") {
        e.preventDefault();
        setShowStats((prev) => !prev);
        return;
      }
      if (e.ctrlKey && e.altKey && e.shiftKey && e.key.toLowerCase() === "r") {
        e.preventDefault();
        const ws = wsRef.current;
        if (ws && ws.readyState === WebSocket.OPEN) {
          ws.send(JSON.stringify({ t: "request_keyframe" }));
        }
        return;
      }
      if (reverseControl && status.allow_reverse_input) {
        e.preventDefault();
        const vk = e.keyCode || 0;
        if (vk > 0) {
          sendReverseInput({ t: "key", vk_code: vk, pressed: true });
        }
      }
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.key === "Escape") return;
      if (reverseControl && status.allow_reverse_input) {
        e.preventDefault();
        const vk = e.keyCode || 0;
        if (vk > 0) {
          sendReverseInput({ t: "key", vk_code: vk, pressed: false });
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [onExitFullscreen, reverseControl, sendReverseInput, status.allow_reverse_input]);

  // Binary LDD1 WebSocket stream directly painting dirty RGBA tiles onto <canvas>.
  useEffect(() => {
    let closed = false;
    let ws: WebSocket | null = null;
    let reconnectTimer: number | null = null;

    const wsBase = conn.ipc_addr.replace(/^http/i, "ws");
    const wsUrl = `${wsBase}/api/display/ws?token=${encodeURIComponent(conn.ipc_token)}`;

    const connect = () => {
      if (closed) return;
      ws = new WebSocket(wsUrl);
      ws.binaryType = "arraybuffer";
      wsRef.current = ws;

      ws.onopen = () => {
        if (!closed) setWsState("live");
      };

      ws.onmessage = (ev) => {
        if (!(ev.data instanceof ArrayBuffer)) return;
        const buf = ev.data;
        if (buf.byteLength < 16) return;

        const view = new DataView(buf);
        const isLdd1 =
          view.getUint8(0) === MAGIC_L &&
          view.getUint8(1) === MAGIC_D &&
          view.getUint8(2) === MAGIC_D &&
          view.getUint8(3) === MAGIC_1;
        const isLdj1 =
          view.getUint8(0) === MAGIC_L &&
          view.getUint8(1) === MAGIC_D &&
          view.getUint8(2) === MAGIC_J &&
          view.getUint8(3) === MAGIC_1;
        if (!isLdd1 && !isLdj1) {
          return;
        }

        const width = view.getUint16(8, true);
        const height = view.getUint16(10, true);
        if (width === 0 || height === 0) return;

        const canvas = canvasRef.current;
        if (!canvas) return;
        if (canvas.width !== width || canvas.height !== height) {
          canvas.width = width;
          canvas.height = height;
          setFrameSize({ w: width, h: height });
        }

        const ctx = canvas.getContext("2d", { alpha: false });
        if (!ctx) return;

        if (isLdj1) {
          setLiveCodec("LDJ1");
          const jpegBytes = new Uint8Array(buf, 16);
          const blob = new Blob([jpegBytes], { type: "image/jpeg" });
          void createImageBitmap(blob)
            .then((bmp) => {
              ctx.drawImage(bmp, 0, 0, width, height);
              bmp.close();
            })
            .catch(() => {});
          return;
        }

        setLiveCodec("LDD1");
        const tileCount = view.getUint16(12, true);
        let offset = 16;
        for (let i = 0; i < tileCount; i++) {
          if (offset + 8 > buf.byteLength) break;
          const tx = view.getUint16(offset, true);
          const ty = view.getUint16(offset + 2, true);
          const tw = view.getUint16(offset + 4, true);
          const th = view.getUint16(offset + 6, true);
          offset += 8;

          const byteLen = tw * th * 4;
          if (offset + byteLen > buf.byteLength) break;

          const pixels = new Uint8ClampedArray(buf, offset, byteLen);
          const imgData = new ImageData(pixels, tw, th);
          ctx.putImageData(imgData, tx, ty);
          offset += byteLen;
        }
      };

      ws.onclose = () => {
        wsRef.current = null;
        if (closed) return;
        setWsState("reconnecting");
        reconnectTimer = window.setTimeout(connect, 500);
      };

      ws.onerror = () => {
        ws?.close();
      };
    };

    connect();
    return () => {
      closed = true;
      wsRef.current = null;
      if (reconnectTimer !== null) window.clearTimeout(reconnectTimer);
      ws?.close();
    };
  }, [conn.ipc_addr, conn.ipc_token]);

  const handleScreenshot = () => {
    const canvas = canvasRef.current;
    if (!canvas || canvas.width === 0) return;
    canvas.toBlob((blob) => {
      if (!blob) return;
      const url = URL.createObjectURL(blob);
      const a = document.createElement("a");
      a.href = url;
      a.download = `linkdesk-display-${Date.now()}.png`;
      a.click();
      window.setTimeout(() => URL.revokeObjectURL(url), 1000);
    }, "image/png");
  };

  const cycleFitMode = () => {
    setFitMode((prev) => (prev === "contain" ? "native" : prev === "native" ? "cover" : "contain"));
  };

  const fitLabel = fitMode === "contain" ? "自适应" : fitMode === "native" ? "1:1 像素" : "铺满";
  const canvasClass =
    fitMode === "contain"
      ? "max-h-full max-w-full object-contain"
      : fitMode === "cover"
        ? "h-full w-full object-cover"
        : "max-h-none max-w-none";

  const savedPct =
    status.raw_bandwidth_bps > 0 && status.bandwidth_bps > 0 && status.bandwidth_bps < status.raw_bandwidth_bps
      ? Math.round(((status.raw_bandwidth_bps - status.bandwidth_bps) / status.raw_bandwidth_bps) * 100)
      : null;

  return (
    <div
      className="fixed inset-0 z-[100] flex items-center justify-center overflow-hidden bg-[#0B0D11] select-none"
      onContextMenu={(e) => {
        if (reverseControl) e.preventDefault();
      }}
      onMouseMove={(e) => {
        if (e.clientY <= 44) {
          setShowBar(true);
        } else if (showBar && e.clientY > 96) {
          setShowBar(false);
        }
      }}
    >
      <canvas
        ref={canvasRef}
        className={`${canvasClass} ${reverseControl ? "cursor-crosshair" : "cursor-default"}`}
        style={{ imageRendering: fitMode === "native" ? "pixelated" : "auto" }}
        onMouseMove={(e) => {
          if (!reverseControl) return;
          const now = performance.now();
          if (now - lastMoveSentRef.current < 8) return;
          lastMoveSentRef.current = now;
          const pos = canvasNormalizedPos(e.clientX, e.clientY);
          if (pos) sendReverseInput({ t: "mouse_move", ...pos });
        }}
        onMouseDown={(e) => {
          if (!reverseControl) return;
          const button = mapMouseButton(e.button);
          const pos = canvasNormalizedPos(e.clientX, e.clientY);
          if (button !== null && pos) {
            e.preventDefault();
            sendReverseInput({ t: "mouse_button", ...pos, button, pressed: true });
          }
        }}
        onMouseUp={(e) => {
          if (!reverseControl) return;
          const button = mapMouseButton(e.button);
          const pos = canvasNormalizedPos(e.clientX, e.clientY);
          if (button !== null && pos) {
            e.preventDefault();
            sendReverseInput({ t: "mouse_button", ...pos, button, pressed: false });
          }
        }}
        onWheel={(e) => {
          if (!reverseControl) return;
          const pos = canvasNormalizedPos(e.clientX, e.clientY);
          if (pos) {
            e.preventDefault();
            const dy = e.deltaY === 0 ? 0 : e.deltaY > 0 ? -120 : 120;
            const dx = e.deltaX === 0 ? 0 : e.deltaX > 0 ? 120 : -120;
            sendReverseInput({ t: "mouse_wheel", ...pos, dx, dy });
          }
        }}
      />

      {frameSize.w === 0 && (
        <div className="pointer-events-none absolute flex flex-col items-center gap-2 text-white/75">
          <Monitor className="h-8 w-8 animate-pulse text-[#4CA6FF]" />
          <p className="text-[13px]">正在等待主控画面…</p>
        </div>
      )}

      {/* Optional Performance Stats Overlay */}
      {showStats && (
        <div className="fixed top-16 right-4 z-10 w-64 rounded-xl border border-white/15 bg-[#11161F]/85 p-3.5 text-[11px] text-white/90 shadow-lg backdrop-blur-md tabular-nums">
          <div className="mb-2 flex items-center justify-between border-b border-white/10 pb-1.5 font-semibold text-white">
            <span>扩展副屏实时遥测</span>
            <span className={wsState === "live" ? "text-[#22C55E]" : "text-[#F59E0B]"}>
              {wsState === "live" ? "实时" : "重连中"}
            </span>
          </div>
          <div className="space-y-1">
            <div className="flex justify-between">
              <span className="text-white/60">分辨率</span>
              <span>
                {frameSize.w || status.width}×{frameSize.h || status.height}
                {status.resolution_matched ? " (1:1)" : ""}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-white/60">帧率</span>
              <span>
                {Math.round(status.actual_fps)} / {status.target_fps} FPS
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-white/60">传输带宽</span>
              <span>{formatSize(status.bandwidth_bps)}/s</span>
            </div>
            <div className="flex justify-between">
              <span className="text-white/60">原始像素流</span>
              <span>
                {formatSize(status.raw_bandwidth_bps)}/s
                {savedPct !== null ? ` (-${savedPct}%)` : ""}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-white/60">编码模式</span>
              <span className={liveCodec === "LDJ1" ? "text-[#38BDF8]" : "text-[#4ADE80]"}>
                {liveCodec === "LDJ1" ? "LDJ1 流畅视频" : "LDD1 无损文字"}
              </span>
            </div>
            <div className="flex justify-between">
              <span className="text-white/60">脏块更新</span>
              <span>{status.dirty_tiles_per_sec} 块/秒</span>
            </div>
            <div className="flex justify-between">
              <span className="text-white/60">反向操控</span>
              <span>
                {!status.allow_reverse_input
                  ? "主控已禁用"
                  : reverseControl
                    ? "已开启"
                    : "已暂停"}
              </span>
            </div>
          </div>
        </div>
      )}

      {/* Auto-hiding top control pill */}
      <div
        className={`fixed top-3 left-1/2 z-10 flex -translate-x-1/2 items-center gap-2 rounded-full border border-white/15 bg-[#1B222C]/90 px-3.5 py-1.5 text-[12px] text-white shadow-lg backdrop-blur-md transition-all duration-200 ${
          showBar ? "translate-y-0 opacity-100" : "pointer-events-none -translate-y-4 opacity-0"
        }`}
      >
        <span
          className={`h-2 w-2 rounded-full ${
            wsState === "live" ? "bg-[#22C55E]" : "bg-[#F59E0B] animate-pulse"
          }`}
        />
        <span className="font-medium whitespace-nowrap">
          {status.peer_name ?? "主控电脑"}
        </span>
        <span className="text-white/65 tabular-nums whitespace-nowrap">
          {frameSize.w || status.width}×{frameSize.h || status.height} ·{" "}
          {Math.round(status.actual_fps)} FPS · {formatSize(status.bandwidth_bps)}/s
        </span>
        <div className="h-3.5 w-px bg-white/15" />

        {status.allow_reverse_input && (
          <button
            onClick={() => setReverseControl((v) => !v)}
            title="开启后可在本机直接点击、滚轮和键入投屏过来的窗口"
            className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap transition ${
              reverseControl
                ? "bg-[#0F7B5C] text-white"
                : "bg-white/10 text-white/80 hover:bg-white/20"
            }`}
          >
            <MousePointerClick className="h-3 w-3" />
            {reverseControl ? "反向操控: 开" : "反向操控: 关"}
          </button>
        )}

        <button
          onClick={cycleFitMode}
          title="切换缩放比例：自适应 / 1:1 原始像素 / 铺满"
          className="inline-flex items-center gap-1 rounded-full bg-white/10 px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap text-white transition hover:bg-white/20"
        >
          <Expand className="h-3 w-3" />
          {fitLabel}
        </button>

        <button
          onClick={() => setShowStats((v) => !v)}
          title="性能遥测 (Ctrl+Alt+Shift+I)"
          className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium transition ${
            showStats ? "bg-[#0067C0] text-white" : "bg-white/10 text-white hover:bg-white/20"
          }`}
        >
          <Activity className="h-3 w-3" />
        </button>

        <button
          onClick={() => {
            const ws = wsRef.current;
            if (ws && ws.readyState === WebSocket.OPEN) {
              ws.send(JSON.stringify({ t: "request_keyframe" }));
            }
          }}
          title="强制刷新无损完整关键帧 (Ctrl+Alt+Shift+R)"
          className="inline-flex items-center gap-1 rounded-full bg-white/10 px-2 py-0.5 text-[11px] font-medium text-white transition hover:bg-white/20"
        >
          <RefreshCw className="h-3 w-3" />
        </button>

        <button
          onClick={handleScreenshot}
          title="截取当前副屏画面为 PNG"
          className="inline-flex items-center gap-1 rounded-full bg-white/10 px-2 py-0.5 text-[11px] font-medium text-white transition hover:bg-white/20"
        >
          <Camera className="h-3 w-3" />
        </button>

        <button
          onClick={() => setIsFullscreen((v) => !v)}
          title="在无边框全屏与可缩放窗口模式之间切换 (F11)"
          className="inline-flex items-center gap-1 rounded-full bg-white/10 px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap text-white transition hover:bg-white/20"
        >
          {isFullscreen ? <Minimize2 className="h-3 w-3" /> : <Maximize2 className="h-3 w-3" />}
          {isFullscreen ? "窗口模式" : "全屏 (F11)"}
        </button>

        <button
          onClick={onExitFullscreen}
          className="inline-flex items-center gap-1 rounded-full bg-white/10 px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap text-white transition hover:bg-white/20"
        >
          返回工作台 (Esc)
        </button>
        <button
          onClick={onStopSession}
          className="inline-flex items-center gap-1 rounded-full bg-[#C42B1C]/85 px-2.5 py-0.5 text-[11px] font-medium whitespace-nowrap text-white transition hover:bg-[#C42B1C]"
        >
          <PowerOff className="h-3 w-3" />
          断开
        </button>
      </div>
    </div>
  );
}
