import { useEffect, useState } from "react";
import {
  AlertTriangle,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  CheckCircle2,
  Maximize2,
  Monitor,
  MonitorCheck,
  MonitorPlay,
  MousePointerClick,
  Play,
  Power,
  RefreshCw,
  SlidersHorizontal,
  Sparkles,
  Square,
} from "lucide-react";
import { formatSize } from "./FileIcon";
import type {
  DisplayConfig,
  DisplayInfoResponse,
  DisplayMode,
  MonitorSide,
  TrustedPeerView,
} from "./types";

interface DisplayPanelProps {
  info: DisplayInfoResponse | null;
  trustedPeers: TrustedPeerView[];
  activePeerId: string | null;
  busy: boolean;
  onRefresh: () => void;
  onToggleDriver: (enable: boolean) => void;
  onExtendLayout: (monitorId: string | undefined, side: MonitorSide) => void;
  onLoadModes: (monitorId: string) => Promise<DisplayMode[]>;
  onSetResolution: (monitorId: string, width: number, height: number, refreshHz?: number) => void;
  onUpdateConfig: (patch: Partial<DisplayConfig>) => void;
  onStartHost: (peerId: string, monitorId: string | null, fps: number) => void;
  onStopSession: () => void;
  onOpenViewer: () => void;
  onGoDevices: () => void;
}

function calcSavedPct(rawBps: number, compBps: number): number | null {
  if (rawBps <= 0 || compBps <= 0 || compBps >= rawBps) return null;
  return Math.round(((rawBps - compBps) / rawBps) * 100);
}

export function DisplayPanel({
  info,
  trustedPeers,
  activePeerId,
  busy,
  onRefresh,
  onToggleDriver,
  onExtendLayout,
  onLoadModes,
  onSetResolution,
  onUpdateConfig,
  onStartHost,
  onStopSession,
  onOpenViewer,
  onGoDevices,
}: DisplayPanelProps) {
  const monitors = info?.monitors ?? [];
  const vdd = info?.virtual_driver ?? null;
  const cfg = info?.config ?? null;
  const st = info?.status ?? null;

  const autoMonitor =
    monitors.find((m) => m.is_virtual) ??
    monitors.find((m) => !m.is_primary) ??
    monitors[0] ??
    null;

  const selectedMonitorId =
    (cfg?.monitor_id && monitors.some((m) => m.id === cfg.monitor_id)
      ? cfg.monitor_id
      : autoMonitor?.id) ?? null;

  const selectedMonitor = monitors.find((m) => m.id === selectedMonitorId) ?? null;
  const secondaryMonitor =
    monitors.find((m) => m.is_virtual) ?? monitors.find((m) => !m.is_primary) ?? null;

  const [modes, setModes] = useState<DisplayMode[]>([]);
  const [selectedModeKey, setSelectedModeKey] = useState("");

  useEffect(() => {
    if (!selectedMonitorId) {
      setModes([]);
      return;
    }
    let cancelled = false;
    onLoadModes(selectedMonitorId)
      .then((list) => {
        if (cancelled) return;
        // Deduplicate by resolution keeping highest refresh (prefer 60Hz if available)
        const byRes = new Map<string, DisplayMode>();
        for (const m of list) {
          const key = `${m.width}x${m.height}`;
          const prev = byRes.get(key);
          if (!prev || m.refresh_hz === 60 || (prev.refresh_hz !== 60 && m.refresh_hz > prev.refresh_hz)) {
            byRes.set(key, m);
          }
        }
        const deduped = Array.from(byRes.values());
        setModes(deduped);
        if (selectedMonitor) {
          const cur = deduped.find(
            (m) => m.width === selectedMonitor.width && m.height === selectedMonitor.height,
          );
          setSelectedModeKey(cur ? `${cur.width}x${cur.height}@${cur.refresh_hz}` : "");
        }
      })
      .catch(() => {
        if (!cancelled) setModes([]);
      });
    return () => {
      cancelled = true;
    };
  }, [onLoadModes, selectedMonitor?.height, selectedMonitor?.width, selectedMonitorId]);

  const targetPeerId =
    (cfg?.target_peer_id && trustedPeers.some((p) => p.device_id === cfg.target_peer_id)
      ? cfg.target_peer_id
      : activePeerId) ??
    trustedPeers[0]?.device_id ??
    null;

  const targetPeer = trustedPeers.find((p) => p.device_id === targetPeerId) ?? null;
  const fps = cfg?.fps ?? 30;
  const isHostActive = Boolean(st?.active && st.role === "host");
  const isViewerActive = Boolean(st?.active && st.role === "viewer");
  const savedPct = st ? calcSavedPct(st.raw_bandwidth_bps, st.bandwidth_bps) : null;

  return (
    <main className="mx-auto flex w-full max-w-4xl flex-1 flex-col gap-5 overflow-y-auto px-8 py-7">
      {/* Header */}
      <div className="flex items-end justify-between gap-4">
        <div>
          <h2 className="text-[20px] font-semibold text-[#1B222C]">扩展副屏</h2>
          <p className="mt-1 text-[13px] text-[#5B6676]">
            把另一台电脑变成第二块扩展显示器，Word、PPT、浏览器可直接按住标题栏拖到对端屏幕查看，并支持对端反向键鼠操作。
          </p>
        </div>
        <button
          onClick={onRefresh}
          disabled={busy}
          className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:bg-[#F0F3F7] disabled:opacity-50"
        >
          <RefreshCw className="h-3.5 w-3.5 shrink-0" />
          刷新显示器
        </button>
      </div>

      {/* Live Host Session Banner */}
      {isHostActive && st && (
        <section className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-[#0F7B5C]/25 bg-[#E9F6F1] px-5 py-4">
          <div className="flex items-center gap-3.5">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-[#0F7B5C] text-white">
              <MonitorPlay className="h-5 w-5" />
            </div>
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <p className="text-[14px] font-semibold text-[#0B5B44]">
                  正在向 {st.peer_name ?? "对端电脑"} 推流扩展副屏
                </p>
                {st.resolution_matched && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-white/80 px-2 py-0.5 text-[10px] font-medium text-[#0F7B5C]">
                    <Sparkles className="h-3 w-3" />
                    1:1 分辨率匹配
                  </span>
                )}
                {st.allow_reverse_input && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-white/80 px-2 py-0.5 text-[10px] font-medium text-[#0067C0]">
                    <MousePointerClick className="h-3 w-3" />
                    支持副屏反向操控
                  </span>
                )}
                {st.active_codec && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-white/80 px-2 py-0.5 text-[10px] font-mono font-medium text-[#0F7B5C]">
                    {st.active_codec === "LDJ1" ? "LDJ1 流畅视频" : "LDD1 无损文字"}
                  </span>
                )}
              </div>
              <p className="mt-1 text-[12px] text-[#0F7B5C] tabular-nums">
                {st.width}×{st.height} · 实时 {Math.round(st.actual_fps)} / {st.target_fps} FPS ·{" "}
                {formatSize(st.bandwidth_bps)}/s
                {savedPct !== null ? `（LZ4 省 ${savedPct}% 带宽）` : ""} · 脏块 {st.dirty_tiles_per_sec}/s
                {st.frames_skipped_idle > 0 ? ` · 静止零流量 ${st.frames_skipped_idle} 帧` : ""}
              </p>
            </div>
          </div>
          <button
            onClick={onStopSession}
            disabled={busy}
            className="inline-flex items-center gap-1.5 rounded-md bg-[#C42B1C] px-4 py-2 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#A62216] disabled:opacity-50"
          >
            <Square className="h-3.5 w-3.5 fill-current" />
            停止扩展副屏
          </button>
        </section>
      )}

      {/* Live Viewer Session Banner */}
      {isViewerActive && st && (
        <section className="flex flex-wrap items-center justify-between gap-4 rounded-xl border border-[#0067C0]/25 bg-[#EBF3FC] px-5 py-4">
          <div className="flex items-center gap-3.5">
            <div className="flex h-10 w-10 shrink-0 items-center justify-center rounded-lg bg-[#0067C0] text-white">
              <MonitorCheck className="h-5 w-5" />
            </div>
            <div>
              <p className="text-[14px] font-semibold text-[#004E93]">
                本机正在作为 {st.peer_name ?? "主控电脑"} 的扩展副屏
              </p>
              <p className="mt-0.5 text-[12px] text-[#0067C0] tabular-nums">
                {st.width}×{st.height} · 实时 {Math.round(st.actual_fps)} FPS ·{" "}
                {formatSize(st.bandwidth_bps)}/s
                {st.allow_reverse_input ? " · 可在全屏画面中直接点击/滚轮反向操作" : ""}
              </p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            <button
              onClick={onOpenViewer}
              className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-3.5 py-2 text-[12px] font-medium text-white transition hover:bg-[#005BA9]"
            >
              <Maximize2 className="h-3.5 w-3.5" />
              全屏显示
            </button>
            <button
              onClick={onStopSession}
              className="inline-flex items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-white px-3.5 py-2 text-[12px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
            >
              断开接收
            </button>
          </div>
        </section>
      )}

      {/* Step 1: Virtual Display Driver Card */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-4">
          <div className="flex items-start gap-3">
            <div
              className={`mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-lg ${
                vdd?.enabled
                  ? "bg-[#E9F6F1] text-[#0F7B5C]"
                  : vdd?.installed
                    ? "bg-[#FEF4E5] text-[#9A5B00]"
                    : "bg-[#F0F3F7] text-[#5B6676]"
              }`}
            >
              <Monitor className="h-5 w-5" strokeWidth={1.8} />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h3 className="text-[14px] font-semibold text-[#1B222C]">
                  1. 本机虚拟扩展屏驱动
                </h3>
                {vdd?.enabled && (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[#E9F6F1] px-2 py-0.5 text-[11px] font-medium text-[#0F7B5C]">
                    <CheckCircle2 className="h-3 w-3" />
                    已启用
                  </span>
                )}
                {vdd?.installed && !vdd.enabled && (
                  <span className="rounded-full bg-[#FEF4E5] px-2 py-0.5 text-[11px] font-medium text-[#9A5B00]">
                    已安装 · 未启用
                  </span>
                )}
              </div>
              <p className="mt-1 text-[12px] text-[#5B6676]">
                {vdd?.installed
                  ? vdd.enabled
                    ? `已检测到 ${vdd.driver_name ?? "虚拟显示器驱动"} 并处于活动状态，可直接把 Word/PPT 窗口拖到虚拟扩展屏。`
                    : `本机已安装 ${vdd.driver_name ?? "虚拟显示器驱动"}，点击右侧按钮一键启用即可获得一块虚拟副屏。`
                  : "未检测到虚拟显示器驱动（如开源 Virtual-Display-Driver / MttVDD）。副电脑作为接收端无需安装驱动，仅主控电脑需要。"}
              </p>
            </div>
          </div>

          {vdd?.installed && (
            <div className="flex items-center gap-2">
              {!vdd.enabled ? (
                <button
                  onClick={() => onToggleDriver(true)}
                  disabled={busy}
                  className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-3.5 py-2 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#005BA9] disabled:opacity-50"
                >
                  <Power className="h-3.5 w-3.5" />
                  一键启用虚拟扩展屏
                </button>
              ) : (
                <button
                  onClick={() => onToggleDriver(false)}
                  disabled={busy || isHostActive}
                  title={isHostActive ? "请先停止扩展副屏推流" : "停用虚拟显示器驱动"}
                  className="inline-flex items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#5B6676] transition hover:bg-[#FDECEA] hover:text-[#C42B1C] disabled:opacity-50"
                >
                  <Power className="h-3.5 w-3.5" />
                  停用虚拟屏
                </button>
              )}
            </div>
          )}
        </div>

        {/* Quick monitor positioning */}
        {secondaryMonitor && (
          <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-[#F0F2F6] pt-3.5">
            <span className="text-[12px] text-[#5B6676]">
              虚拟副屏相对于主屏的拖拽方位（同步写入 Windows 显示布局）：
            </span>
            <div className="flex flex-wrap items-center gap-1.5">
              {(
                [
                  { side: "left" as MonitorSide, label: "左侧", icon: ArrowLeft },
                  { side: "right" as MonitorSide, label: "右侧", icon: ArrowRight },
                  { side: "top" as MonitorSide, label: "上方", icon: ArrowUp },
                  { side: "bottom" as MonitorSide, label: "下方", icon: ArrowDown },
                ] as const
              ).map(({ side, label, icon: Icon }) => (
                <button
                  key={side}
                  onClick={() => onExtendLayout(secondaryMonitor.id, side)}
                  disabled={busy}
                  className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-[#FAFBFD] px-2.5 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0] disabled:opacity-50"
                >
                  <Icon className="h-3.5 w-3.5" />
                  {label}
                </button>
              ))}
            </div>
          </div>
        )}
      </section>

      {/* Step 2: Select Monitor & Resolution */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h3 className="text-[14px] font-semibold text-[#1B222C]">
              2. 选择要投送到对端的屏幕与分辨率
            </h3>
            <p className="mt-0.5 text-[12px] text-[#5B6676]">
              系统已检测到 {monitors.length} 块活跃显示器。推荐选择「虚拟扩展屏」以实现无缝拖拽窗口。
            </p>
          </div>

          {selectedMonitor && modes.length > 0 && (
            <div className="flex items-center gap-2">
              <SlidersHorizontal className="h-3.5 w-3.5 text-[#5B6676]" />
              <select
                value={selectedModeKey}
                onChange={(e) => {
                  const val = e.target.value;
                  setSelectedModeKey(val);
                  const m = modes.find((x) => `${x.width}x${x.height}@${x.refresh_hz}` === val);
                  if (m && selectedMonitor) {
                    onSetResolution(selectedMonitor.id, m.width, m.height, m.refresh_hz);
                  }
                }}
                disabled={busy}
                className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] text-[#1B222C] tabular-nums focus:border-[#0067C0] focus:outline-none"
              >
                {modes.map((m) => {
                  const k = `${m.width}x${m.height}@${m.refresh_hz}`;
                  return (
                    <option key={k} value={k}>
                      {m.width} × {m.height} ({m.refresh_hz}Hz)
                    </option>
                  );
                })}
              </select>
            </div>
          )}
        </div>

        {/* Visual Multi-Monitor Topology Preview */}
        {monitors.length > 0 && (() => {
          const minX = Math.min(...monitors.map((m) => m.x));
          const minY = Math.min(...monitors.map((m) => m.y));
          const maxX = Math.max(...monitors.map((m) => m.x + m.width));
          const maxY = Math.max(...monitors.map((m) => m.y + m.height));
          const spanX = Math.max(1, maxX - minX);
          const spanY = Math.max(1, maxY - minY);
          const boxW = 480;
          const boxH = 128;
          const scale = Math.min((boxW - 24) / spanX, (boxH - 24) / spanY);
          const offsetX = (boxW - spanX * scale) / 2;
          const offsetY = (boxH - spanY * scale) / 2;

          return (
            <div className="mt-4 flex flex-col items-center rounded-xl border border-[#E5E9F0] bg-[#F7F8FA] p-3">
              <div className="relative" style={{ width: boxW, height: boxH }}>
                {monitors.map((mon, idx) => {
                  const left = offsetX + (mon.x - minX) * scale;
                  const top = offsetY + (mon.y - minY) * scale;
                  const w = Math.max(54, mon.width * scale);
                  const h = Math.max(36, mon.height * scale);
                  const selected = mon.id === selectedMonitorId;
                  return (
                    <button
                      key={mon.id}
                      type="button"
                      onClick={() => onUpdateConfig({ monitor_id: mon.id })}
                      style={{ left, top, width: w, height: h }}
                      className={`absolute flex flex-col items-center justify-center rounded-lg border-2 px-2 text-center transition ${
                        selected
                          ? "border-[#0067C0] bg-[#EBF3FC] text-[#004E93] shadow-xs"
                          : mon.is_primary
                            ? "border-[#CBD3DE] bg-white text-[#1B222C] hover:border-[#94A3B8]"
                            : "border-[#BFE6D7] bg-[#E9F6F1] text-[#0B5B44] hover:border-[#0F7B5C]"
                      }`}
                    >
                      <span className="text-[11px] font-semibold">
                        {mon.is_virtual ? `副屏 ${idx + 1}` : mon.is_primary ? "主屏" : `屏 ${idx + 1}`}
                      </span>
                      <span className="text-[10px] opacity-75 tabular-nums">
                        {mon.width}×{mon.height}
                      </span>
                    </button>
                  );
                })}
              </div>
              <p className="mt-1 text-[11px] text-[#8792A2]">
                实时 Windows 多屏空间拓扑（点击屏幕块即可切换投送目标）
              </p>
            </div>
          );
        })()}

        <div className="mt-4 grid grid-cols-1 gap-3 sm:grid-cols-2">
          {monitors.map((mon) => {
            const selected = mon.id === selectedMonitorId;
            return (
              <button
                key={mon.id}
                onClick={() => onUpdateConfig({ monitor_id: mon.id })}
                className={`flex items-start justify-between rounded-xl border p-4 text-left transition ${
                  selected
                    ? "border-[#0067C0] bg-[#EBF3FC]/65 ring-1 ring-[#0067C0]/25"
                    : "border-[#E5E9F0] bg-[#FAFBFD] hover:border-[#CBD3DE] hover:bg-white"
                }`}
              >
                <div className="min-w-0">
                  <div className="flex items-center gap-2">
                    <span className="truncate text-[13px] font-semibold text-[#1B222C]">
                      {mon.friendly_name}
                    </span>
                    {mon.is_virtual && (
                      <span className="shrink-0 rounded-full bg-[#E9F6F1] px-2 py-0.5 text-[10px] font-medium text-[#0F7B5C]">
                        推荐
                      </span>
                    )}
                    {mon.is_primary && (
                      <span className="shrink-0 rounded-full bg-[#F0F3F7] px-2 py-0.5 text-[10px] font-medium text-[#5B6676]">
                        主屏
                      </span>
                    )}
                  </div>
                  <p className="mt-1 truncate text-[12px] text-[#5B6676]">{mon.adapter_name}</p>
                  <p className="mt-1 text-[11px] text-[#8792A2] tabular-nums">
                    分辨率 {mon.width}×{mon.height} · 坐标 ({mon.x}, {mon.y})
                  </p>
                </div>
                <div
                  className={`mt-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded-full border ${
                    selected
                      ? "border-[#0067C0] bg-[#0067C0] text-white"
                      : "border-[#CBD3DE] bg-white"
                  }`}
                >
                  {selected && <span className="h-2 w-2 rounded-full bg-white" />}
                </div>
              </button>
            );
          })}
        </div>

        {selectedMonitor?.is_primary && monitors.length === 1 && (
          <div className="mt-3.5 flex items-center gap-2 rounded-lg border border-[#F3D8A8] bg-[#FEF4E5] px-3.5 py-2.5 text-[12px] text-[#8A5100]">
            <AlertTriangle className="h-4 w-4 shrink-0" />
            <span>
              当前仅检测到 1 块主显示器。若现在开启将镜像本机主屏；请先在上方点击「一键启用虚拟扩展屏」，再把 Word / PPT 拖过去。
            </span>
          </div>
        )}
      </section>

      {/* Step 3: Target Peer & Launch */}
      <section className="fluent-card rounded-xl p-5">
        <h3 className="text-[14px] font-semibold text-[#1B222C]">3. 推流、分辨率匹配与反向操控</h3>

        <div className="mt-4 grid grid-cols-1 gap-4 sm:grid-cols-2">
          <div>
            <label className="mb-1.5 block text-[12px] font-medium text-[#1B222C]">
              作为副屏的对端电脑
            </label>
            {trustedPeers.length === 0 ? (
              <button
                onClick={onGoDevices}
                className="w-full rounded-md border border-dashed border-[#CBD3DE] bg-[#FAFBFD] px-3 py-2 text-[12px] text-[#0067C0] hover:bg-[#EBF3FC]"
              >
                尚未配对设备，点击前往配对 →
              </button>
            ) : (
              <select
                value={targetPeerId ?? ""}
                onChange={(e) => onUpdateConfig({ target_peer_id: e.target.value || null })}
                className="w-full rounded-md border border-[#D3DAE4] bg-white px-3 py-2 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
              >
                {trustedPeers.map((tp) => (
                  <option key={tp.device_id} value={tp.device_id}>
                    {tp.display_name} {tp.online ? "（在线）" : "（离线）"}
                  </option>
                ))}
              </select>
            )}
          </div>

          <div>
            <label className="mb-1.5 block text-[12px] font-medium text-[#1B222C]">
              画面帧率
            </label>
            <div className="grid grid-cols-2 gap-2">
              {[
                { val: 30, label: "30 FPS · 办公文档" },
                { val: 60, label: "60 FPS · 丝滑演示" },
              ].map((opt) => (
                <button
                  key={opt.val}
                  onClick={() => onUpdateConfig({ fps: opt.val })}
                  className={`rounded-md border px-3 py-2 text-[12px] font-medium transition ${
                    fps === opt.val
                      ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                      : "border-[#D3DAE4] bg-white text-[#5B6676] hover:bg-[#F7F8FA]"
                  }`}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>
        </div>

        <div className="mt-4">
          <label className="mb-1.5 block text-[12px] font-medium text-[#1B222C]">
            画面编码策略（动态无损文字 / 60fps 流畅视频）
          </label>
          <div className="grid grid-cols-1 gap-2 sm:grid-cols-3">
            {(
              [
                {
                  val: "auto",
                  title: "智能自适应（推荐）",
                  desc: "静态文字 100% 无损 LDD1，大画面播放视频自动切 LDJ1，停止即还原锐利",
                },
                {
                  val: "lossless_text",
                  title: "纯无损文字 (LDD1)",
                  desc: "Word / PPT / 代码全程零压缩失真",
                },
                {
                  val: "smooth_video",
                  title: "流畅视频 (60fps LDJ1)",
                  desc: "高动态视频/电影带宽降低 5–10 倍，更流畅",
                },
              ] as const
            ).map((opt) => {
              const active = (cfg?.stream_mode ?? "auto") === opt.val;
              return (
                <button
                  key={opt.val}
                  onClick={() => onUpdateConfig({ stream_mode: opt.val })}
                  className={`rounded-lg border px-3 py-2 text-left transition ${
                    active
                      ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                      : "border-[#D3DAE4] bg-white text-[#374151] hover:bg-[#F7F8FA]"
                  }`}
                >
                  <p className="text-[12px] font-semibold">{opt.title}</p>
                  <p className="mt-0.5 text-[10.5px] opacity-80">{opt.desc}</p>
                </button>
              );
            })}
          </div>
        </div>

        <div className="mt-4 divide-y divide-[#F0F2F6] border-t border-[#F0F2F6] pt-1">
          <div className="flex items-center justify-between py-3">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">
                自动匹配副屏原生分辨率（消除黑边与模糊）
              </p>
              <p className="text-[12px] text-[#8792A2]">
                连接时自动把虚拟扩展屏切换为对端电脑的物理分辨率，实现 1:1 点对点锐利文字显示
              </p>
            </div>
            <button
              onClick={() =>
                onUpdateConfig({ auto_match_resolution: !(cfg?.auto_match_resolution ?? true) })
              }
              className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                (cfg?.auto_match_resolution ?? true) ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
              }`}
            >
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                  (cfg?.auto_match_resolution ?? true) ? "left-[22px]" : "left-0.5"
                }`}
              />
            </button>
          </div>

          <div className="flex items-center justify-between py-3">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">
                允许副屏电脑反向键鼠操作
              </p>
              <p className="text-[12px] text-[#8792A2]">
                可在副屏电脑上直接点击、滚动或键入拖过去的 Word/PPT 窗口（严格限定在扩展屏区域内）
              </p>
            </div>
            <button
              onClick={() =>
                onUpdateConfig({ allow_reverse_input: !(cfg?.allow_reverse_input ?? true) })
              }
              className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                (cfg?.allow_reverse_input ?? true) ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
              }`}
            >
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                  (cfg?.allow_reverse_input ?? true) ? "left-[22px]" : "left-0.5"
                }`}
              />
            </button>
          </div>

          <div className="flex items-center justify-between py-3">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">
                作为副屏接收时自动全屏打开画面
              </p>
              <p className="text-[12px] text-[#8792A2]">
                在另一台电脑点开启后，本机自动进入全屏副屏模式（按 Esc 可随时退出）
              </p>
            </div>
            <button
              onClick={() =>
                onUpdateConfig({ auto_open_viewer: !(cfg?.auto_open_viewer ?? true) })
              }
              className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                (cfg?.auto_open_viewer ?? true) ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
              }`}
            >
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                  (cfg?.auto_open_viewer ?? true) ? "left-[22px]" : "left-0.5"
                }`}
              />
            </button>
          </div>

          <div className="flex items-center justify-between py-3">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">
                断线自动重连扩展副屏
              </p>
              <p className="text-[12px] text-[#8792A2]">
                网线短暂松动或副屏重启后自动重新握手并刷新完整无损关键帧（最多重试 10 次）
              </p>
            </div>
            <button
              onClick={() =>
                onUpdateConfig({ auto_reconnect: !(cfg?.auto_reconnect ?? true) })
              }
              className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                (cfg?.auto_reconnect ?? true) ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
              }`}
            >
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                  (cfg?.auto_reconnect ?? true) ? "left-[22px]" : "left-0.5"
                }`}
              />
            </button>
          </div>
        </div>

        <div className="mt-4 flex flex-wrap items-center justify-between gap-3 border-t border-[#F0F2F6] pt-4">
          <p className="text-[12px] text-[#8792A2]">
            开启扩展副屏时会自动暂停 KVM 键鼠钩子，鼠标可直接顺滑拖着 Word / PPT 穿过边缘。
          </p>
          {isHostActive ? (
            <button
              onClick={onStopSession}
              disabled={busy}
              className="inline-flex items-center gap-1.5 rounded-md bg-[#C42B1C] px-4 py-2 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#A62216] disabled:opacity-50"
            >
              <Square className="h-3.5 w-3.5 fill-current" />
              停止扩展副屏
            </button>
          ) : (
            <button
              onClick={() => {
                if (targetPeerId) {
                  onStartHost(targetPeerId, selectedMonitorId, fps);
                } else {
                  onGoDevices();
                }
              }}
              disabled={busy || !targetPeerId || isViewerActive}
              className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-5 py-2 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#005BA9] disabled:opacity-50"
            >
              <Play className="h-3.5 w-3.5 fill-current" />
              {targetPeer
                ? `开启扩展副屏 → ${targetPeer.display_name}`
                : "请先配对对端电脑"}
            </button>
          )}
        </div>
      </section>
    </main>
  );
}
