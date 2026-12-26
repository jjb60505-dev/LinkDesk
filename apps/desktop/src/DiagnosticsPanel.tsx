import { useState } from "react";
import {
  Activity,
  AlertTriangle,
  ArrowRight,
  Cable,
  CheckCircle2,
  Gauge,
  Globe,
  Monitor,
  Network,
  Play,
  Power,
  RefreshCw,
  RotateCcw,
  RotateCw,
  ShieldCheck,
  Trash2,
  Wifi,
} from "lucide-react";
import { formatSize } from "./FileIcon";
import type {
  DiagnosticsResponse,
  NetShareStatus,
  QosConfig,
  QosStatus,
  SpeedtestResult,
  TrustedPeerView,
} from "./types";

interface DiagnosticsPanelProps {
  diag: DiagnosticsResponse | null;
  netshare: NetShareStatus | null;
  qos: QosStatus | null;
  trustedPeers: TrustedPeerView[];
  activePeerId: string | null;
  busy: boolean;
  onRefresh: () => void;
  onRunSpeedtest: (peerId: string, megabytes: number) => Promise<SpeedtestResult | null>;
  onClearOpenCache: () => void;
  onEnableNetShare: (publicAdapter?: string, privateAdapter?: string) => Promise<void>;
  onDisableNetShare: () => Promise<void>;
  onReactivateNetShare: (publicAdapter?: string, privateAdapter?: string) => Promise<void>;
  onJoinNetShare: (adapterName?: string, gatewayIp?: string) => Promise<void>;
  onRestoreNetShare: () => Promise<void>;
  onUpdateQos: (cfg: QosConfig) => Promise<void>;
  onGoDevices: () => void;
}

export function DiagnosticsPanel({
  diag,
  netshare,
  qos,
  trustedPeers,
  activePeerId,
  busy,
  onRefresh,
  onRunSpeedtest,
  onClearOpenCache,
  onEnableNetShare,
  onDisableNetShare,
  onReactivateNetShare,
  onJoinNetShare,
  onRestoreNetShare,
  onUpdateQos,
  onGoDevices,
}: DiagnosticsPanelProps) {
  const [selectedPeerId, setSelectedPeerId] = useState<string>(
    activePeerId ?? trustedPeers[0]?.device_id ?? "",
  );
  const [sizeMb, setSizeMb] = useState<number>(32);
  const [testing, setTesting] = useState(false);
  const [speedResult, setSpeedResult] = useState<SpeedtestResult | null>(null);
  const [publicAdapterDraft, setPublicAdapterDraft] = useState<string>("");
  const [privateAdapterDraft, setPrivateAdapterDraft] = useState<string>("");
  const [joinAdapterDraft, setJoinAdapterDraft] = useState<string>("");
  const [joinGatewayDraft, setJoinGatewayDraft] = useState<string>("");
  const [netBusy, setNetBusy] = useState(false);

  const effectivePeerId =
    trustedPeers.some((p) => p.device_id === selectedPeerId)
      ? selectedPeerId
      : (activePeerId ?? trustedPeers[0]?.device_id ?? "");

  const adapters = netshare?.adapters ?? [];
  const effectivePublic =
    adapters.some((a) => a.name === publicAdapterDraft)
      ? publicAdapterDraft
      : (netshare?.public_adapter ?? netshare?.suggested_public_adapter ?? "");
  const effectivePrivate =
    adapters.some((a) => a.name === privateAdapterDraft)
      ? privateAdapterDraft
      : (netshare?.private_adapter ?? netshare?.suggested_private_adapter ?? "");
  const activeOffer = netshare?.peer_offers[0] ?? null;
  const effectiveJoinGateway = joinGatewayDraft.trim() || activeOffer?.gateway_ip || "192.168.137.1";
  const defaultJoinAdapter =
    adapters.find((a) => !a.is_virtual && a.status === "Up" && a.is_direct_link_candidate)?.name ??
    netshare?.suggested_private_adapter ??
    "";
  const effectiveJoinAdapter =
    adapters.some((a) => a.name === joinAdapterDraft) ? joinAdapterDraft : defaultJoinAdapter;

  const runNetAction = async (fn: () => Promise<void>) => {
    setNetBusy(true);
    try {
      await fn();
    } finally {
      setNetBusy(false);
    }
  };

  const handleSpeedtest = async () => {
    if (!effectivePeerId) {
      onGoDevices();
      return;
    }
    setTesting(true);
    try {
      const res = await onRunSpeedtest(effectivePeerId, sizeMb);
      if (res) setSpeedResult(res);
    } finally {
      setTesting(false);
    }
  };

  const gbpsPercent = speedResult
    ? Math.min(100, Math.round((speedResult.throughput_mbps / 1000) * 100))
    : 0;

  return (
    <main className="mx-auto flex w-full max-w-4xl flex-1 flex-col gap-5 overflow-y-auto px-8 py-7">
      <div className="flex items-end justify-between gap-4">
        <div>
          <h2 className="text-[20px] font-semibold text-[#1B222C]">网络共享与链路诊断</h2>
          <p className="mt-1 text-[13px] text-[#5B6676]">
            一键将本机网络通过直连网线共享给另一台电脑（Windows ICS），并支持千兆加密测速与冲突检查。
          </p>
        </div>
        <button
          onClick={onRefresh}
          disabled={busy || netBusy}
          className="inline-flex items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:bg-[#F0F3F7] disabled:opacity-50"
        >
          <RefreshCw className={`h-3.5 w-3.5 ${netBusy ? "animate-spin" : ""}`} />
          重新检测
        </button>
      </div>

      {/* One-Click Network Sharing (Windows ICS Host + Peer Join/Restore) */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <div
              className={`flex h-10 w-10 items-center justify-center rounded-xl ${
                netshare?.ics_active || netshare?.joined_via_linkdesk
                  ? "bg-[#E9F6F1] text-[#0F7B5C]"
                  : "bg-[#EBF3FC] text-[#0067C0]"
              }`}
            >
              <Wifi className="h-5 w-5" />
            </div>
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <h3 className="text-[15px] font-semibold text-[#1B222C]">
                  一键共享网络 (Windows ICS)
                </h3>
                {netshare?.ics_active ? (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[#E9F6F1] px-2.5 py-0.5 text-[11px] font-medium text-[#0F7B5C]">
                    <span className="h-1.5 w-1.5 rounded-full bg-[#0F7B5C]" />
                    正在共享 · 网关 {netshare.gateway_ip}
                  </span>
                ) : netshare?.joined_via_linkdesk ? (
                  <span className="inline-flex items-center gap-1 rounded-full bg-[#E9F6F1] px-2.5 py-0.5 text-[11px] font-medium text-[#0F7B5C]">
                    <Globe className="h-3 w-3" />
                    已通过网线共用主机网络
                  </span>
                ) : (
                  <span className="rounded-full bg-[#F0F3F7] px-2.5 py-0.5 text-[11px] font-medium text-[#5B6676]">
                    未开启共享
                  </span>
                )}
              </div>
              <p className="mt-0.5 text-[12px] text-[#5B6676]">
                将主机的 Wi-Fi / 宽带通过直连网线共享给副机；点击按钮时弹出一次 Windows 管理员授权，平时保持普通权限运行。
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {netshare?.ics_active ? (
              <>
                <button
                  onClick={() =>
                    void runNetAction(() =>
                      onReactivateNetShare(effectivePublic || undefined, effectivePrivate || undefined),
                    )
                  }
                  disabled={netBusy || busy}
                  title="解决 Windows 重启或休眠后 ICS 界面显示已开启但副机上不了网的问题"
                  className="inline-flex items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0] disabled:opacity-50"
                >
                  <RotateCw className={`h-3.5 w-3.5 ${netBusy ? "animate-spin" : ""}`} />
                  一键修复假在线
                </button>
                <button
                  onClick={() => void runNetAction(onDisableNetShare)}
                  disabled={netBusy || busy}
                  className="inline-flex items-center gap-1.5 rounded-md border border-[#F1C5C1] bg-white px-3 py-1.5 text-[12px] font-medium text-[#C42B1C] transition hover:bg-[#FDECEA] disabled:opacity-50"
                >
                  <Power className="h-3.5 w-3.5" />
                  关闭共享
                </button>
              </>
            ) : (
              <button
                onClick={() =>
                  void runNetAction(() =>
                    onEnableNetShare(effectivePublic || undefined, effectivePrivate || undefined),
                  )
                }
                disabled={netBusy || busy || !effectivePublic || !effectivePrivate}
                className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-4 py-2 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#005BA9] disabled:opacity-50"
              >
                <Wifi className="h-3.5 w-3.5" />
                {netBusy ? "正在配置共享…" : "一键共享本机网络"}
              </button>
            )}
          </div>
        </div>

        {/* Visual Adapter Routing Selector */}
        <div className="mt-4 grid grid-cols-1 items-center gap-3 rounded-xl border border-[#E5E9F0] bg-[#FAFBFD] p-3.5 md:grid-cols-[1fr_auto_1fr]">
          <div>
            <label className="mb-1 block text-[11px] font-medium text-[#5B6676]">
              上网出口网卡（提供外网）
            </label>
            <select
              value={effectivePublic}
              onChange={(e) => setPublicAdapterDraft(e.target.value)}
              disabled={netBusy}
              className="w-full rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
            >
              {adapters.length === 0 && <option value="">正在检测网卡…</option>}
              {adapters.map((a) => (
                <option key={`pub-${a.name}`} value={a.name}>
                  {a.name}
                  {a.ipv4 ? ` (${a.ipv4})` : ""}
                  {a.has_internet_route ? " · 推荐出口" : ""}
                  {a.is_virtual ? " [虚拟]" : ""}
                </option>
              ))}
            </select>
          </div>

          <div className="flex flex-col items-center justify-center px-1 text-[#0067C0]">
            <ArrowRight className="h-4 w-4 rotate-90 md:rotate-0" />
            <span className="mt-0.5 text-[10px] font-medium text-[#8792A2]">ICS NAT</span>
          </div>

          <div>
            <label className="mb-1 block text-[11px] font-medium text-[#5B6676]">
              直连共享网卡（接对端网线）
            </label>
            <select
              value={effectivePrivate}
              onChange={(e) => setPrivateAdapterDraft(e.target.value)}
              disabled={netBusy}
              className="w-full rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
            >
              {adapters.length === 0 && <option value="">正在检测网卡…</option>}
              {adapters.map((a) => (
                <option key={`priv-${a.name}`} value={a.name}>
                  {a.name}
                  {a.ipv4 ? ` (${a.ipv4})` : ""}
                  {a.is_direct_link_candidate ? " · 直连网口" : ""}
                  {a.is_virtual ? " [虚拟]" : ""}
                </option>
              ))}
            </select>
          </div>
        </div>

        {/* System Proxy Tip */}
        {netshare?.proxy_hint.enabled && (
          <div className="mt-3 flex items-start gap-2 rounded-lg border border-[#F3D8A8] bg-[#FEF4E5] px-3 py-2 text-[12px] text-[#7A4700]">
            <AlertTriangle className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[#9A5B00]" />
            <span>
              检测到本机开启了系统代理
              {netshare.proxy_hint.server ? ` (${netshare.proxy_hint.server})` : ""}
              ：普通网页可直接共享，若需副机同步走代理，请在代理软件里开启「允许局域网连接」或 TUN 模式。
            </span>
          </div>
        )}

        {/* Peer Side: One-Click Join Host Network & Restore */}
        {(!netshare?.ics_active || netshare?.has_client_backup || activeOffer) && (
          <div
            className={`mt-4 rounded-xl border p-3.5 ${
              activeOffer
                ? "border-[#B8D7F4] bg-[#F2F7FD]"
                : "border-[#E5E9F0] bg-[#FAFBFD]"
            }`}
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <p className="text-[13px] font-semibold text-[#1B222C]">
                  {activeOffer
                    ? `对端 ${activeOffer.peer_name} 已开启网络共享（网关 ${activeOffer.gateway_ip}）`
                    : "副机一键接入对端共享网络"}
                </p>
                <p className="mt-0.5 text-[11px] text-[#5B6676]">
                  自动备份本机原网卡设置，将直连有线网卡的默认网关与 DNS 指向主机（保留原静态 IP，LinkDesk 不断连）。
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {netshare?.has_client_backup && (
                  <button
                    onClick={() => void runNetAction(onRestoreNetShare)}
                    disabled={netBusy || busy}
                    className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:bg-[#F0F3F7] disabled:opacity-50"
                  >
                    <RotateCcw className="h-3.5 w-3.5" />
                    一键还原网络
                  </button>
                )}
                {!netshare?.ics_active && (
                  <button
                    onClick={() =>
                      void runNetAction(() =>
                        onJoinNetShare(effectiveJoinAdapter || undefined, effectiveJoinGateway),
                      )
                    }
                    disabled={netBusy || busy || !effectiveJoinAdapter}
                    className="inline-flex items-center gap-1.5 rounded-md bg-[#0F7B5C] px-3.5 py-1.5 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#0C664C] disabled:opacity-50"
                  >
                    <Globe className="h-3.5 w-3.5" />
                    {netshare?.joined_via_linkdesk ? "重新应用网关" : "一键接入主机网络"}
                  </button>
                )}
              </div>
            </div>

            {!netshare?.ics_active && (
              <div className="mt-3 flex flex-wrap items-center gap-2.5 text-[12px]">
                <select
                  value={effectiveJoinAdapter}
                  onChange={(e) => setJoinAdapterDraft(e.target.value)}
                  disabled={netBusy}
                  className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
                >
                  {adapters
                    .filter((a) => !a.is_virtual)
                    .map((a) => (
                      <option key={`join-${a.name}`} value={a.name}>
                        直连网卡：{a.name}
                        {a.ipv4 ? ` (${a.ipv4})` : ""}
                      </option>
                    ))}
                </select>
                <label className="flex items-center gap-1.5 text-[#5B6676]">
                  <span>主机网关</span>
                  <input
                    type="text"
                    value={joinGatewayDraft || activeOffer?.gateway_ip || "192.168.137.1"}
                    onChange={(e) => setJoinGatewayDraft(e.target.value)}
                    disabled={netBusy}
                    className="w-36 rounded-md border border-[#D3DAE4] bg-white px-2 py-1 font-mono text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
                  />
                </label>
              </div>
            )}

            {netshare?.backup_summary && (
              <p className="mt-2 text-[11px] text-[#5B6676]">
                已保存还原快照：{netshare.backup_summary}
              </p>
            )}
          </div>
        )}
      </section>

      {/* Smart Link QoS Card */}
      {qos && (
        <section className="fluent-card rounded-xl p-5">
          <div className="flex flex-wrap items-start justify-between gap-3">
            <div className="flex items-center gap-2.5">
              <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#EBF3FC] text-[#0067C0]">
                <Gauge className="h-5 w-5" />
              </div>
              <div>
                <h3 className="text-[14px] font-semibold text-[#1B222C]">
                  链路智能 QoS（扩展副屏 / KVM 带宽礼让）
                </h3>
                <p className="text-[12px] text-[#5B6676]">
                  后台同步大模型或大文件时自动给扩展副屏画面和 KVM 键鼠让出千兆带宽，空闲时自动恢复满速。
                </p>
              </div>
            </div>
            <span
              className={`rounded-full px-2.5 py-0.5 text-[11px] font-medium tabular-nums ${
                qos.throttling_active
                  ? "bg-[#FEF4E5] text-[#9A5B00]"
                  : "bg-[#E9F6F1] text-[#0F7B5C]"
              }`}
            >
              {qos.throttling_active
                ? `智能限流中 · ${qos.effective_limit_mbps} MB/s (${
                    qos.reason === "extended_display"
                      ? "扩展副屏活跃"
                      : qos.reason === "kvm"
                        ? "KVM 活跃"
                        : "手动上限"
                  })`
                : qos.config.enabled
                  ? "当前满速千兆（空闲未限流）"
                  : "QoS 已关闭"}
            </span>
          </div>

          <div className="mt-3.5 grid grid-cols-1 gap-3 sm:grid-cols-3 text-[12px]">
            <label className="flex cursor-pointer items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2.5">
              <span className="font-medium text-[#1B222C]">启用智能 QoS 礼让</span>
              <input
                type="checkbox"
                checked={qos.config.enabled}
                onChange={(e) =>
                  void onUpdateQos({ ...qos.config, enabled: e.target.checked })
                }
                className="h-4 w-4 accent-[#0067C0]"
              />
            </label>

            <div className="flex items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2">
              <span className="text-[#5B6676]">副屏/KVM 时文件上限</span>
              <select
                disabled={!qos.config.enabled || busy}
                value={qos.config.realtime_limit_mbps}
                onChange={(e) =>
                  void onUpdateQos({
                    ...qos.config,
                    realtime_limit_mbps: Number.parseInt(e.target.value, 10),
                  })
                }
                className="rounded border border-[#D3DAE4] bg-white px-2 py-0.5 font-mono text-[12px] focus:border-[#0067C0] focus:outline-none disabled:opacity-50"
              >
                <option value={15}>15 MB/s</option>
                <option value={25}>25 MB/s (推荐)</option>
                <option value={40}>40 MB/s</option>
                <option value={60}>60 MB/s</option>
              </select>
            </div>

            <div className="flex items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2">
              <span className="text-[#5B6676]">空闲时手动上限</span>
              <select
                disabled={!qos.config.enabled || busy}
                value={qos.config.manual_limit_mbps}
                onChange={(e) =>
                  void onUpdateQos({
                    ...qos.config,
                    manual_limit_mbps: Number.parseInt(e.target.value, 10),
                  })
                }
                className="rounded border border-[#D3DAE4] bg-white px-2 py-0.5 font-mono text-[12px] focus:border-[#0067C0] focus:outline-none disabled:opacity-50"
              >
                <option value={0}>不限速（满千兆）</option>
                <option value={30}>30 MB/s</option>
                <option value={60}>60 MB/s</option>
                <option value={90}>90 MB/s</option>
              </select>
            </div>
          </div>
          {qos.paced_bytes_total > 0 && (
            <p className="mt-2 text-[11px] text-[#8792A2] tabular-nums">
              本次会话已累计平滑限流传输：{formatSize(qos.paced_bytes_total)}
            </p>
          )}
        </section>
      )}

      {/* Summary Health Cards */}
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <div className="fluent-card rounded-xl p-4">
          <div className="flex items-center justify-between">
            <span className="text-[12px] text-[#5B6676]">有线直连</span>
            <Cable
              className={`h-4 w-4 ${diag?.has_direct_wired ? "text-[#0F7B5C]" : "text-[#9A5B00]"}`}
            />
          </div>
          <p className="mt-2 text-[15px] font-semibold text-[#1B222C]">
            {diag?.has_direct_wired ? "直连网口就绪" : "仅局域网"}
          </p>
          <p className="mt-0.5 text-[11px] text-[#8792A2]">
            {diag?.has_direct_wired ? "优先走 192.168.137.x / 169.254.x" : "未检测到网线直连网段"}
          </p>
        </div>

        <div className="fluent-card rounded-xl p-4">
          <div className="flex items-center justify-between">
            <span className="text-[12px] text-[#5B6676]">监听端口</span>
            <ShieldCheck className="h-4 w-4 text-[#0067C0]" />
          </div>
          <p className="mt-2 text-[15px] font-semibold text-[#1B222C] tabular-nums">
            {diag ? `${diag.control_port} / ${diag.data_port}` : "—"}
          </p>
          <p className="mt-0.5 text-[11px] text-[#8792A2] tabular-nums">
            UDP 发现 {diag?.discovery_port ?? 45820} · TLS 1.3
          </p>
        </div>

        <div className="fluent-card rounded-xl p-4">
          <div className="flex items-center justify-between">
            <span className="text-[12px] text-[#5B6676]">跨屏冲突检查</span>
            {diag && diag.conflicts.length > 0 ? (
              <AlertTriangle className="h-4 w-4 text-[#9A5B00]" />
            ) : (
              <CheckCircle2 className="h-4 w-4 text-[#0F7B5C]" />
            )}
          </div>
          <p className="mt-2 text-[15px] font-semibold text-[#1B222C]">
            {diag
              ? diag.conflicts.length === 0
                ? "无冲突进程"
                : `发现 ${diag.conflicts.length} 款冲突软件`
              : "检测中…"}
          </p>
          <p className="mt-0.5 truncate text-[11px] text-[#8792A2]">
            {diag && diag.conflicts.length > 0
              ? diag.conflicts.map((c) => c.display_name).join("、")
              : "钩子通道干净无抢占"}
          </p>
        </div>

        <div className="fluent-card rounded-xl p-4">
          <div className="flex items-center justify-between">
            <span className="text-[12px] text-[#5B6676]">虚拟扩展屏</span>
            <Monitor
              className={`h-4 w-4 ${diag?.virtual_driver.enabled ? "text-[#0F7B5C]" : "text-[#5B6676]"}`}
            />
          </div>
          <p className="mt-2 text-[15px] font-semibold text-[#1B222C]">
            {diag?.virtual_driver.enabled
              ? "已启用"
              : diag?.virtual_driver.installed
                ? "已安装未启用"
                : "未安装"}
          </p>
          <p className="mt-0.5 text-[11px] text-[#8792A2] tabular-nums">
            当前活跃显示器 {diag?.monitors.length ?? 0} 块
          </p>
        </div>
      </div>

      {/* Conflicting Software Detail Banner */}
      {diag && diag.conflicts.length > 0 && (
        <section className="rounded-xl border border-[#F3D8A8] bg-[#FEF4E5] p-4">
          <div className="flex items-start gap-3">
            <AlertTriangle className="mt-0.5 h-5 w-5 shrink-0 text-[#9A5B00]" />
            <div className="flex-1">
              <h3 className="text-[13px] font-semibold text-[#7A4700]">
                检测到其他跨屏软件正在运行（只读检测，不会自动关闭）
              </h3>
              <p className="mt-1 text-[12px] text-[#8A5100]">
                同时运行多套全局鼠标钩子会导致拖移 Word/PPT 窗口时光标被抢占或闪烁。建议在系统托盘退出以下软件后再体验 LinkDesk：
              </p>
              <div className="mt-2.5 space-y-1.5">
                {diag.conflicts.map((c) => (
                  <div
                    key={c.display_name}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-lg bg-white/75 px-3 py-2 text-[12px]"
                  >
                    <div>
                      <strong className="text-[#1B222C]">{c.display_name}</strong>
                      <span className="ml-2 text-[#5B6676]">{c.reason}</span>
                    </div>
                    <span className="font-mono text-[11px] text-[#8792A2] tabular-nums">
                      PID: {c.pids.join(", ")}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          </div>
        </section>
      )}

      {/* Gigabit TLS 1.3 Speedtest & Latency */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#EBF3FC] text-[#0067C0]">
              <Gauge className="h-5 w-5" />
            </div>
            <div>
              <h3 className="text-[14px] font-semibold text-[#1B222C]">
                双机千兆加密通道测速 & 延迟 (TLS 1.3)
              </h3>
              <p className="text-[12px] text-[#5B6676]">
                纯内存端到端基准测速（不受硬盘读写拖慢），同时测量 5 次控制信道往返延迟。
              </p>
            </div>
          </div>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-3">
          {trustedPeers.length === 0 ? (
            <button
              onClick={onGoDevices}
              className="rounded-md border border-dashed border-[#CBD3DE] bg-[#FAFBFD] px-3.5 py-2 text-[12px] text-[#0067C0] hover:bg-[#EBF3FC]"
            >
              请先配对对端电脑后进行测速 →
            </button>
          ) : (
            <>
              <select
                value={effectivePeerId}
                onChange={(e) => setSelectedPeerId(e.target.value)}
                className="rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
              >
                {trustedPeers.map((tp) => (
                  <option key={tp.device_id} value={tp.device_id}>
                    {tp.display_name} ({tp.last_known_ip ?? "未知 IP"}){tp.online ? " · 在线" : ""}
                  </option>
                ))}
              </select>

              <div className="flex items-center rounded-md border border-[#D3DAE4] bg-[#F7F8FA] p-0.5 text-[12px]">
                {[16, 32, 64].map((mb) => (
                  <button
                    key={mb}
                    onClick={() => setSizeMb(mb)}
                    className={`rounded px-2.5 py-1 font-medium transition ${
                      sizeMb === mb
                        ? "bg-white text-[#0067C0] shadow-xs"
                        : "text-[#5B6676] hover:text-[#1B222C]"
                    }`}
                  >
                    {mb} MB
                  </button>
                ))}
              </div>

              <button
                onClick={() => void handleSpeedtest()}
                disabled={testing || !effectivePeerId}
                className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-4 py-1.5 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#005BA9] disabled:opacity-50"
              >
                <Play className="h-3.5 w-3.5 fill-current" />
                {testing ? "正在测速…" : "开始测速"}
              </button>
            </>
          )}
        </div>

        {speedResult && (
          <div className="mt-4 rounded-xl border border-[#E5E9F0] bg-[#FAFBFD] p-4">
            <div className="grid grid-cols-1 gap-4 sm:grid-cols-3">
              <div>
                <p className="text-[11px] text-[#8792A2]">实测加密吞吐</p>
                <p className="mt-1 text-[22px] font-semibold text-[#0067C0] tabular-nums">
                  {speedResult.throughput_mbytes_per_sec.toFixed(1)}{" "}
                  <span className="text-[13px] font-normal text-[#5B6676]">MB/s</span>
                </p>
                <p className="text-[11px] text-[#5B6676] tabular-nums">
                  约 {speedResult.throughput_mbps.toFixed(0)} Mbps
                </p>
              </div>
              <div>
                <p className="text-[11px] text-[#8792A2]">平均往返延迟 (RTT)</p>
                <p className="mt-1 text-[22px] font-semibold text-[#0F7B5C] tabular-nums">
                  {speedResult.rtt_avg_ms.toFixed(2)}{" "}
                  <span className="text-[13px] font-normal text-[#5B6676]">ms</span>
                </p>
                <p className="text-[11px] text-[#5B6676] tabular-nums">
                  最小 {speedResult.rtt_min_ms.toFixed(2)} ms · 最大 {speedResult.rtt_max_ms.toFixed(2)} ms
                </p>
              </div>
              <div>
                <p className="text-[11px] text-[#8792A2]">测试目标</p>
                <p className="mt-1 text-[14px] font-semibold text-[#1B222C]">
                  {speedResult.peer_name}
                </p>
                <p className="text-[11px] text-[#5B6676] tabular-nums">
                  {speedResult.peer_ip} · {formatSize(speedResult.bytes_transferred)} /{" "}
                  {speedResult.duration_ms} ms
                </p>
              </div>
            </div>

            <div className="mt-3.5">
              <div className="mb-1 flex justify-between text-[11px] text-[#8792A2] tabular-nums">
                <span>千兆网口参考饱和度</span>
                <span>{gbpsPercent}% (1000 Mbps)</span>
              </div>
              <div className="h-2 w-full overflow-hidden rounded-full bg-[#E5E9F0]">
                <div
                  className="h-full rounded-full bg-gradient-to-r from-[#0067C0] to-[#0F7B5C] transition-all"
                  style={{ width: `${Math.max(4, gbpsPercent)}%` }}
                />
              </div>
            </div>
          </div>
        )}
      </section>

      {/* Local Network Interfaces */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex items-center justify-between">
          <h3 className="flex items-center gap-2 text-[14px] font-semibold text-[#1B222C]">
            <Network className="h-4 w-4 text-[#0067C0]" />
            本机网络接口优先级
          </h3>
          {diag && diag.open_cache_bytes > 0 && (
            <button
              onClick={onClearOpenCache}
              className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#5B6676] hover:bg-[#FDECEA] hover:text-[#C42B1C]"
            >
              <Trash2 className="h-3 w-3" />
              清理临时打开缓存 ({formatSize(diag.open_cache_bytes)})
            </button>
          )}
        </div>

        <div className="mt-3 divide-y divide-[#F0F2F6]">
          {(diag?.interfaces ?? []).length === 0 ? (
            <p className="py-4 text-center text-[12px] text-[#8792A2]">未获取到活跃网络接口</p>
          ) : (
            (diag?.interfaces ?? []).map((iface) => (
              <div
                key={`${iface.name}-${iface.ipv4}`}
                className="flex flex-wrap items-center justify-between gap-2 py-2.5 text-[12px]"
              >
                <div className="flex items-center gap-2.5">
                  <Activity
                    className={`h-4 w-4 ${
                      iface.tier === "direct_wired" ? "text-[#0F7B5C]" : "text-[#8792A2]"
                    }`}
                  />
                  <span className="font-medium text-[#1B222C]">{iface.name}</span>
                  <span
                    className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                      iface.tier === "direct_wired"
                        ? "bg-[#E9F6F1] text-[#0F7B5C]"
                        : "bg-[#F0F3F7] text-[#5B6676]"
                    }`}
                  >
                    {iface.tier === "direct_wired" ? "有线直连（优先）" : "局域网"}
                  </span>
                </div>
                <span className="font-mono text-[#5B6676] tabular-nums">
                  {iface.ipv4} / {iface.netmask} · 广播 {iface.broadcast}
                </span>
              </div>
            ))
          )}
        </div>
      </section>
    </main>
  );
}
