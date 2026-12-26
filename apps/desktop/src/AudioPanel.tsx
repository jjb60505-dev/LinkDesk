import { useMemo, useState } from "react";
import {
  Activity,
  AppWindow,
  ArrowRight,
  Cable,
  ChevronDown,
  ChevronRight,
  Headphones,
  Laptop,
  Loader2,
  Mic,
  MicOff,
  Monitor,
  RefreshCw,
  ShieldCheck,
  Sliders,
  Speaker,
  Square,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import type {
  AudioAppSessionInfo,
  AudioConfig,
  AudioEndpointInfo,
  AudioFormFactor,
  AudioMatrixStateResponse,
  AudioRouteSpec,
  AudioRouteStatus,
  AudioRouteTargetSpec,
  AudioSourceKind,
  TrustedPeerView,
} from "./types";

interface AudioPanelProps {
  audioState: AudioMatrixStateResponse | null;
  trustedPeers: TrustedPeerView[];
  selectedPeerId: string;
  busy: boolean;
  onSelectPeer: (peerId: string) => void;
  onRefresh: () => void;
  onUpdateConfig: (cfg: AudioConfig) => Promise<void>;
  onSetEndpointState: (
    host: string,
    deviceId: string,
    volume?: number,
    muted?: boolean,
  ) => Promise<void>;
  onSetSessionState: (
    host: string,
    pid: number,
    volume?: number,
    muted?: boolean,
  ) => Promise<void>;
  onStartRoute: (spec: AudioRouteSpec) => Promise<void>;
  onStopRoute: (routeId: string) => Promise<void>;
  onAddRouteTarget: (routeId: string, target: AudioRouteTargetSpec) => Promise<void>;
  onUpdateRouteTarget: (
    routeId: string,
    targetId: string,
    patch: { gain?: number; muted?: boolean; delay_ms?: number },
  ) => Promise<void>;
  onRemoveRouteTarget: (routeId: string, targetId: string) => Promise<void>;
  onStopInbound: (streamId: string) => Promise<void>;
  onStopAll: () => Promise<void>;
  onOpenSystemMixer: () => Promise<void>;
  onGoDevices: () => void;
}

interface OutputOption {
  key: string;
  host: string;
  hostLabel: string;
  device: AudioEndpointInfo;
}

interface SourceDescriptor {
  rowKey: string;
  host: string;
  hostLabel: string;
  kind: AudioSourceKind;
  deviceId: string | null;
  deviceName: string;
  isDefaultDevice?: boolean;
  pid?: number | null;
  processName?: string | null;
}

function EndpointIcon({
  formFactor,
  className = "h-3.5 w-3.5",
}: {
  formFactor: AudioFormFactor;
  className?: string;
}) {
  switch (formFactor) {
    case "headphones":
    case "headset":
      return <Headphones className={className} />;
    case "microphone":
      return <Mic className={className} />;
    case "hdmi_display":
      return <Monitor className={className} />;
    case "virtual_cable":
      return <Cable className={className} />;
    default:
      return <Speaker className={className} />;
  }
}

function VuBar({
  level,
  muted = false,
  compact = false,
}: {
  level: number;
  muted?: boolean;
  compact?: boolean;
}) {
  const pct = muted ? 0 : Math.min(100, Math.round(Math.pow(Math.max(0, level), 0.7) * 100));
  const color =
    pct >= 88 ? "bg-[#C42B1C]" : pct >= 60 ? "bg-[#C87D0A]" : "bg-[#0F7B5C]";
  return (
    <div
      className={`${compact ? "h-1" : "h-1.5"} w-full overflow-hidden rounded-full bg-[#E5E9F0]`}
    >
      <div
        className={`h-full rounded-full transition-all duration-150 ${color}`}
        style={{ width: `${pct > 0 ? Math.max(5, pct) : 0}%` }}
      />
    </div>
  );
}

function shortDeviceName(name: string): string {
  // Trim verbose Windows prefixes slightly while keeping disambiguating parentheticals
  const trimmed = name.trim();
  if (trimmed.length <= 26) return trimmed;
  return `${trimmed.slice(0, 24)}…`;
}

function formatKbps(bytesPerSec: number): string {
  if (bytesPerSec <= 0) return "待机";
  return `${Math.round(bytesPerSec / 1024)} KB/s`;
}

export function AudioPanel({
  audioState,
  trustedPeers,
  selectedPeerId,
  busy,
  onSelectPeer,
  onRefresh,
  onUpdateConfig,
  onSetEndpointState,
  onSetSessionState,
  onStartRoute,
  onStopRoute,
  onAddRouteTarget,
  onUpdateRouteTarget,
  onRemoveRouteTarget,
  onStopInbound,
  onStopAll,
  onOpenSystemMixer,
  onGoDevices,
}: AudioPanelProps) {
  const [pendingActionKey, setPendingActionKey] = useState<string | null>(null);
  const [muteLocalOnForward, setMuteLocalOnForward] = useState<Record<string, boolean>>({});
  const [appHostFilter, setAppHostFilter] = useState<"all" | "local" | "remote">("all");
  const [hardwareExpanded, setHardwareExpanded] = useState(true);

  const localInv = audioState?.local_inventory ?? null;
  const remoteInv = audioState?.remote_inventory ?? null;
  const routes = audioState?.routes ?? [];
  const inbound = audioState?.inbound ?? [];
  const audioConfig = audioState?.config ?? {
    allow_peer_audio: true,
    allow_peer_mic_capture: true,
  };

  const activePeer = trustedPeers.find((p) => p.device_id === selectedPeerId) ?? null;
  const localLabel = localInv?.hostname || "本机";
  const remoteLabel = remoteInv?.hostname || activePeer?.display_name || "对端";

  const localDefaultRender =
    localInv?.render_devices.find((d) => d.is_default) ?? localInv?.render_devices[0] ?? null;
  const remoteDefaultRender =
    remoteInv?.render_devices.find((d) => d.is_default) ?? remoteInv?.render_devices[0] ?? null;
  const localDefaultMic =
    localInv?.capture_devices.find((d) => d.is_default) ?? localInv?.capture_devices[0] ?? null;
  const remoteDefaultMic =
    remoteInv?.capture_devices.find((d) => d.is_default) ?? remoteInv?.capture_devices[0] ?? null;

  const outputOptions = useMemo<OutputOption[]>(() => {
    const list: OutputOption[] = [];
    for (const d of localInv?.render_devices ?? []) {
      list.push({
        key: `local::${d.id}`,
        host: "local",
        hostLabel: localLabel,
        device: d,
      });
    }
    if (selectedPeerId) {
      for (const d of remoteInv?.render_devices ?? []) {
        list.push({
          key: `${selectedPeerId}::${d.id}`,
          host: selectedPeerId,
          hostLabel: remoteLabel,
          device: d,
        });
      }
    }
    return list;
  }, [localInv, localLabel, remoteInv, remoteLabel, selectedPeerId]);

  const localOutputs = outputOptions.filter((o) => o.host === "local");
  const remoteOutputs = outputOptions.filter((o) => o.host !== "local");

  const findRouteForSource = (src: SourceDescriptor): AudioRouteStatus | null => {
    return (
      routes.find((r) => {
        if (r.spec.source_host !== src.host || r.spec.source_kind !== src.kind) return false;
        if (src.kind === "app_process") {
          return r.spec.target_pid === src.pid && !r.spec.exclude_pid;
        }
        if (src.deviceId && r.spec.source_device_id) {
          return r.spec.source_device_id === src.deviceId;
        }
        return Boolean(src.isDefaultDevice && !r.spec.source_device_id);
      }) ?? null
    );
  };

  const findTargetInRoute = (route: AudioRouteStatus | null, opt: OutputOption) => {
    if (!route) return null;
    return (
      route.targets.find(
        (t) =>
          t.target_host === opt.host &&
          (t.device_id === opt.device.id || (!t.device_id && opt.device.is_default)),
      ) ?? null
    );
  };

  const runAction = async (key: string, fn: () => Promise<void>) => {
    if (pendingActionKey) return;
    setPendingActionKey(key);
    try {
      await fn();
    } finally {
      setPendingActionKey(null);
    }
  };

  // Core 1-click "click pill -> sound immediately plays there; click again -> immediately stops"
  const handleTogglePill = async (src: SourceDescriptor, opt: OutputOption) => {
    const actionKey = `${src.rowKey}::${opt.key}`;
    await runAction(actionKey, async () => {
      const existingRoute = findRouteForSource(src);
      const existingTarget = findTargetInRoute(existingRoute, opt);

      if (existingRoute && existingTarget) {
        await onRemoveRouteTarget(existingRoute.spec.id, existingTarget.target_id);
        return;
      }

      const targetSpec: AudioRouteTargetSpec = {
        target_host: opt.host,
        device_id: opt.device.id,
        device_name: `${opt.hostLabel} · ${opt.device.name}`,
        gain: 1.0,
        muted: false,
        delay_ms: 0,
      };

      if (existingRoute) {
        await onAddRouteTarget(existingRoute.spec.id, targetSpec);
        return;
      }

      const kindTag =
        src.kind === "microphone"
          ? "麦克风"
          : src.kind === "app_process"
            ? "软件"
            : "整机声音";
      await onStartRoute({
        name: `${src.hostLabel} ${kindTag} · ${src.deviceName}`,
        source_host: src.host,
        source_kind: src.kind,
        source_device_id: src.kind === "app_process" ? null : src.deviceId,
        source_device_name: src.deviceName,
        target_pid: src.kind === "app_process" ? (src.pid ?? null) : null,
        target_process_name: src.kind === "app_process" ? (src.processName ?? null) : null,
        exclude_pid: false,
        mute_source_endpoint:
          src.kind === "system_device" ? Boolean(muteLocalOnForward[src.rowKey]) : false,
        targets: [targetSpec],
      });
    });
  };

  // Toggle "mute original physical speaker" seamlessly (restarts active route cleanly if running)
  const handleToggleMuteSource = async (src: SourceDescriptor, nextMuted: boolean) => {
    setMuteLocalOnForward((prev) => ({ ...prev, [src.rowKey]: nextMuted }));
    const existingRoute = findRouteForSource(src);
    if (!existingRoute) return;

    await runAction(`mute-src::${src.rowKey}`, async () => {
      const preservedTargets: AudioRouteTargetSpec[] = existingRoute.targets.map((t) => ({
        target_host: t.target_host,
        device_id: t.device_id ?? null,
        device_name: t.device_name,
        gain: t.gain,
        muted: t.muted,
        delay_ms: t.delay_ms,
      }));
      await onStopRoute(existingRoute.spec.id);
      if (preservedTargets.length > 0) {
        await onStartRoute({
          name: existingRoute.spec.name,
          source_host: existingRoute.spec.source_host,
          source_kind: existingRoute.spec.source_kind,
          source_device_id: existingRoute.spec.source_device_id ?? null,
          source_device_name: existingRoute.spec.source_device_name,
          target_pid: existingRoute.spec.target_pid ?? null,
          target_process_name: existingRoute.spec.target_process_name ?? null,
          exclude_pid: existingRoute.spec.exclude_pid,
          mute_source_endpoint: nextMuted,
          targets: preservedTargets,
        });
      }
    });
  };

  // ---- Stateful 1-Click Quick-Toggle Presets ----
  const presetRemoteToLocalRoute =
    selectedPeerId && localDefaultRender
      ? routes.find(
          (r) =>
            r.spec.source_host === selectedPeerId &&
            r.spec.source_kind === "system_device" &&
            r.targets.some((t) => t.target_host === "local"),
        ) ?? null
      : null;

  const presetDualSpeakersRoute =
    selectedPeerId && localDefaultRender
      ? routes.find(
          (r) =>
            r.spec.source_host === "local" &&
            r.spec.source_kind === "system_device" &&
            !r.spec.mute_source_endpoint &&
            r.targets.some((t) => t.target_host === selectedPeerId),
        ) ?? null
      : null;

  const presetLocalMicRoute =
    selectedPeerId && localDefaultMic
      ? routes.find(
          (r) =>
            r.spec.source_host === "local" &&
            r.spec.source_kind === "microphone" &&
            r.targets.some((t) => t.target_host === selectedPeerId),
        ) ?? null
      : null;

  const presetRemoteMicRoute =
    selectedPeerId && remoteDefaultMic
      ? routes.find(
          (r) =>
            r.spec.source_host === selectedPeerId &&
            r.spec.source_kind === "microphone" &&
            r.targets.some((t) => t.target_host === "local"),
        ) ?? null
      : null;

  const togglePresetRemoteToLocal = async () => {
    if (!selectedPeerId || !remoteInv || !localDefaultRender) return;
    await runAction("preset-remote-to-local", async () => {
      if (presetRemoteToLocalRoute) {
        await onStopRoute(presetRemoteToLocalRoute.spec.id);
      } else {
        await onStartRoute({
          name: `${remoteLabel} 整机声音 → ${localLabel} ${localDefaultRender.name}`,
          source_host: selectedPeerId,
          source_kind: "system_device",
          source_device_id: remoteDefaultRender?.id ?? null,
          source_device_name: remoteDefaultRender?.name ?? "默认播放设备",
          exclude_pid: false,
          mute_source_endpoint: true,
          targets: [
            {
              target_host: "local",
              device_id: localDefaultRender.id,
              device_name: `${localLabel} · ${localDefaultRender.name}`,
              gain: 1.0,
              muted: false,
              delay_ms: 0,
            },
          ],
        });
      }
    });
  };

  const togglePresetDualSpeakers = async () => {
    if (!selectedPeerId || !remoteInv || !localDefaultRender || !remoteDefaultRender) return;
    await runAction("preset-dual-speakers", async () => {
      if (presetDualSpeakersRoute) {
        await onStopRoute(presetDualSpeakersRoute.spec.id);
      } else {
        await onStartRoute({
          name: `${localLabel} 整机声音 → 双机同步外放`,
          source_host: "local",
          source_kind: "system_device",
          source_device_id: localDefaultRender.id,
          source_device_name: localDefaultRender.name,
          exclude_pid: false,
          mute_source_endpoint: false,
          targets: [
            {
              target_host: selectedPeerId,
              device_id: remoteDefaultRender.id,
              device_name: `${remoteLabel} · ${remoteDefaultRender.name}`,
              gain: 1.0,
              muted: false,
              delay_ms: 0,
            },
          ],
        });
      }
    });
  };

  const togglePresetLocalMic = async () => {
    if (!selectedPeerId || !remoteInv || !localDefaultMic) return;
    const remoteDest =
      remoteInv.render_devices.find((d) => d.is_virtual_cable) ?? remoteDefaultRender;
    if (!remoteDest) return;
    await runAction("preset-local-mic", async () => {
      if (presetLocalMicRoute) {
        await onStopRoute(presetLocalMicRoute.spec.id);
      } else {
        await onStartRoute({
          name: `${localLabel} 麦克风 → ${remoteLabel} ${remoteDest.name}`,
          source_host: "local",
          source_kind: "microphone",
          source_device_id: localDefaultMic.id,
          source_device_name: localDefaultMic.name,
          exclude_pid: false,
          mute_source_endpoint: false,
          targets: [
            {
              target_host: selectedPeerId,
              device_id: remoteDest.id,
              device_name: `${remoteLabel} · ${remoteDest.name}`,
              gain: 1.0,
              muted: false,
              delay_ms: 0,
            },
          ],
        });
      }
    });
  };

  const togglePresetRemoteMic = async () => {
    if (!selectedPeerId || !remoteInv || !remoteDefaultMic) return;
    const localDest =
      localInv?.render_devices.find((d) => d.is_virtual_cable) ?? localDefaultRender;
    if (!localDest) return;
    await runAction("preset-remote-mic", async () => {
      if (presetRemoteMicRoute) {
        await onStopRoute(presetRemoteMicRoute.spec.id);
      } else {
        await onStartRoute({
          name: `${remoteLabel} 麦克风 → ${localLabel} ${localDest.name}`,
          source_host: selectedPeerId,
          source_kind: "microphone",
          source_device_id: remoteDefaultMic.id,
          source_device_name: remoteDefaultMic.name,
          exclude_pid: false,
          mute_source_endpoint: false,
          targets: [
            {
              target_host: "local",
              device_id: localDest.id,
              device_name: `${localLabel} · ${localDest.name}`,
              gain: 1.0,
              muted: false,
              delay_ms: 0,
            },
          ],
        });
      }
    });
  };

  // ---- Reusable 1-Click Direct-Switch Row ----
  const renderDirectSwitchRow = (
    src: SourceDescriptor,
    meta: {
      icon: React.ReactNode;
      title: string;
      subtitle: string;
      peak: number;
      muted?: boolean;
      extraHeaderRight?: React.ReactNode;
      excludeSameDeviceId?: string | null;
    },
  ) => {
    const activeRoute = findRouteForSource(src);
    const isLit = Boolean(activeRoute && activeRoute.targets.length > 0);
    const effectiveMuteSource =
      activeRoute?.spec.mute_source_endpoint ?? Boolean(muteLocalOnForward[src.rowKey]);

    const visibleLocalOutputs = localOutputs.filter(
      (o) => !(src.host === "local" && meta.excludeSameDeviceId && o.device.id === meta.excludeSameDeviceId),
    );
    const visibleRemoteOutputs = remoteOutputs.filter(
      (o) =>
        !(
          src.host !== "local" &&
          meta.excludeSameDeviceId &&
          o.device.id === meta.excludeSameDeviceId
        ),
    );

    const renderPillGroup = (groupLabel: string, opts: OutputOption[], isRemoteGroup: boolean) => {
      if (opts.length === 0) return null;
      return (
        <div className="flex flex-wrap items-center gap-1.5">
          <span
            className={`text-[10px] font-semibold ${
              isRemoteGroup ? "text-[#0F7B5C]" : "text-[#0067C0]"
            }`}
          >
            {groupLabel}
          </span>
          {opts.map((opt) => {
            const matchedTarget = findTargetInRoute(activeRoute, opt);
            const lit = Boolean(matchedTarget);
            const isWorking = pendingActionKey === `${src.rowKey}::${opt.key}`;
            return (
              <button
                key={opt.key}
                type="button"
                disabled={Boolean(pendingActionKey)}
                onClick={() => void handleTogglePill(src, opt)}
                title={
                  lit
                    ? `正在向【${opt.hostLabel} · ${opt.device.name}】发声，点击立刻停止`
                    : `点击立刻向【${opt.hostLabel} · ${opt.device.name}】发声`
                }
                className={`inline-flex items-center gap-1.5 rounded-full px-2.5 py-1 text-[11px] font-medium transition ${
                  lit
                    ? "bg-[#0F7B5C] text-white shadow-xs hover:bg-[#0C664C]"
                    : "border border-[#D3DAE4] bg-white text-[#374151] hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0]"
                } disabled:opacity-60`}
              >
                {isWorking ? (
                  <Loader2 className="h-3 w-3 animate-spin" />
                ) : lit ? (
                  <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-[#A7F3D0]" />
                ) : (
                  <EndpointIcon formFactor={opt.device.form_factor} className="h-3 w-3" />
                )}
                <span>{shortDeviceName(opt.device.name)}</span>
                {opt.device.is_virtual_cable && (
                  <span
                    className={`rounded px-1 text-[9px] ${
                      lit ? "bg-white/20 text-white" : "bg-[#F3E8FF] text-[#6D28D9]"
                    }`}
                  >
                    虚拟麦
                  </span>
                )}
              </button>
            );
          })}
        </div>
      );
    };

    return (
      <div
        key={src.rowKey}
        className={`rounded-xl border transition ${
          isLit
            ? "border-[#9CD7C4] bg-[#F5FCF9] shadow-xs"
            : "border-[#E5E9F0] bg-white hover:border-[#CFD8E5]"
        }`}
      >
        <div className="flex flex-col gap-3 p-3.5 lg:flex-row lg:items-center lg:justify-between">
          {/* Left: Source identity + live level */}
          <div className="flex min-w-[230px] items-center gap-2.5 lg:w-[270px] lg:shrink-0">
            <div
              className={`flex h-9 w-9 shrink-0 items-center justify-center rounded-lg ${
                isLit
                  ? "bg-[#0F7B5C] text-white"
                  : src.kind === "microphone"
                    ? "bg-[#FEF4E5] text-[#9A5B00]"
                    : src.kind === "app_process"
                      ? "bg-[#EBF3FC] text-[#0067C0]"
                      : "bg-[#F0F3F7] text-[#374151]"
              }`}
            >
              {meta.icon}
            </div>
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1.5">
                <span className="truncate text-[13px] font-semibold text-[#1B222C]">
                  {meta.title}
                </span>
                <span
                  className={`shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium ${
                    src.host === "local"
                      ? "bg-[#EBF3FC] text-[#0067C0]"
                      : "bg-[#E9F6F1] text-[#0F7B5C]"
                  }`}
                >
                  {src.hostLabel}
                </span>
              </div>
              <div className="mt-1 flex items-center gap-2">
                <div className="w-16 shrink-0">
                  <VuBar level={isLit ? Math.max(meta.peak, activeRoute?.source_peak ?? 0) : meta.peak} muted={meta.muted} compact />
                </div>
                <span className="truncate text-[10px] text-[#8792A2]">
                  {isLit && activeRoute
                    ? `发声中 · ${formatKbps(activeRoute.bytes_per_sec)}`
                    : meta.subtitle}
                </span>
              </div>
            </div>
            {meta.extraHeaderRight}
          </div>

          {/* Arrow separator on desktop */}
          <ArrowRight
            className={`hidden h-4 w-4 shrink-0 lg:block ${
              isLit ? "text-[#0F7B5C]" : "text-[#CBD3DF]"
            }`}
          />

          {/* Right: Direct 1-click Output Device Pills */}
          <div className="flex flex-1 flex-wrap items-center gap-x-4 gap-y-2">
            {renderPillGroup("本机:", visibleLocalOutputs, false)}
            {renderPillGroup(`${remoteLabel}:`, visibleRemoteOutputs, true)}
            {visibleLocalOutputs.length === 0 && visibleRemoteOutputs.length === 0 && (
              <span className="text-[11px] text-[#8792A2]">暂无可用的其他发声设备</span>
            )}

            {/* Optional mute-source toggle for whole-PC system sound */}
            {src.kind === "system_device" && (
              <label
                className="ml-auto inline-flex cursor-pointer items-center gap-1.5 rounded-full border border-[#E5E9F0] bg-white px-2.5 py-1 text-[11px] text-[#5B6676] hover:border-[#CBD3DF]"
                title="开启后，声音只从点亮的目标设备发出，原电脑物理扬声器自动静音（停止路由后恢复）"
              >
                <input
                  type="checkbox"
                  checked={effectiveMuteSource}
                  disabled={Boolean(pendingActionKey)}
                  onChange={(e) => void handleToggleMuteSource(src, e.target.checked)}
                  className="h-3 w-3 accent-[#0F7B5C]"
                />
                <span>原设备静音</span>
              </label>
            )}
          </div>
        </div>

        {/* Auto-expanding compact fine-tune strip ONLY for currently lit targets */}
        {isLit && activeRoute && (
          <div className="border-t border-[#D6EFE5] bg-white/80 px-3.5 py-2">
            <div className="flex flex-wrap items-center gap-3">
              {activeRoute.targets.map((t) => (
                <div
                  key={t.target_id}
                  className="flex min-w-[260px] flex-1 items-center gap-2 rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-2.5 py-1.5 text-[11px]"
                >
                  <span className="max-w-[140px] truncate font-medium text-[#1B222C]" title={t.device_name}>
                    {t.device_name}
                  </span>
                  <button
                    type="button"
                    onClick={() =>
                      void onUpdateRouteTarget(activeRoute.spec.id, t.target_id, {
                        muted: !t.muted,
                      })
                    }
                    className={`rounded p-1 ${
                      t.muted
                        ? "bg-[#FDECEA] text-[#C42B1C]"
                        : "text-[#5B6676] hover:bg-[#E5E9F0]"
                    }`}
                    title={t.muted ? "取消静音" : "单独静音"}
                  >
                    {t.muted ? (
                      <VolumeX className="h-3 w-3" />
                    ) : (
                      <Volume2 className="h-3 w-3" />
                    )}
                  </button>
                  <input
                    type="range"
                    min={0}
                    max={200}
                    value={Math.round(t.gain * 100)}
                    onChange={(e) =>
                      void onUpdateRouteTarget(activeRoute.spec.id, t.target_id, {
                        gain: Number(e.target.value) / 100,
                      })
                    }
                    className="h-1 w-20 cursor-pointer accent-[#0067C0]"
                    title="音量增益 (0%~200%)"
                  />
                  <span className="w-8 text-[10px] font-mono text-[#5B6676] tabular-nums">
                    {Math.round(t.gain * 100)}%
                  </span>
                  <span className="text-[#CBD3DF]">|</span>
                  <span className="text-[10px] text-[#8792A2]">延迟</span>
                  <input
                    type="range"
                    min={0}
                    max={200}
                    step={5}
                    value={t.delay_ms}
                    onChange={(e) =>
                      void onUpdateRouteTarget(activeRoute.spec.id, t.target_id, {
                        delay_ms: Number(e.target.value),
                      })
                    }
                    className="h-1 w-14 cursor-pointer accent-[#0F7B5C]"
                    title="多音箱同步延迟微调 (0~200ms)"
                  />
                  <span className="w-9 text-[10px] font-mono text-[#5B6676] tabular-nums">
                    {t.delay_ms}ms
                  </span>
                  <button
                    type="button"
                    onClick={() =>
                      void onRemoveRouteTarget(activeRoute.spec.id, t.target_id)
                    }
                    title="停止向此设备发声"
                    className="ml-auto rounded p-0.5 text-[#8792A2] hover:bg-[#FDECEA] hover:text-[#C42B1C]"
                  >
                    <X className="h-3 w-3" />
                  </button>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>
    );
  };

  // Build app list across both PCs
  const allApps: { host: string; hostLabel: string; app: AudioAppSessionInfo }[] = [];
  if (appHostFilter === "all" || appHostFilter === "local") {
    for (const app of localInv?.app_sessions ?? []) {
      allApps.push({ host: "local", hostLabel: localLabel, app });
    }
  }
  if (selectedPeerId && (appHostFilter === "all" || appHostFilter === "remote")) {
    for (const app of remoteInv?.app_sessions ?? []) {
      allApps.push({ host: selectedPeerId, hostLabel: remoteLabel, app });
    }
  }

  const renderHardwareMiniCard = (host: string, dev: AudioEndpointInfo, isMic: boolean) => {
    const activeFeeds = routes.filter((r) =>
      r.targets.some(
        (t) =>
          t.target_host === host &&
          (t.device_id === dev.id || (!t.device_id && dev.is_default)),
      ),
    ).length;

    return (
      <div
        key={`${host}-${dev.id}`}
        className="rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] p-2.5"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 items-center gap-2">
            <span
              className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md ${
                isMic
                  ? "bg-[#FEF4E5] text-[#9A5B00]"
                  : dev.is_virtual_cable
                    ? "bg-[#F3E8FF] text-[#6D28D9]"
                    : "bg-white text-[#374151] ring-1 ring-[#E5E9F0]"
              }`}
            >
              <EndpointIcon formFactor={dev.form_factor} />
            </span>
            <div className="min-w-0">
              <p className="truncate text-[12px] font-medium text-[#1B222C]" title={dev.name}>
                {dev.name}
              </p>
              <div className="flex flex-wrap items-center gap-1 text-[9px]">
                {dev.is_default && (
                  <span className="rounded bg-[#EBF3FC] px-1 text-[#0067C0]">默认</span>
                )}
                {dev.is_virtual_cable && (
                  <span className="rounded bg-[#F3E8FF] px-1 text-[#6D28D9]">🎙️ 虚拟麦入口</span>
                )}
                {dev.is_hdmi_display && (
                  <span className="rounded bg-[#FEF4E5] px-1 text-[#9A5B00]">🔇 静音隔离口</span>
                )}
                {activeFeeds > 0 && (
                  <span className="rounded bg-[#0F7B5C] px-1 text-white">
                    接收 {activeFeeds} 路
                  </span>
                )}
              </div>
            </div>
          </div>

          <button
            type="button"
            onClick={() => void onSetEndpointState(host, dev.id, undefined, !dev.muted)}
            className={`rounded-md p-1.5 transition ${
              dev.muted
                ? "bg-[#FDECEA] text-[#C42B1C]"
                : "text-[#5B6676] hover:bg-[#E5E9F0]"
            }`}
            title={dev.muted ? "取消静音" : "静音"}
          >
            {isMic ? (
              dev.muted ? <MicOff className="h-3.5 w-3.5" /> : <Mic className="h-3.5 w-3.5" />
            ) : dev.muted ? (
              <VolumeX className="h-3.5 w-3.5" />
            ) : (
              <Volume2 className="h-3.5 w-3.5" />
            )}
          </button>
        </div>

        <div className="mt-2 flex items-center gap-2">
          <div className="w-12 shrink-0">
            <VuBar level={dev.peak_level} muted={dev.muted} compact />
          </div>
          <input
            type="range"
            min={0}
            max={100}
            value={Math.round(dev.volume * 100)}
            onChange={(e) =>
              void onSetEndpointState(host, dev.id, Number(e.target.value) / 100, undefined)
            }
            className="h-1 flex-1 cursor-pointer accent-[#0067C0]"
          />
          <span className="w-7 text-right text-[10px] font-mono text-[#5B6676] tabular-nums">
            {Math.round(dev.volume * 100)}%
          </span>
        </div>
      </div>
    );
  };

  return (
    <main className="flex-1 overflow-y-auto p-5">
      <div className="mx-auto max-w-6xl space-y-4">
        {/* Top Bar */}
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div>
            <h2 className="flex items-center gap-2 text-[17px] font-semibold text-[#1B222C]">
              <Volume2 className="h-5 w-5 text-[#0067C0]" />
              双机音频控制（点哪哪响）
            </h2>
            <p className="mt-0.5 text-[12px] text-[#5B6676]">
              点击任意声音右侧的设备按钮即可立刻发声，连点多个设备同时发声，再点一次关闭
            </p>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {trustedPeers.length > 0 ? (
              <select
                value={selectedPeerId}
                onChange={(e) => onSelectPeer(e.target.value)}
                className="rounded-lg border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] outline-none focus:border-[#0067C0]"
              >
                {trustedPeers.map((p) => (
                  <option key={p.device_id} value={p.device_id}>
                    {p.display_name} {p.online ? "（在线）" : "（离线）"}
                  </option>
                ))}
              </select>
            ) : (
              <button
                type="button"
                onClick={onGoDevices}
                className="rounded-lg border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#0067C0] hover:bg-[#EBF3FC]"
              >
                去配对另一台电脑
              </button>
            )}

            <button
              type="button"
              onClick={() => void onOpenSystemMixer()}
              title="打开 Windows 应用音量和设备首选项，可把某软件指定到闲置 HDMI 或虚拟口实现原机完全静音"
              className="inline-flex items-center gap-1.5 rounded-lg border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[12px] font-medium text-[#374151] hover:bg-[#F7F8FA]"
            >
              <Sliders className="h-3.5 w-3.5 text-[#0067C0]" />
              系统应用设备
            </button>

            <button
              type="button"
              onClick={onRefresh}
              disabled={busy}
              className="inline-flex items-center gap-1.5 rounded-lg border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[12px] font-medium text-[#374151] hover:bg-[#F7F8FA] disabled:opacity-50"
            >
              <RefreshCw className={`h-3.5 w-3.5 ${busy ? "animate-spin" : ""}`} />
              刷新
            </button>

            {(routes.length > 0 || inbound.length > 0) && (
              <button
                type="button"
                onClick={() => void onStopAll()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[#C42B1C] px-3 py-1.5 text-[12px] font-semibold text-white shadow-xs hover:bg-[#A62216]"
              >
                <Square className="h-3 w-3 fill-current" />
                全部关闭 ({routes.length + inbound.length})
              </button>
            )}
          </div>
        </div>

        {/* Inbound Peer Audio/Mic Transparency Alert */}
        {inbound.length > 0 && (
          <div className="space-y-2">
            {inbound.map((item) => (
              <div
                key={item.stream_id}
                className={`flex items-center justify-between rounded-xl border px-4 py-2.5 text-[12px] ${
                  item.is_microphone
                    ? "border-[#F3C5C1] bg-[#FDECEA] text-[#8E1B12]"
                    : "border-[#B6E2D3] bg-[#E9F6F1] text-[#0D5C46]"
                }`}
              >
                <div className="flex items-center gap-2">
                  {item.is_microphone ? (
                    <Mic className="h-4 w-4 animate-pulse" />
                  ) : (
                    <Activity className="h-4 w-4 animate-pulse" />
                  )}
                  <span>
                    对端 <strong>{item.peer_name}</strong>{" "}
                    {item.direction === "push_render"
                      ? `正在向本机【${item.device_name}】播放声音`
                      : item.is_microphone
                        ? `正在使用本机麦克风【${item.device_name}】`
                        : `正在收听本机【${item.device_name}】`}
                  </span>
                </div>
                <button
                  type="button"
                  onClick={() => void onStopInbound(item.stream_id)}
                  className="rounded-lg bg-white/90 px-2.5 py-1 text-[11px] font-semibold text-[#C42B1C] ring-1 ring-[#F1C5C1] hover:bg-white"
                >
                  断开
                </button>
              </div>
            ))}
          </div>
        )}

        {/* Quick Stateful Toggle Cards (Click ON / Click OFF) */}
        <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
          <button
            type="button"
            disabled={!remoteInv || !localDefaultRender || Boolean(pendingActionKey)}
            onClick={() => void togglePresetRemoteToLocal()}
            className={`flex items-center justify-between rounded-xl border p-3 text-left transition disabled:cursor-not-allowed disabled:opacity-45 ${
              presetRemoteToLocalRoute
                ? "border-[#0F7B5C] bg-[#0F7B5C] text-white shadow-xs"
                : "border-[#E5E9F0] bg-white text-[#1B222C] hover:border-[#0067C0] hover:bg-[#F5F9FE]"
            }`}
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-[12px] font-semibold">
                <Headphones className="h-4 w-4 shrink-0" />
                <span className="truncate">听对端全部声音</span>
              </div>
              <p
                className={`mt-0.5 truncate text-[10px] ${
                  presetRemoteToLocalRoute ? "text-white/85" : "text-[#8792A2]"
                }`}
              >
                {presetRemoteToLocalRoute ? "已开启 · 再次点击关闭" : `${remoteLabel} → 本机耳机（对端静音）`}
              </p>
            </div>
            <span
              className={`ml-2 h-2.5 w-2.5 shrink-0 rounded-full ${
                presetRemoteToLocalRoute ? "animate-pulse bg-[#A7F3D0]" : "bg-[#D3DAE4]"
              }`}
            />
          </button>

          <button
            type="button"
            disabled={!remoteInv || !localDefaultRender || !remoteDefaultRender || Boolean(pendingActionKey)}
            onClick={() => void togglePresetDualSpeakers()}
            className={`flex items-center justify-between rounded-xl border p-3 text-left transition disabled:cursor-not-allowed disabled:opacity-45 ${
              presetDualSpeakersRoute
                ? "border-[#0F7B5C] bg-[#0F7B5C] text-white shadow-xs"
                : "border-[#E5E9F0] bg-white text-[#1B222C] hover:border-[#0067C0] hover:bg-[#F5F9FE]"
            }`}
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-[12px] font-semibold">
                <Speaker className="h-4 w-4 shrink-0" />
                <span className="truncate">双机同步外放</span>
              </div>
              <p
                className={`mt-0.5 truncate text-[10px] ${
                  presetDualSpeakersRoute ? "text-white/85" : "text-[#8792A2]"
                }`}
              >
                {presetDualSpeakersRoute ? "已开启 · 再次点击关闭" : "本机与对端音箱同时发声"}
              </p>
            </div>
            <span
              className={`ml-2 h-2.5 w-2.5 shrink-0 rounded-full ${
                presetDualSpeakersRoute ? "animate-pulse bg-[#A7F3D0]" : "bg-[#D3DAE4]"
              }`}
            />
          </button>

          <button
            type="button"
            disabled={!remoteInv || !localDefaultMic || Boolean(pendingActionKey)}
            onClick={() => void togglePresetLocalMic()}
            className={`flex items-center justify-between rounded-xl border p-3 text-left transition disabled:cursor-not-allowed disabled:opacity-45 ${
              presetLocalMicRoute
                ? "border-[#0F7B5C] bg-[#0F7B5C] text-white shadow-xs"
                : "border-[#E5E9F0] bg-white text-[#1B222C] hover:border-[#0067C0] hover:bg-[#F5F9FE]"
            }`}
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-[12px] font-semibold">
                <Mic className="h-4 w-4 shrink-0" />
                <span className="truncate">本机麦 → 对端</span>
              </div>
              <p
                className={`mt-0.5 truncate text-[10px] ${
                  presetLocalMicRoute ? "text-white/85" : "text-[#8792A2]"
                }`}
              >
                {presetLocalMicRoute ? "麦已接通 · 再次点击关闭" : "优先接入对端虚拟麦 / 扬声器"}
              </p>
            </div>
            <span
              className={`ml-2 h-2.5 w-2.5 shrink-0 rounded-full ${
                presetLocalMicRoute ? "animate-pulse bg-[#A7F3D0]" : "bg-[#D3DAE4]"
              }`}
            />
          </button>

          <button
            type="button"
            disabled={!remoteInv || !remoteDefaultMic || Boolean(pendingActionKey)}
            onClick={() => void togglePresetRemoteMic()}
            className={`flex items-center justify-between rounded-xl border p-3 text-left transition disabled:cursor-not-allowed disabled:opacity-45 ${
              presetRemoteMicRoute
                ? "border-[#0F7B5C] bg-[#0F7B5C] text-white shadow-xs"
                : "border-[#E5E9F0] bg-white text-[#1B222C] hover:border-[#0067C0] hover:bg-[#F5F9FE]"
            }`}
          >
            <div className="min-w-0">
              <div className="flex items-center gap-1.5 text-[12px] font-semibold">
                <Mic className="h-4 w-4 shrink-0" />
                <span className="truncate">对端麦 → 本机</span>
              </div>
              <p
                className={`mt-0.5 truncate text-[10px] ${
                  presetRemoteMicRoute ? "text-white/85" : "text-[#8792A2]"
                }`}
              >
                {presetRemoteMicRoute ? "麦已接通 · 再次点击关闭" : "优先接入本机虚拟麦 / 耳机"}
              </p>
            </div>
            <span
              className={`ml-2 h-2.5 w-2.5 shrink-0 rounded-full ${
                presetRemoteMicRoute ? "animate-pulse bg-[#A7F3D0]" : "bg-[#D3DAE4]"
              }`}
            />
          </button>
        </div>

        {audioState?.remote_error && (
          <div className="rounded-xl border border-[#F3D8A8] bg-[#FEF4E5] px-3.5 py-2 text-[11px] text-[#9A5B00]">
            对端音频暂未就绪：{audioState.remote_error}（本机多设备控制不受影响；对端更新后即可跨机使用）
          </div>
        )}

        {/* SECTION 1: Whole-PC Audio & Microphones (Direct 1-click rows) */}
        <section className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="text-[13px] font-semibold text-[#1B222C]">
              1. 整机声音与麦克风（点击右侧设备立刻发声）
            </h3>
            <div className="flex items-center gap-4 text-[11px] text-[#5B6676]">
              <label className="inline-flex cursor-pointer items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={audioConfig.allow_peer_audio}
                  onChange={(e) =>
                    void onUpdateConfig({ ...audioConfig, allow_peer_audio: e.target.checked })
                  }
                  className="h-3.5 w-3.5 accent-[#0067C0]"
                />
                <ShieldCheck className="h-3.5 w-3.5 text-[#0F7B5C]" />
                允许对端音频共享
              </label>
              <label className="inline-flex cursor-pointer items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={audioConfig.allow_peer_mic_capture}
                  disabled={!audioConfig.allow_peer_audio}
                  onChange={(e) =>
                    void onUpdateConfig({
                      ...audioConfig,
                      allow_peer_mic_capture: e.target.checked,
                    })
                  }
                  className="h-3.5 w-3.5 accent-[#0067C0]"
                />
                允许对端用麦
              </label>
              <label
                className="inline-flex cursor-pointer items-center gap-1.5"
                title="下次启动 LinkDesk 时自动恢复当前开启的整机/麦克风音频路由"
              >
                <input
                  type="checkbox"
                  checked={audioConfig.auto_restore_routes ?? true}
                  onChange={(e) =>
                    void onUpdateConfig({
                      ...audioConfig,
                      auto_restore_routes: e.target.checked,
                    })
                  }
                  className="h-3.5 w-3.5 accent-[#0F7B5C]"
                />
                开机恢复路由
              </label>
            </div>
          </div>

          <div className="space-y-2">
            {/* Local System Audio Row */}
            {localDefaultRender &&
              renderDirectSwitchRow(
                {
                  rowKey: `sys-local-${localDefaultRender.id}`,
                  host: "local",
                  hostLabel: localLabel,
                  kind: "system_device",
                  deviceId: localDefaultRender.id,
                  deviceName: localDefaultRender.name,
                  isDefaultDevice: true,
                },
                {
                  icon: <Monitor className="h-4 w-4" />,
                  title: "本机整机声音",
                  subtitle: `当前默认：${shortDeviceName(localDefaultRender.name)}`,
                  peak: localDefaultRender.peak_level,
                  muted: localDefaultRender.muted,
                  excludeSameDeviceId: localDefaultRender.id,
                },
              )}

            {/* Remote System Audio Row */}
            {selectedPeerId &&
              remoteDefaultRender &&
              renderDirectSwitchRow(
                {
                  rowKey: `sys-remote-${remoteDefaultRender.id}`,
                  host: selectedPeerId,
                  hostLabel: remoteLabel,
                  kind: "system_device",
                  deviceId: remoteDefaultRender.id,
                  deviceName: remoteDefaultRender.name,
                  isDefaultDevice: true,
                },
                {
                  icon: <Laptop className="h-4 w-4" />,
                  title: "对端整机声音",
                  subtitle: `当前默认：${shortDeviceName(remoteDefaultRender.name)}`,
                  peak: remoteDefaultRender.peak_level,
                  muted: remoteDefaultRender.muted,
                  excludeSameDeviceId: remoteDefaultRender.id,
                },
              )}

            {/* Local Microphones */}
            {(localInv?.capture_devices ?? []).map((mic) =>
              renderDirectSwitchRow(
                {
                  rowKey: `mic-local-${mic.id}`,
                  host: "local",
                  hostLabel: localLabel,
                  kind: "microphone",
                  deviceId: mic.id,
                  deviceName: mic.name,
                  isDefaultDevice: mic.is_default,
                },
                {
                  icon: <Mic className="h-4 w-4" />,
                  title: shortDeviceName(mic.name),
                  subtitle: mic.is_default ? "本机默认麦克风" : "本机麦克风",
                  peak: mic.peak_level,
                  muted: mic.muted,
                },
              ),
            )}

            {/* Remote Microphones */}
            {selectedPeerId &&
              (remoteInv?.capture_devices ?? []).map((mic) =>
                renderDirectSwitchRow(
                  {
                    rowKey: `mic-remote-${mic.id}`,
                    host: selectedPeerId,
                    hostLabel: remoteLabel,
                    kind: "microphone",
                    deviceId: mic.id,
                    deviceName: mic.name,
                    isDefaultDevice: mic.is_default,
                  },
                  {
                    icon: <Mic className="h-4 w-4" />,
                    title: shortDeviceName(mic.name),
                    subtitle: mic.is_default ? "对端默认麦克风" : "对端麦克风",
                    peak: mic.peak_level,
                    muted: mic.muted,
                  },
                ),
              )}
          </div>
        </section>

        {/* SECTION 2: Per-Application Routing (Direct 1-click rows) */}
        <section className="space-y-2">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div>
              <h3 className="text-[13px] font-semibold text-[#1B222C]">
                2. 按软件指定发声设备 ({allApps.length})
              </h3>
              <p className="text-[11px] text-[#8792A2]">
                想让某个软件在哪台电脑/哪个设备响，直接点亮它后面的设备按钮（支持多选同时发声）
              </p>
            </div>
            <div className="flex items-center gap-1 text-[11px]">
              {(
                [
                  ["all", "双机软件"],
                  ["local", localLabel],
                  ["remote", remoteLabel],
                ] as const
              ).map(([val, lbl]) => (
                <button
                  key={val}
                  type="button"
                  onClick={() => setAppHostFilter(val)}
                  className={`rounded-full px-2.5 py-0.5 font-medium transition ${
                    appHostFilter === val
                      ? "bg-[#0067C0] text-white"
                      : "bg-white text-[#5B6676] ring-1 ring-[#E5E9F0] hover:text-[#1B222C]"
                  }`}
                >
                  {lbl}
                </button>
              ))}
            </div>
          </div>

          {allApps.length > 0 ? (
            <div className="space-y-2">
              {allApps.map(({ host, hostLabel, app }) =>
                renderDirectSwitchRow(
                  {
                    rowKey: `app-${host}-${app.pid}-${app.endpoint_id}`,
                    host,
                    hostLabel,
                    kind: "app_process",
                    deviceId: null,
                    deviceName: app.display_name,
                    pid: app.pid,
                    processName: app.process_name,
                  },
                  {
                    icon: <AppWindow className="h-4 w-4" />,
                    title: app.display_name,
                    subtitle: `PID ${app.pid} · 当前：${shortDeviceName(app.endpoint_name)}`,
                    peak: app.peak_level,
                    muted: app.muted,
                    excludeSameDeviceId: app.endpoint_id,
                    extraHeaderRight: (
                      <button
                        type="button"
                        onClick={() =>
                          void onSetSessionState(host, app.pid, undefined, !app.muted)
                        }
                        title={app.muted ? "取消软件静音" : "静音此软件"}
                        className={`rounded-md p-1.5 transition ${
                          app.muted
                            ? "bg-[#FDECEA] text-[#C42B1C]"
                            : "text-[#8792A2] hover:bg-[#F0F3F7] hover:text-[#1B222C]"
                        }`}
                      >
                        {app.muted ? (
                          <VolumeX className="h-3.5 w-3.5" />
                        ) : (
                          <Volume2 className="h-3.5 w-3.5" />
                        )}
                      </button>
                    ),
                  },
                ),
              )}
            </div>
          ) : (
            <div className="rounded-xl border border-dashed border-[#D3DAE4] bg-white px-5 py-6 text-center text-[12px] text-[#8792A2]">
              当前暂无正在发声的软件。打开浏览器、音乐播放器或游戏播放一点声音后，这里会自动出现并支持一键分流。
            </div>
          )}
        </section>

        {/* SECTION 3: Collapsible Dual-PC Physical Hardware Overview */}
        <section className="fluent-card rounded-xl p-4">
          <button
            type="button"
            onClick={() => setHardwareExpanded((v) => !v)}
            className="flex w-full items-center justify-between text-left"
          >
            <div className="flex items-center gap-2">
              {hardwareExpanded ? (
                <ChevronDown className="h-4 w-4 text-[#5B6676]" />
              ) : (
                <ChevronRight className="h-4 w-4 text-[#5B6676]" />
              )}
              <h3 className="text-[13px] font-semibold text-[#1B222C]">
                3. 双机物理设备总控（
                {(localInv?.render_devices.length ?? 0) +
                  (localInv?.capture_devices.length ?? 0) +
                  (remoteInv?.render_devices.length ?? 0) +
                  (remoteInv?.capture_devices.length ?? 0)}{" "}
                个已识别设备）
              </h3>
            </div>
            <span className="text-[11px] text-[#8792A2]">
              {hardwareExpanded ? "点击收起" : "展开查看所有耳机/音箱/麦克风硬件音量与电平"}
            </span>
          </button>

          {hardwareExpanded && (
            <div className="mt-3.5 grid grid-cols-1 gap-4 border-t border-[#EEF1F5] pt-3.5 lg:grid-cols-2">
              {/* Local Hardware */}
              <div className="space-y-2">
                <div className="flex items-center gap-1.5 text-[11px] font-semibold text-[#0067C0]">
                  <Monitor className="h-3.5 w-3.5" />
                  本机 · {localLabel}（{localInv?.render_devices.length ?? 0} 播放 /{" "}
                  {localInv?.capture_devices.length ?? 0} 麦克风）
                </div>
                <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                  {(localInv?.render_devices ?? []).map((d) =>
                    renderHardwareMiniCard("local", d, false),
                  )}
                  {(localInv?.capture_devices ?? []).map((d) =>
                    renderHardwareMiniCard("local", d, true),
                  )}
                </div>
              </div>

              {/* Remote Hardware */}
              <div className="space-y-2">
                <div className="flex items-center gap-1.5 text-[11px] font-semibold text-[#0F7B5C]">
                  <Laptop className="h-3.5 w-3.5" />
                  对端 · {remoteLabel}（{remoteInv?.render_devices.length ?? 0} 播放 /{" "}
                  {remoteInv?.capture_devices.length ?? 0} 麦克风）
                </div>
                {remoteInv ? (
                  <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                    {remoteInv.render_devices.map((d) =>
                      renderHardwareMiniCard(selectedPeerId, d, false),
                    )}
                    {remoteInv.capture_devices.map((d) =>
                      renderHardwareMiniCard(selectedPeerId, d, true),
                    )}
                  </div>
                ) : (
                  <div className="rounded-lg border border-dashed border-[#D3DAE4] bg-[#FAFBFD] p-5 text-center text-[11px] text-[#8792A2]">
                    {selectedPeerId
                      ? "对端离线或尚未更新到支持音频矩阵的版本"
                      : "配对另一台电脑后将自动显示对端全部音频与麦克风设备"}
                  </div>
                )}
              </div>
            </div>
          )}
        </section>
      </div>
    </main>
  );
}
