import { useEffect, useRef, useState } from "react";
import {
  ArrowLeftRight,
  Cable,
  Cpu,
  Eye,
  FolderOpen,
  Laptop,
  Lock,
  Monitor,
  MonitorOff,
  MonitorPlay,
  Moon,
  RefreshCw,
  RotateCcw,
  Sparkles,
  Sun,
  Volume2,
  VolumeX,
} from "lucide-react";
import type {
  HostHardwareStats,
  QuickScreenAction,
  ScreenControlBothResponse,
  ScreenControlPatch,
  ScreenControlState,
  TrustedPeerView,
} from "./types";

interface WorkspaceHomeProps {
  localHostname: string;
  localDirectIp?: string | null;
  trustedPeers: TrustedPeerView[];
  selectedPeerId: string;
  screenData: ScreenControlBothResponse | null;
  localStats: HostHardwareStats | null;
  remoteStats: HostHardwareStats | null;
  shareCount: number;
  kvmActive: boolean;
  displayActive: boolean;
  audioActiveCount: number;
  busy: boolean;
  onSelectPeer: (peerId: string) => void;
  onRefresh: () => void;
  onApplyScreen: (host: string, patch: ScreenControlPatch) => Promise<void>;
  onSyncToPeer: (peerId: string) => Promise<void>;
  onQuickAction: (host: string, action: QuickScreenAction) => Promise<void>;
  onOpenFileWorkbench: () => void;
  onJumpTab: (tab: "display" | "audio" | "compute" | "devices") => void;
}

function backendLabel(mode: string): string {
  switch (mode) {
    case "hardware_wmi":
      return "硬件背光";
    case "hardware_ddc":
      return "DDC/CI 硬件";
    default:
      return "显卡调光";
  }
}

/** Visual desktop monitor icon whose inner screen dynamically reflects brightness & eye-care warmth! */
function ComputerVisualIcon({
  isLocal,
  online,
  brightness,
  eyeCareEnabled,
  eyeCareStrength,
}: {
  isLocal: boolean;
  online: boolean;
  brightness: number;
  eyeCareEnabled: boolean;
  eyeCareStrength: number;
}) {
  const bNorm = Math.max(0.25, Math.min(1, brightness / 100));
  const warmOpacity = eyeCareEnabled ? Math.min(0.68, (eyeCareStrength / 100) * 0.68) : 0;

  return (
    <div className="relative flex flex-col items-center">
      {/* Monitor Frame */}
      <div
        className={`relative flex h-24 w-36 flex-col items-center justify-center overflow-hidden rounded-2xl border-[3px] shadow-sm transition ${
          !online
            ? "border-[#CBD3DF] bg-[#E5E9F0]"
            : isLocal
              ? "border-[#0067C0] bg-[#0F172A]"
              : "border-[#0F7B5C] bg-[#0F172A]"
        }`}
      >
        {/* Dynamic screen wallpaper layer scaled by brightness */}
        {online ? (
          <>
            <div
              className={`absolute inset-0 transition-all duration-200 ${
                isLocal
                  ? "bg-gradient-to-br from-[#38BDF8] via-[#0284C7] to-[#1E3A8A]"
                  : "bg-gradient-to-br from-[#34D399] via-[#059669] to-[#064E3B]"
              }`}
              style={{ opacity: bNorm }}
            />
            {/* Warm amber Eye-Care filter preview */}
            {warmOpacity > 0 && (
              <div
                className="absolute inset-0 bg-[#FF9800] mix-blend-multiply transition-opacity duration-200"
                style={{ opacity: warmOpacity }}
              />
            )}
            {/* Subtle glass sheen & center emblem */}
            <div className="relative z-10 flex flex-col items-center gap-1 text-white drop-shadow-xs">
              {isLocal ? (
                <Monitor className="h-7 w-7 opacity-95" strokeWidth={1.8} />
              ) : (
                <Laptop className="h-7 w-7 opacity-95" strokeWidth={1.8} />
              )}
              <div className="flex items-center gap-1 rounded-full bg-black/25 px-2 py-0.5 text-[10px] font-medium backdrop-blur-xs">
                <Sun className="h-2.5 w-2.5" />
                <span className="tabular-nums">{brightness}%</span>
                {eyeCareEnabled && (
                  <>
                    <span className="opacity-60">·</span>
                    <Moon className="h-2.5 w-2.5 text-[#FDE68A]" />
                  </>
                )}
              </div>
            </div>
          </>
        ) : (
          <div className="flex flex-col items-center gap-1 text-[#8792A2]">
            <MonitorOff className="h-6 w-6" />
            <span className="text-[10px]">未在线</span>
          </div>
        )}
      </div>
      {/* Monitor Neck & Base Stand */}
      <div className="h-2.5 w-6 bg-[#CBD3DF]" />
      <div className="h-1.5 w-16 rounded-full bg-[#CBD3DF]" />
    </div>
  );
}

interface PcControlCardProps {
  host: string;
  hostname: string;
  isLocal: boolean;
  online: boolean;
  ipHint?: string | null;
  state: ScreenControlState | null;
  hwStats: HostHardwareStats | null;
  errorText?: string | null;
  peerSelector?: React.ReactNode;
  onApply: (patch: ScreenControlPatch) => Promise<void>;
  onAction: (action: QuickScreenAction) => Promise<void>;
  onConnectPrompt?: () => void;
}

function PcControlCard({
  host: _host,
  hostname,
  isLocal,
  online,
  ipHint,
  state,
  hwStats,
  errorText,
  peerSelector,
  onApply,
  onAction,
  onConnectPrompt,
}: PcControlCardProps) {
  const [draftBrightness, setDraftBrightness] = useState<number>(state?.brightness ?? 100);
  const [draftEyeStrength, setDraftEyeStrength] = useState<number>(state?.eye_care_strength ?? 45);
  const [draftVolume, setDraftVolume] = useState<number>(state?.volume ?? 100);
  const draggingRef = useRef(false);
  const debounceTimerRef = useRef<number | null>(null);

  useEffect(() => {
    if (!state || draggingRef.current) return;
    setDraftBrightness(state.brightness);
    setDraftEyeStrength(state.eye_care_strength);
    setDraftVolume(state.volume);
  }, [state]);

  useEffect(() => {
    return () => {
      if (debounceTimerRef.current) window.clearTimeout(debounceTimerRef.current);
    };
  }, []);

  const scheduleApply = (patch: ScreenControlPatch) => {
    draggingRef.current = true;
    if (debounceTimerRef.current) window.clearTimeout(debounceTimerRef.current);
    debounceTimerRef.current = window.setTimeout(() => {
      draggingRef.current = false;
      void onApply(patch);
    }, 130);
  };

  const disabled = !online || !state;
  const eyeEnabled = state?.eye_care_enabled ?? false;
  const muted = state?.muted ?? false;
  const kelvin = eyeEnabled
    ? Math.round(6500 - (draftEyeStrength / 100) * 3800)
    : 6500;

  return (
    <div
      className={`fluent-card flex flex-col rounded-2xl border p-5 transition ${
        isLocal
          ? "border-[#C5DDF7] bg-white"
          : online
            ? "border-[#B6E2D3] bg-white"
            : "border-[#E5E9F0] bg-[#FAFBFD]"
      }`}
    >
      {/* Top Role Pill + Optional Peer Selector */}
      <div className="flex items-center justify-between gap-2">
        <span
          className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-0.5 text-[11px] font-semibold ${
            isLocal
              ? "bg-[#0067C0] text-white"
              : online
                ? "bg-[#0F7B5C] text-white"
                : "bg-[#E5E9F0] text-[#5B6676]"
          }`}
        >
          <span
            className={`h-1.5 w-1.5 rounded-full ${
              isLocal || online ? "bg-white" : "bg-[#8792A2]"
            }`}
          />
          {isLocal ? "本机" : online ? "对端 · 在线" : "对端 · 离线"}
        </span>
        {peerSelector ??
          (ipHint && (
            <span className="font-mono text-[11px] text-[#8792A2]">{ipHint}</span>
          ))}
      </div>

      {/* Big Visual Computer Icon + Hostname */}
      <div className="mt-4 flex flex-col items-center text-center">
        <ComputerVisualIcon
          isLocal={isLocal}
          online={online}
          brightness={draftBrightness}
          eyeCareEnabled={eyeEnabled}
          eyeCareStrength={draftEyeStrength}
        />
        <h3 className="mt-3 text-[16px] font-bold tracking-tight text-[#1B222C]">
          {hostname}
        </h3>
        <p className="mt-0.5 text-[11px] text-[#8792A2]">
          {isLocal
            ? `当前操控电脑${state ? ` · ${backendLabel(state.brightness_mode)}` : ""}`
            : online
              ? `远程直连受控${state ? ` · ${backendLabel(state.brightness_mode)}` : ""}`
              : "等待对端上线或完成配对"}
        </p>

        {/* Compact Live Hardware Telemetry Strip */}
        {online && hwStats && (
          <div className="mt-2.5 flex flex-wrap items-center justify-center gap-1.5 text-[10px] font-medium tabular-nums">
            <span className="rounded-md bg-[#F0F3F7] px-2 py-0.5 text-[#374151]">
              CPU {Math.round(hwStats.cpu_usage_percent)}%
            </span>
            <span className="rounded-md bg-[#F0F3F7] px-2 py-0.5 text-[#374151]">
              RAM {(hwStats.memory_used_bytes / 1073741824).toFixed(1)}/
              {(hwStats.memory_total_bytes / 1073741824).toFixed(0)}G
            </span>
            {hwStats.gpus.slice(0, 1).map((g) => (
              <span
                key={g.name}
                className="rounded-md bg-[#E9F6F1] px-2 py-0.5 text-[#0F7B5C]"
                title={g.name}
              >
                {g.name.replace(/^NVIDIA\s+GeForce\s+/i, "")}
                {g.temperature_c !== null ? ` ${Math.round(g.temperature_c)}°C` : ""}
                {g.memory_used_mb !== null && g.memory_total_mb !== null
                  ? ` · ${(g.memory_used_mb / 1024).toFixed(1)}/${(g.memory_total_mb / 1024).toFixed(0)}G`
                  : ""}
              </span>
            ))}
          </div>
        )}
      </div>

      {/* Screen & Quick Controls Dock Underneath Icon */}
      {!online && !isLocal ? (
        <div className="mt-5 flex flex-1 flex-col items-center justify-center rounded-xl border border-dashed border-[#D3DAE4] bg-white/80 p-6 text-center">
          <p className="text-[12px] text-[#5B6676]">
            {errorText || "暂未检测到在线的对端电脑，配对并上线后即可直接调节对端亮度与护眼模式。"}
          </p>
          {onConnectPrompt && (
            <button
              type="button"
              onClick={onConnectPrompt}
              className="mt-3 rounded-lg bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white hover:bg-[#005BA9]"
            >
              前往设备配对
            </button>
          )}
        </div>
      ) : (
        <div className="mt-5 space-y-3.5 border-t border-[#EEF1F5] pt-4">
          {errorText && (
            <div className="rounded-lg bg-[#FEF4E5] px-3 py-1.5 text-[11px] text-[#9A5B00]">
              {errorText}
            </div>
          )}

          {/* 1. Brightness Control */}
          <div className="rounded-xl bg-[#F7F8FA] p-3">
            <div className="mb-1.5 flex items-center justify-between text-[12px]">
              <span className="flex items-center gap-1.5 font-semibold text-[#1B222C]">
                <Sun className="h-4 w-4 text-[#D97706]" />
                屏幕亮度
              </span>
              <span className="font-mono text-[12px] font-semibold text-[#1B222C] tabular-nums">
                {draftBrightness}%
              </span>
            </div>
            <input
              type="range"
              min={10}
              max={100}
              disabled={disabled}
              value={draftBrightness}
              onChange={(e) => {
                const v = Number(e.target.value);
                setDraftBrightness(v);
                scheduleApply({ brightness: v });
              }}
              className="h-1.5 w-full cursor-pointer accent-[#D97706] disabled:cursor-not-allowed disabled:opacity-45"
            />
            <div className="mt-1.5 flex items-center justify-between gap-1 text-[10px]">
              {[30, 60, 80, 100].map((lvl) => (
                <button
                  key={lvl}
                  type="button"
                  disabled={disabled}
                  onClick={() => {
                    setDraftBrightness(lvl);
                    void onApply({ brightness: lvl });
                  }}
                  className={`flex-1 rounded-md py-0.5 font-medium transition ${
                    Math.abs(draftBrightness - lvl) <= 3
                      ? "bg-[#FEF4E5] text-[#9A5B00] ring-1 ring-[#F3D8A8]"
                      : "bg-white text-[#5B6676] hover:bg-[#EEF1F5]"
                  } disabled:opacity-45`}
                >
                  {lvl}%
                </button>
              ))}
            </div>
          </div>

          {/* 2. Eye-Care / Blue-Light Filter */}
          <div
            className={`rounded-xl p-3 transition ${
              eyeEnabled
                ? "bg-[#FEF7EC] ring-1 ring-[#F5D6A8]"
                : "bg-[#F7F8FA]"
            }`}
          >
            <div className="flex items-center justify-between gap-2">
              <span className="flex items-center gap-1.5 text-[12px] font-semibold text-[#1B222C]">
                <Eye className={`h-4 w-4 ${eyeEnabled ? "text-[#B45309]" : "text-[#5B6676]"}`} />
                护眼模式
                <span className="font-mono text-[10px] font-normal text-[#8792A2]">
                  {kelvin}K
                </span>
              </span>
              <button
                type="button"
                disabled={disabled}
                onClick={() =>
                  void onApply({
                    eye_care_enabled: !eyeEnabled,
                    eye_care_strength: draftEyeStrength,
                  })
                }
                className={`inline-flex items-center gap-1 rounded-full px-2.5 py-0.5 text-[11px] font-semibold transition ${
                  eyeEnabled
                    ? "bg-[#B45309] text-white hover:bg-[#92400E]"
                    : "bg-white text-[#5B6676] ring-1 ring-[#D3DAE4] hover:bg-[#EEF1F5]"
                } disabled:opacity-45`}
              >
                <Moon className="h-3 w-3" />
                {eyeEnabled ? "已开启" : "已关闭"}
              </button>
            </div>

            <div className="mt-2 flex items-center gap-2">
              <span className="text-[10px] text-[#8792A2]">暖度</span>
              <input
                type="range"
                min={10}
                max={100}
                disabled={disabled}
                value={draftEyeStrength}
                onChange={(e) => {
                  const v = Number(e.target.value);
                  setDraftEyeStrength(v);
                  scheduleApply({ eye_care_enabled: true, eye_care_strength: v });
                }}
                className="h-1.5 flex-1 cursor-pointer accent-[#B45309] disabled:opacity-45"
              />
              <span className="w-8 text-right font-mono text-[11px] text-[#5B6676] tabular-nums">
                {draftEyeStrength}%
              </span>
            </div>

            <div className="mt-2 grid grid-cols-3 gap-1.5 text-[10px]">
              <button
                type="button"
                disabled={disabled}
                onClick={() => void onApply({ eye_care_enabled: false })}
                className={`rounded-md py-1 font-medium transition ${
                  !eyeEnabled
                    ? "bg-[#0067C0] text-white"
                    : "bg-white text-[#5B6676] hover:bg-[#EEF1F5]"
                } disabled:opacity-45`}
              >
                标准原色
              </button>
              <button
                type="button"
                disabled={disabled}
                onClick={() => {
                  setDraftEyeStrength(40);
                  void onApply({ eye_care_enabled: true, eye_care_strength: 40 });
                }}
                className={`rounded-md py-1 font-medium transition ${
                  eyeEnabled && draftEyeStrength <= 55
                    ? "bg-[#B45309] text-white"
                    : "bg-white text-[#5B6676] hover:bg-[#EEF1F5]"
                } disabled:opacity-45`}
              >
                柔和办公
              </button>
              <button
                type="button"
                disabled={disabled}
                onClick={() => {
                  setDraftEyeStrength(78);
                  void onApply({ eye_care_enabled: true, eye_care_strength: 78 });
                }}
                className={`rounded-md py-1 font-medium transition ${
                  eyeEnabled && draftEyeStrength > 55
                    ? "bg-[#B45309] text-white"
                    : "bg-white text-[#5B6676] hover:bg-[#EEF1F5]"
                } disabled:opacity-45`}
              >
                深夜护眼
              </button>
            </div>
          </div>

          {/* 3. Quick Master Volume + Utility Actions */}
          <div className="flex items-center gap-2 rounded-xl bg-[#F7F8FA] px-3 py-2">
            <button
              type="button"
              disabled={disabled}
              onClick={() => void onApply({ muted: !muted })}
              title={muted ? "取消静音" : "一键静音"}
              className={`rounded-md p-1 transition ${
                muted
                  ? "bg-[#FDECEA] text-[#C42B1C]"
                  : "text-[#5B6676] hover:bg-[#E5E9F0] hover:text-[#1B222C]"
              }`}
            >
              {muted ? <VolumeX className="h-3.5 w-3.5" /> : <Volume2 className="h-3.5 w-3.5" />}
            </button>
            <input
              type="range"
              min={0}
              max={100}
              disabled={disabled}
              value={draftVolume}
              onChange={(e) => {
                const v = Number(e.target.value);
                setDraftVolume(v);
                scheduleApply({ volume: v, muted: v === 0 });
              }}
              className="h-1 flex-1 cursor-pointer accent-[#0067C0] disabled:opacity-45"
            />
            <span className="w-8 text-right font-mono text-[10px] text-[#5B6676] tabular-nums">
              {muted ? "静音" : `${draftVolume}%`}
            </span>
          </div>

          <div className="grid grid-cols-3 gap-1.5 text-[11px]">
            <button
              type="button"
              disabled={disabled}
              onClick={() => void onAction("screen_off")}
              title="关闭该电脑显示器背光（晃动鼠标即可唤醒）"
              className="inline-flex items-center justify-center gap-1 rounded-lg border border-[#E5E9F0] bg-white py-1.5 font-medium text-[#374151] transition hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0] disabled:opacity-45"
            >
              <MonitorOff className="h-3.5 w-3.5" />
              息屏
            </button>
            <button
              type="button"
              disabled={disabled}
              onClick={() => void onAction("lock_screen")}
              title="立即锁定该电脑 Windows 桌面"
              className="inline-flex items-center justify-center gap-1 rounded-lg border border-[#E5E9F0] bg-white py-1.5 font-medium text-[#374151] transition hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0] disabled:opacity-45"
            >
              <Lock className="h-3.5 w-3.5" />
              锁屏
            </button>
            <button
              type="button"
              disabled={disabled}
              onClick={() => {
                setDraftBrightness(100);
                setDraftEyeStrength(45);
                void onAction("reset_display");
              }}
              title="还原亮度 100% 并关闭护眼滤镜"
              className="inline-flex items-center justify-center gap-1 rounded-lg border border-[#E5E9F0] bg-white py-1.5 font-medium text-[#374151] transition hover:border-[#0F7B5C] hover:bg-[#E9F6F1] hover:text-[#0F7B5C] disabled:opacity-45"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              还原
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

export function WorkspaceHome({
  localHostname,
  localDirectIp,
  trustedPeers,
  selectedPeerId,
  screenData,
  localStats,
  remoteStats,
  shareCount,
  kvmActive,
  displayActive,
  audioActiveCount,
  busy,
  onSelectPeer,
  onRefresh,
  onApplyScreen,
  onSyncToPeer,
  onQuickAction,
  onOpenFileWorkbench,
  onJumpTab,
}: WorkspaceHomeProps) {
  const activePeer = trustedPeers.find((p) => p.device_id === selectedPeerId) ?? null;
  const peerOnline = Boolean(activePeer?.online);

  return (
    <main className="flex-1 overflow-y-auto p-5">
      <div className="mx-auto max-w-5xl space-y-5">
        {/* Top Hero Header with Prominent "Dual-PC File Workbench" Button */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="text-[18px] font-bold tracking-tight text-[#1B222C]">
              双机工作台
            </h2>
            <p className="mt-0.5 text-[12px] text-[#5B6676]">
              一眼查看本机与对端状态，独立调节两台电脑的屏幕亮度、护眼色温与音量，或一键进入双端文件互传
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              onClick={onOpenFileWorkbench}
              className="inline-flex items-center gap-2 rounded-xl bg-[#0067C0] px-4 py-2 text-[13px] font-semibold text-white shadow-xs transition hover:bg-[#005BA9]"
            >
              <FolderOpen className="h-4 w-4" />
              双端文件工作台
              {shareCount > 0 && (
                <span className="rounded-full bg-white/20 px-1.5 py-0.5 text-[10px] font-medium tabular-nums">
                  {shareCount} 共享
                </span>
              )}
            </button>

            <button
              type="button"
              onClick={onRefresh}
              disabled={busy}
              className="inline-flex items-center gap-1.5 rounded-xl border border-[#D3DAE4] bg-white px-3 py-2 text-[12px] font-medium text-[#374151] hover:bg-[#F7F8FA] disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} />
              刷新
            </button>
          </div>
        </div>

        {/* Centerpiece: Two PC Icons Side-by-Side + Direct-Link Sync Bridge */}
        <div className="grid grid-cols-1 items-stretch gap-4 lg:grid-cols-[1fr_auto_1fr]">
          {/* LEFT: LOCAL PC */}
          <PcControlCard
            host="local"
            hostname={localHostname}
            isLocal={true}
            online={true}
            ipHint={localDirectIp ?? "127.0.0.1"}
            state={screenData?.local ?? null}
            hwStats={localStats}
            onApply={(patch) => onApplyScreen("local", patch)}
            onAction={(act) => onQuickAction("local", act)}
          />

          {/* CENTER: GIGABIT LINK & 1-CLICK DUAL-SCREEN SYNC */}
          <div className="flex flex-row items-center justify-center gap-3 lg:w-36 lg:flex-col">
            <div className="hidden h-12 w-[2px] rounded-full bg-gradient-to-b from-transparent via-[#CBD3DF] to-[#0067C0]/50 lg:block" />

            <div className="flex flex-col items-center gap-2 rounded-2xl border border-[#E5E9F0] bg-white px-3.5 py-3 text-center shadow-xs">
              <div
                className={`flex h-9 w-9 items-center justify-center rounded-xl ${
                  peerOnline
                    ? "bg-[#E9F6F1] text-[#0F7B5C]"
                    : "bg-[#F0F3F7] text-[#8792A2]"
                }`}
              >
                <Cable className="h-4 w-4" />
              </div>
              <span className="text-[11px] font-semibold text-[#1B222C]">
                {peerOnline ? "千兆直连中" : "等待对端"}
              </span>
              {activePeer && peerOnline && (
                <button
                  type="button"
                  disabled={!screenData?.remote || busy}
                  onClick={() => void onSyncToPeer(activePeer.device_id)}
                  title="将本机当前的亮度与护眼模式一键同步到对端电脑，让两块屏幕观感一致"
                  className="mt-1 inline-flex items-center gap-1 rounded-lg bg-[#EBF3FC] px-2.5 py-1.5 text-[11px] font-semibold text-[#0067C0] transition hover:bg-[#DCEAF9] disabled:opacity-45"
                >
                  <Sparkles className="h-3 w-3" />
                  同步双屏
                </button>
              )}
            </div>

            <div className="hidden h-12 w-[2px] rounded-full bg-gradient-to-t from-transparent via-[#CBD3DF] to-[#0F7B5C]/50 lg:block" />
          </div>

          {/* RIGHT: REMOTE PEER PC */}
          <PcControlCard
            host={activePeer?.device_id ?? "remote"}
            hostname={activePeer?.display_name ?? "未配对对端电脑"}
            isLocal={false}
            online={peerOnline}
            ipHint={activePeer?.last_known_ip ?? null}
            state={screenData?.remote ?? null}
            hwStats={remoteStats}
            errorText={screenData?.remote_error ?? null}
            peerSelector={
              trustedPeers.length > 1 ? (
                <select
                  value={selectedPeerId}
                  onChange={(e) => onSelectPeer(e.target.value)}
                  className="rounded-md border border-[#D3DAE4] bg-white px-2 py-0.5 text-[11px] font-medium text-[#1B222C] outline-none focus:border-[#0F7B5C]"
                >
                  {trustedPeers.map((p) => (
                    <option key={p.device_id} value={p.device_id}>
                      {p.display_name} {p.online ? "· 在线" : "· 离线"}
                    </option>
                  ))}
                </select>
              ) : activePeer?.last_known_ip ? (
                <span className="font-mono text-[11px] text-[#8792A2]">
                  {activePeer.last_known_ip}
                </span>
              ) : undefined
            }
            onApply={(patch) =>
              activePeer ? onApplyScreen(activePeer.device_id, patch) : Promise.resolve()
            }
            onAction={(act) =>
              activePeer ? onQuickAction(activePeer.device_id, act) : Promise.resolve()
            }
            onConnectPrompt={() => onJumpTab("devices")}
          />
        </div>

        {/* Bottom Quick-Launch Feature Dock */}
        <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
          <button
            type="button"
            onClick={onOpenFileWorkbench}
            className="fluent-card flex items-center gap-3 rounded-xl border border-[#E5E9F0] bg-white p-3.5 text-left transition hover:border-[#0067C0] hover:bg-[#F5F9FE]"
          >
            <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-[#EBF3FC] text-[#0067C0]">
              <ArrowLeftRight className="h-4 w-4" />
            </span>
            <div className="min-w-0">
              <p className="truncate text-[12px] font-semibold text-[#1B222C]">双端文件工作台</p>
              <p className="truncate text-[10px] text-[#8792A2]">双向互传 · 预览 · 目录同步</p>
            </div>
          </button>

          <button
            type="button"
            onClick={() => onJumpTab("display")}
            className="fluent-card flex items-center gap-3 rounded-xl border border-[#E5E9F0] bg-white p-3.5 text-left transition hover:border-[#0067C0] hover:bg-[#F5F9FE]"
          >
            <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-[#E9F6F1] text-[#0F7B5C]">
              <MonitorPlay className="h-4 w-4" />
            </span>
            <div className="min-w-0">
              <p className="truncate text-[12px] font-semibold text-[#1B222C]">
                扩展副屏 {displayActive ? "· 推流中" : ""}
              </p>
              <p className="truncate text-[10px] text-[#8792A2]">
                {kvmActive ? "键鼠跨屏已开启" : "把对端屏幕变副屏拖窗口"}
              </p>
            </div>
          </button>

          <button
            type="button"
            onClick={() => onJumpTab("audio")}
            className="fluent-card flex items-center gap-3 rounded-xl border border-[#E5E9F0] bg-white p-3.5 text-left transition hover:border-[#0067C0] hover:bg-[#F5F9FE]"
          >
            <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-[#FEF4E5] text-[#9A5B00]">
              <Volume2 className="h-4 w-4" />
            </span>
            <div className="min-w-0">
              <p className="truncate text-[12px] font-semibold text-[#1B222C]">
                双机音频 {audioActiveCount > 0 ? `(${audioActiveCount})` : ""}
              </p>
              <p className="truncate text-[10px] text-[#8792A2]">耳机音箱麦克风 · 点哪哪响</p>
            </div>
          </button>

          <button
            type="button"
            onClick={() => onJumpTab("compute")}
            className="fluent-card flex items-center gap-3 rounded-xl border border-[#E5E9F0] bg-white p-3.5 text-left transition hover:border-[#0067C0] hover:bg-[#F5F9FE]"
          >
            <span className="flex h-9 w-9 shrink-0 items-center justify-center rounded-lg bg-[#F3E8FF] text-[#6D28D9]">
              <Cpu className="h-4 w-4" />
            </span>
            <div className="min-w-0">
              <p className="truncate text-[12px] font-semibold text-[#1B222C]">AI 算力协作</p>
              <p className="truncate text-[10px] text-[#8792A2]">GPU 调度 · 端口隧道 · MCP</p>
            </div>
          </button>
        </div>
      </div>
    </main>
  );
}
