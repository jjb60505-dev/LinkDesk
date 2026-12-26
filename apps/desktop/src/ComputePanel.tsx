import { useEffect, useRef, useState } from "react";
import {
  Activity,
  Bell,
  BellOff,
  Bot,
  Check,
  Clock,
  Copy,
  Cpu,
  Download,
  Eye,
  FolderSync,
  KeyRound,
  Link2,
  OctagonAlert,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  Search,
  Server,
  ShieldAlert,
  ShieldCheck,
  Sparkles,
  Square,
  Terminal,
  Trash2,
  X,
} from "lucide-react";
import { formatSize } from "./FileIcon";
import type {
  ActiveTunnelInfo,
  AgentComputeConfig,
  AgentTaskLogsResponse,
  AgentTaskSummary,
  HostHardwareStats,
  LocalManagedServiceItem,
  ManagedServiceConfig,
  ManagedServiceLogsResponse,
  ManagedServiceView,
  McpInfoResponse,
  McpSkillInfo,
  ShareSummary,
  TrustedPeerView,
  WatchRuleStatus,
} from "./types";

interface ComputePanelProps {
  localStats: HostHardwareStats | null;
  remoteStats: HostHardwareStats | null;
  agentConfig: AgentComputeConfig | null;
  hostTasks: AgentTaskSummary[];
  localServices: LocalManagedServiceItem[];
  remoteServices: ManagedServiceView[];
  localShares: ShareSummary[];
  remoteShares: ShareSummary[];
  watchRules: WatchRuleStatus[];
  tunnels: ActiveTunnelInfo[];
  mcpInfo: McpInfoResponse | null;
  mcpSkill: McpSkillInfo | null;
  trustedPeers: TrustedPeerView[];
  selectedPeerId: string;
  busy: boolean;
  onSelectPeer: (peerId: string) => void;
  onRefresh: () => void;
  onUpdateAgentConfig: (cfg: AgentComputeConfig) => Promise<void>;
  onGrantLease: (minutes: number, includeGui: boolean) => Promise<void>;
  onInstallMcpSkill: () => Promise<void>;
  onEmergencyStop: () => Promise<void>;
  onFetchTaskLogs: (taskId: string) => Promise<AgentTaskLogsResponse | null>;
  onKillTask: (taskId: string) => Promise<void>;
  onDetectLocalServices: () => Promise<ManagedServiceConfig[]>;
  onUpsertLocalService: (
    svc: Omit<ManagedServiceConfig, "service_id"> & { service_id?: string },
  ) => Promise<void>;
  onDeleteLocalService: (serviceId: string) => Promise<void>;
  onStartLocalService: (serviceId: string) => Promise<void>;
  onStopLocalService: (serviceId: string) => Promise<void>;
  onFetchLocalServiceLogs: (serviceId: string) => Promise<ManagedServiceLogsResponse | null>;
  onStartRemoteService: (
    peerId: string,
    serviceId: string,
    autoTunnel: boolean,
  ) => Promise<void>;
  onStopRemoteService: (peerId: string, serviceId: string) => Promise<void>;
  onFetchRemoteServiceLogs: (
    peerId: string,
    serviceId: string,
  ) => Promise<ManagedServiceLogsResponse | null>;
  onStartWatch: (payload: {
    peer_id: string;
    local_share_id: string;
    local_rel_path: string;
    remote_share_id: string;
    remote_rel_path: string;
    ignore_patterns: string[];
    debounce_ms: number;
    sync_on_start: boolean;
  }) => Promise<void>;
  onStopWatch: (watchId: string) => Promise<void>;
  onOpenTunnel: (
    peerId: string,
    localPort: number,
    remotePort: number,
    label?: string,
  ) => Promise<void>;
  onCloseTunnel: (tunnelId: string) => Promise<void>;
  onRotateMcpToken: () => Promise<void>;
  onCopyText: (text: string, label: string) => void;
  onIdleCompleteAlert: (peerName: string) => void;
  onGoDevices: () => void;
}

const TUNNEL_PRESETS = [
  { label: "Ollama", port: 11434 },
  { label: "LM Studio", port: 1234 },
  { label: "ComfyUI", port: 8188 },
  { label: "SD WebUI", port: 7860 },
  { label: "Jupyter", port: 8888 },
  { label: "Vite", port: 5173 },
  { label: "Dev 3000", port: 3000 },
];

const MCP_TOOLS_LIST = [
  "linkdesk_list_peers",
  "linkdesk_host_stats",
  "linkdesk_host_services",
  "linkdesk_watch_sync",
  "linkdesk_list_shares",
  "linkdesk_list_dir",
  "linkdesk_search_files",
  "linkdesk_read_file",
  "linkdesk_write_file",
  "linkdesk_sync_folder",
  "linkdesk_run_command",
  "linkdesk_task_status",
  "linkdesk_port_tunnel",
  "linkdesk_peer_screenshot",
  "linkdesk_peer_gui_action",
];

function formatGb(bytes: number): string {
  return (bytes / (1024 * 1024 * 1024)).toFixed(1);
}

function MeterBar({ percent, tone = "blue" }: { percent: number; tone?: "blue" | "green" | "amber" }) {
  const clamped = Math.max(0, Math.min(100, percent));
  const barColor =
    clamped >= 88
      ? "bg-[#C42B1C]"
      : tone === "green"
        ? "bg-[#0F7B5C]"
        : tone === "amber"
          ? "bg-[#C87D0A]"
          : "bg-[#0067C0]";
  return (
    <div className="h-1.5 w-full overflow-hidden rounded-full bg-[#E5E9F0]">
      <div
        className={`h-full rounded-full transition-all duration-300 ${barColor}`}
        style={{ width: `${Math.max(2, clamped)}%` }}
      />
    </div>
  );
}

function HardwareCard({
  title,
  subtitle,
  stats,
  emptyHint,
}: {
  title: string;
  subtitle: string;
  stats: HostHardwareStats | null;
  emptyHint: string;
}) {
  const memPct =
    stats && stats.memory_total_bytes > 0
      ? (stats.memory_used_bytes / stats.memory_total_bytes) * 100
      : 0;

  return (
    <div className="fluent-card rounded-xl p-4">
      <div className="flex items-start justify-between gap-2">
        <div>
          <p className="text-[11px] font-medium text-[#8792A2]">{subtitle}</p>
          <h3 className="mt-0.5 text-[15px] font-semibold text-[#1B222C]">{title}</h3>
        </div>
        {stats && (
          <span
            className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[10px] font-medium ${
              stats.agent_bridge_enabled
                ? "bg-[#E9F6F1] text-[#0F7B5C]"
                : "bg-[#F0F3F7] text-[#5B6676]"
            }`}
          >
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                stats.agent_bridge_enabled ? "bg-[#0F7B5C]" : "bg-[#8792A2]"
              }`}
            />
            {stats.agent_bridge_enabled
              ? `Agent 协作中${stats.running_task_count > 0 ? ` · ${stats.running_task_count} 任务` : ""}`
              : "Agent 协作关闭"}
          </span>
        )}
      </div>

      {!stats ? (
        <p className="mt-4 py-6 text-center text-[12px] text-[#8792A2]">{emptyHint}</p>
      ) : (
        <div className="mt-3.5 space-y-3">
          <div>
            <div className="mb-1 flex justify-between text-[12px] tabular-nums">
              <span className="text-[#5B6676]">CPU ({stats.cpu_cores} 核)</span>
              <span className="font-semibold text-[#1B222C]">
                {stats.cpu_usage_percent.toFixed(1)}%
              </span>
            </div>
            <MeterBar percent={stats.cpu_usage_percent} tone="blue" />
          </div>

          <div>
            <div className="mb-1 flex justify-between text-[12px] tabular-nums">
              <span className="text-[#5B6676]">内存</span>
              <span className="font-semibold text-[#1B222C]">
                {formatGb(stats.memory_used_bytes)} / {formatGb(stats.memory_total_bytes)} GB (
                {Math.round(memPct)}%)
              </span>
            </div>
            <MeterBar percent={memPct} tone="green" />
          </div>

          {stats.gpus.length > 0 ? (
            stats.gpus.map((g, idx) => {
              const vramPct =
                g.memory_used_mb != null && g.memory_total_mb && g.memory_total_mb > 0
                  ? (g.memory_used_mb / g.memory_total_mb) * 100
                  : 0;
              return (
                <div
                  key={`${g.name}-${idx}`}
                  className="rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] p-2.5"
                >
                  <div className="flex items-center justify-between gap-2 text-[11px]">
                    <span className="truncate font-semibold text-[#1B222C]">{g.name}</span>
                    {g.temperature_c != null && (
                      <span className="shrink-0 font-mono text-[#5B6676] tabular-nums">
                        {Math.round(g.temperature_c)}°C
                      </span>
                    )}
                  </div>
                  {g.utilization_percent != null && (
                    <div className="mt-1.5">
                      <div className="mb-0.5 flex justify-between text-[11px] text-[#5B6676] tabular-nums">
                        <span>GPU 算力</span>
                        <span>{Math.round(g.utilization_percent)}%</span>
                      </div>
                      <MeterBar percent={g.utilization_percent} tone="amber" />
                    </div>
                  )}
                  {g.memory_used_mb != null && g.memory_total_mb != null && (
                    <div className="mt-1.5">
                      <div className="mb-0.5 flex justify-between text-[11px] text-[#5B6676] tabular-nums">
                        <span>显存 VRAM</span>
                        <span>
                          {g.memory_used_mb} / {g.memory_total_mb} MB
                        </span>
                      </div>
                      <MeterBar percent={vramPct} tone="blue" />
                    </div>
                  )}
                </div>
              );
            })
          ) : (
            <div className="rounded-lg border border-dashed border-[#E5E9F0] px-3 py-2 text-[11px] text-[#8792A2]">
              未检测到 NVIDIA 独立显卡（支持 CPU / 内存算力调度）
            </div>
          )}
        </div>
      )}
    </div>
  );
}

export function ComputePanel({
  localStats,
  remoteStats,
  agentConfig,
  hostTasks,
  localServices,
  remoteServices,
  localShares,
  remoteShares,
  watchRules,
  tunnels,
  mcpInfo,
  mcpSkill,
  trustedPeers,
  selectedPeerId,
  busy,
  onSelectPeer,
  onRefresh,
  onUpdateAgentConfig,
  onGrantLease,
  onInstallMcpSkill,
  onEmergencyStop,
  onFetchTaskLogs,
  onKillTask,
  onDetectLocalServices,
  onUpsertLocalService,
  onDeleteLocalService,
  onStartLocalService,
  onStopLocalService,
  onFetchLocalServiceLogs,
  onStartRemoteService,
  onStopRemoteService,
  onFetchRemoteServiceLogs,
  onStartWatch,
  onStopWatch,
  onOpenTunnel,
  onCloseTunnel,
  onRotateMcpToken,
  onCopyText,
  onIdleCompleteAlert,
  onGoDevices,
}: ComputePanelProps) {
  const [mcpTab, setMcpTab] = useState<"stdio" | "http">("stdio");
  const [serviceTab, setServiceTab] = useState<"remote" | "local">("remote");
  const [detectedPresets, setDetectedPresets] = useState<ManagedServiceConfig[]>([]);
  const [detecting, setDetecting] = useState(false);
  const [showServiceForm, setShowServiceForm] = useState(false);
  const [editingServiceId, setEditingServiceId] = useState<string | undefined>(undefined);
  const [svcName, setSvcName] = useState("");
  const [svcKind, setSvcKind] = useState("comfyui");
  const [svcWorkDir, setSvcWorkDir] = useState("");
  const [svcCommand, setSvcCommand] = useState("");
  const [svcPort, setSvcPort] = useState("8188");
  const [svcHealthPath, setSvcHealthPath] = useState("/system_stats");
  const [svcNotes, setSvcNotes] = useState("");
  const [svcExclusiveGpu, setSvcExclusiveGpu] = useState(true);
  const [svcIdleMins, setSvcIdleMins] = useState("15");
  const [showSkillPreview, setShowSkillPreview] = useState(false);
  const [installingSkill, setInstallingSkill] = useState(false);
  const [openSvcLogKey, setOpenSvcLogKey] = useState<string | null>(null);
  const [svcLogData, setSvcLogData] = useState<ManagedServiceLogsResponse | null>(null);
  const [watchLocalShareId, setWatchLocalShareId] = useState("");
  const [watchLocalSubpath, setWatchLocalSubpath] = useState("");
  const [watchRemoteShareId, setWatchRemoteShareId] = useState("");
  const [watchRemoteSubpath, setWatchRemoteSubpath] = useState("");
  const [watchIgnoreDraft, setWatchIgnoreDraft] = useState(
    ".git, node_modules, target, __pycache__, .venv, dist, build",
  );
  const [customLocalPort, setCustomLocalPort] = useState("11434");
  const [customRemotePort, setCustomRemotePort] = useState("11434");
  const [customLabel, setCustomLabel] = useState("");
  const [newAllowedPort, setNewAllowedPort] = useState("");
  const [openLogTaskId, setOpenLogTaskId] = useState<string | null>(null);
  const [taskLogData, setTaskLogData] = useState<AgentTaskLogsResponse | null>(null);
  const [idleWatchEnabled, setIdleWatchEnabled] = useState(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);
  const seenHighLoadRef = useRef(false);
  const idleSinceRef = useRef<number | null>(null);

  const selectedPeer = trustedPeers.find((p) => p.device_id === selectedPeerId) ?? null;

  // Watch remote peer GPU/CPU load and fire completion alert once heavy load drops below 10% for 10s.
  useEffect(() => {
    if (!idleWatchEnabled || !remoteStats) {
      seenHighLoadRef.current = false;
      idleSinceRef.current = null;
      return;
    }
    const primaryLoad =
      remoteStats.gpus[0]?.utilization_percent ?? remoteStats.cpu_usage_percent;
    if (primaryLoad >= 20) {
      seenHighLoadRef.current = true;
      idleSinceRef.current = null;
    } else if (primaryLoad < 10 && seenHighLoadRef.current) {
      const now = Date.now();
      if (idleSinceRef.current === null) {
        idleSinceRef.current = now;
      } else if (now - idleSinceRef.current >= 10_000) {
        seenHighLoadRef.current = false;
        idleSinceRef.current = null;
        setIdleWatchEnabled(false);
        onIdleCompleteAlert(remoteStats.hostname);
      }
    } else {
      idleSinceRef.current = null;
    }
  }, [idleWatchEnabled, onIdleCompleteAlert, remoteStats]);

  // Poll live logs while a task log drawer is open.
  useEffect(() => {
    if (!openLogTaskId) return;
    let active = true;
    const pull = async () => {
      const res = await onFetchTaskLogs(openLogTaskId);
      if (active && res) setTaskLogData(res);
    };
    void pull();
    const timer = window.setInterval(() => void pull(), 1200);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [onFetchTaskLogs, openLogTaskId]);

  // Poll live logs while a managed service log drawer is open.
  useEffect(() => {
    if (!openSvcLogKey) return;
    let active = true;
    const [scope, svcId] = openSvcLogKey.split(":");
    const pull = async () => {
      const res =
        scope === "local"
          ? await onFetchLocalServiceLogs(svcId)
          : selectedPeerId
            ? await onFetchRemoteServiceLogs(selectedPeerId, svcId)
            : null;
      if (active && res) setSvcLogData(res);
    };
    void pull();
    const timer = window.setInterval(() => void pull(), 1500);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [onFetchLocalServiceLogs, onFetchRemoteServiceLogs, openSvcLogKey, selectedPeerId]);

  const handleOpenNewServiceForm = () => {
    setEditingServiceId(undefined);
    setSvcName("");
    setSvcKind("comfyui");
    setSvcWorkDir("");
    setSvcCommand("");
    setSvcPort("8188");
    setSvcHealthPath("/system_stats");
    setSvcNotes("");
    setSvcExclusiveGpu(true);
    setSvcIdleMins("15");
    setShowServiceForm(true);
  };

  const handleEditLocalService = (cfg: ManagedServiceConfig) => {
    setEditingServiceId(cfg.service_id);
    setSvcName(cfg.name);
    setSvcKind(cfg.kind || "custom");
    setSvcWorkDir(cfg.work_dir);
    setSvcCommand(cfg.command);
    setSvcPort(String(cfg.port || ""));
    setSvcHealthPath(cfg.health_path);
    setSvcNotes(cfg.notes);
    setSvcExclusiveGpu(Boolean(cfg.exclusive_gpu));
    setSvcIdleMins(String(cfg.idle_auto_stop_mins ?? 0));
    setShowServiceForm(true);
  };

  const handleSaveServiceForm = async () => {
    if (!svcName.trim() || !svcCommand.trim()) return;
    const portNum = Number.parseInt(svcPort.trim(), 10);
    const idleNum = Number.parseInt(svcIdleMins.trim(), 10);
    await onUpsertLocalService({
      service_id: editingServiceId,
      name: svcName.trim(),
      kind: svcKind,
      work_dir: svcWorkDir.trim(),
      command: svcCommand.trim(),
      port: Number.isInteger(portNum) && portNum >= 0 && portNum <= 65535 ? portNum : 0,
      health_path: svcHealthPath.trim(),
      notes: svcNotes.trim(),
      exclusive_gpu: svcExclusiveGpu,
      idle_auto_stop_mins: Number.isInteger(idleNum) && idleNum >= 0 ? Math.min(1440, idleNum) : 0,
    });
    setShowServiceForm(false);
    setEditingServiceId(undefined);
  };

  const handleRunDetectPresets = async () => {
    setDetecting(true);
    try {
      const found = await onDetectLocalServices();
      setDetectedPresets(found);
    } finally {
      setDetecting(false);
    }
  };

  const handleCopyWithFeedback = (key: string, text: string, label: string) => {
    onCopyText(text, label);
    setCopiedKey(key);
    window.setTimeout(() => setCopiedKey((prev) => (prev === key ? null : prev)), 1800);
  };

  const handleAddAllowedPort = async () => {
    if (!agentConfig) return;
    const port = Number.parseInt(newAllowedPort.trim(), 10);
    if (!Number.isInteger(port) || port < 1 || port > 65535) return;
    if (agentConfig.allowed_tunnel_ports.includes(port)) {
      setNewAllowedPort("");
      return;
    }
    await onUpdateAgentConfig({
      ...agentConfig,
      allowed_tunnel_ports: [...agentConfig.allowed_tunnel_ports, port].sort((a, b) => a - b),
    });
    setNewAllowedPort("");
  };

  const handleRemoveAllowedPort = async (port: number) => {
    if (!agentConfig) return;
    await onUpdateAgentConfig({
      ...agentConfig,
      allowed_tunnel_ports: agentConfig.allowed_tunnel_ports.filter((p) => p !== port),
    });
  };

  const runningHostTasks = hostTasks.filter((t) => t.status === "running");

  return (
    <main className="mx-auto flex w-full max-w-5xl flex-1 flex-col gap-5 overflow-y-auto px-8 py-7">
      {/* Header */}
      <div className="flex flex-wrap items-end justify-between gap-4">
        <div>
          <h2 className="text-[20px] font-semibold text-[#1B222C]">
            双机算力协同 & Agent MCP 桥接
          </h2>
          <p className="mt-1 text-[13px] text-[#5B6676]">
            让副机上的反重力 (Antigravity)、DSH、Claude Code 等 AI Agent 通过千兆 TLS 1.3 安全调度主力机算力、文件与本地服务。
          </p>
        </div>
        <div className="flex items-center gap-2">
          {trustedPeers.length > 0 && (
            <select
              value={selectedPeerId}
              onChange={(e) => onSelectPeer(e.target.value)}
              className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
            >
              {trustedPeers.map((tp) => (
                <option key={tp.device_id} value={tp.device_id}>
                  对端：{tp.display_name}
                  {tp.online ? " · 在线" : " · 离线"}
                </option>
              ))}
            </select>
          )}
          <button
            onClick={() => setIdleWatchEnabled((v) => !v)}
            disabled={!remoteStats}
            title="当对端 GPU/CPU 高负载回落至 <10% 并持续 10 秒时自动提醒（适合盯训练、渲染、编译）"
            className={`inline-flex items-center gap-1.5 rounded-md border px-3 py-1.5 text-[12px] font-medium transition disabled:opacity-50 ${
              idleWatchEnabled
                ? "border-[#0F7B5C]/30 bg-[#E9F6F1] text-[#0F7B5C]"
                : "border-[#D3DAE4] bg-white text-[#5B6676] hover:bg-[#F0F3F7]"
            }`}
          >
            {idleWatchEnabled ? <Bell className="h-3.5 w-3.5" /> : <BellOff className="h-3.5 w-3.5" />}
            {idleWatchEnabled ? "空闲提醒已盯梢" : "跑完提醒我"}
          </button>
          <button
            onClick={onRefresh}
            disabled={busy}
            className="inline-flex items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:bg-[#F0F3F7] disabled:opacity-50"
          >
            <RefreshCw className="h-3.5 w-3.5" />
            刷新
          </button>
        </div>
      </div>

      {/* 1. Dual-PC Hardware Telemetry */}
      <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
        <HardwareCard
          title={localStats?.hostname ?? "本机"}
          subtitle="本机实时算力"
          stats={localStats}
          emptyHint="正在读取本机 CPU / 内存 / GPU 状态…"
        />
        <HardwareCard
          title={remoteStats?.hostname ?? selectedPeer?.display_name ?? "未连接对端"}
          subtitle="对端算力机实时状态"
          stats={remoteStats}
          emptyHint={
            trustedPeers.length === 0
              ? "请先在「设备」页配对另一台电脑"
              : "等待对端上线或升级到新版 LinkDesk 后自动显示"
          }
        />
      </div>

      {/* 1.5. Host Managed Compute Services (No Timeout, Health Probe, Auto-Tunnel, MCP Exposed) */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <div className="flex h-10 w-10 items-center justify-center rounded-xl bg-[#EBF3FC] text-[#0067C0]">
              <Server className="h-5 w-5" />
            </div>
            <div>
              <h3 className="text-[15px] font-semibold text-[#1B222C]">
                主力机算力服务一键托管（常驻无超时 · 自动探活 · 自动隧道）
              </h3>
              <p className="mt-0.5 text-[12px] text-[#5B6676]">
                在主力机配一次 ComfyUI / Ollama / Jupyter，副机 UI 与 AI Agent（MCP）均可 0 探查一键启停并自动映射端口，随时停机释放显存。
              </p>
            </div>
          </div>

          <div className="flex items-center rounded-md border border-[#D3DAE4] bg-[#F7F8FA] p-0.5 text-[12px]">
            <button
              onClick={() => setServiceTab("remote")}
              className={`rounded px-2.5 py-1 font-medium transition ${
                serviceTab === "remote"
                  ? "bg-white text-[#0067C0] shadow-xs"
                  : "text-[#5B6676] hover:text-[#1B222C]"
              }`}
            >
              对端算力机 ({remoteServices.length})
            </button>
            <button
              onClick={() => setServiceTab("local")}
              className={`rounded px-2.5 py-1 font-medium transition ${
                serviceTab === "local"
                  ? "bg-white text-[#0067C0] shadow-xs"
                  : "text-[#5B6676] hover:text-[#1B222C]"
              }`}
            >
              本机托管配置 ({localServices.length})
            </button>
          </div>
        </div>

        {serviceTab === "remote" ? (
          <div className="mt-4">
            {trustedPeers.length === 0 ? (
              <button
                onClick={onGoDevices}
                className="rounded-md border border-dashed border-[#CBD3DE] bg-[#FAFBFD] px-3.5 py-2 text-[12px] text-[#0067C0] hover:bg-[#EBF3FC]"
              >
                请先在「设备」页配对主力机 →
              </button>
            ) : remoteServices.length === 0 ? (
              <div className="rounded-lg border border-dashed border-[#E5E9F0] bg-[#FAFBFD] p-4 text-[12px] text-[#5B6676]">
                对端（{selectedPeer?.display_name ?? "未选择"}）暂未配置托管服务。请在对端 LinkDesk 的「算力 → 本机托管配置」点击「一键扫描本机服务」添加 ComfyUI / Ollama / Jupyter。
              </div>
            ) : (
              <div className="space-y-2.5">
                {remoteServices.map((svc) => {
                  const tun = tunnels.find(
                    (t) =>
                      t.peer_id === selectedPeerId && svc.port > 0 && t.remote_port === svc.port,
                  );
                  const isActive = svc.status === "running" || svc.status === "starting";
                  const logKey = `remote:${svc.service_id}`;
                  return (
                    <div
                      key={svc.service_id}
                      className="rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] p-3.5 text-[12px]"
                    >
                      <div className="flex flex-wrap items-start justify-between gap-3">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span
                              className={`h-2 w-2 rounded-full ${
                                svc.ready
                                  ? "bg-[#0F7B5C]"
                                  : svc.status === "starting"
                                    ? "bg-[#C87D0A] animate-pulse"
                                    : svc.status === "failed"
                                      ? "bg-[#C42B1C]"
                                      : "bg-[#9AA5B4]"
                              }`}
                            />
                            <strong className="text-[13px] text-[#1B222C]">{svc.name}</strong>
                            {svc.port > 0 && (
                              <span className="rounded bg-white px-1.5 py-0.5 font-mono text-[11px] text-[#5B6676] ring-1 ring-[#E5E9F0]">
                                :{svc.port}
                              </span>
                            )}
                            <span
                              className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                                svc.ready
                                  ? "bg-[#E9F6F1] text-[#0F7B5C]"
                                  : svc.status === "starting"
                                    ? "bg-[#FEF4E5] text-[#B36B00]"
                                    : svc.status === "failed"
                                      ? "bg-[#FDECEA] text-[#C42B1C]"
                                      : "bg-[#F0F3F7] text-[#5B6676]"
                              }`}
                            >
                              {svc.ready
                                ? svc.external_running
                                  ? "运行中（外部已启动）"
                                  : "运行中 · 已就绪"
                                : svc.status === "starting"
                                  ? "启动探活中…"
                                  : svc.status === "failed"
                                    ? `启动失败 (${svc.exit_code ?? "?"})`
                                    : "未运行"}
                            </span>
                            {tun && (
                              <code className="rounded bg-[#EBF3FC] px-2 py-0.5 font-mono text-[11px] text-[#0067C0]">
                                http://127.0.0.1:{tun.local_port}
                              </code>
                            )}
                          </div>
                          {svc.notes && (
                            <p className="mt-1 text-[11px] leading-relaxed text-[#5B6676]">
                              {svc.notes}
                            </p>
                          )}
                          {svc.last_error && (
                            <p className="mt-1 text-[11px] text-[#C42B1C]">{svc.last_error}</p>
                          )}
                        </div>

                        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
                          {tun && (
                            <button
                              onClick={() =>
                                handleCopyWithFeedback(
                                  `svc-url-${svc.service_id}`,
                                  `http://127.0.0.1:${tun.local_port}`,
                                  `${svc.name} 本地地址`,
                                )
                              }
                              className="rounded border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#0067C0] hover:bg-[#EBF3FC]"
                            >
                              {copiedKey === `svc-url-${svc.service_id}` ? "已复制" : "复制地址"}
                            </button>
                          )}
                          {!isActive || !tun ? (
                            <button
                              disabled={busy || !selectedPeerId}
                              onClick={() =>
                                void onStartRemoteService(selectedPeerId, svc.service_id, true)
                              }
                              className="inline-flex items-center gap-1 rounded bg-[#0067C0] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
                            >
                              <Play className="h-3 w-3 fill-current" />
                              {isActive ? "映射隧道" : "一键启动 + 隧道"}
                            </button>
                          ) : null}
                          {isActive && !svc.external_running && (
                            <button
                              disabled={busy || !selectedPeerId}
                              onClick={() =>
                                void onStopRemoteService(selectedPeerId, svc.service_id)
                              }
                              className="inline-flex items-center gap-1 rounded bg-[#C42B1C] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#A62216] disabled:opacity-50"
                            >
                              <Square className="h-3 w-3 fill-current" />
                              停止释放显存
                            </button>
                          )}
                          <button
                            onClick={() =>
                              setOpenSvcLogKey((prev) => (prev === logKey ? null : logKey))
                            }
                            className="rounded border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
                          >
                            {openSvcLogKey === logKey ? "收起日志" : "日志"}
                          </button>
                        </div>
                      </div>

                      {openSvcLogKey === logKey && (
                        <pre className="mt-2.5 max-h-56 overflow-auto rounded-lg bg-[#161B22] p-3 font-mono text-[11px] leading-relaxed text-[#E6EDF3] whitespace-pre-wrap">
                          {svcLogData?.service.service_id === svc.service_id
                            ? svcLogData.output || "(暂无日志输出)"
                            : "正在读取对端服务日志…"}
                        </pre>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        ) : (
          <div className="mt-4 space-y-3">
            <div className="flex flex-wrap items-center gap-2">
              <button
                disabled={busy || detecting}
                onClick={() => void handleRunDetectPresets()}
                className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-3 py-1.5 text-[12px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
              >
                <Search className="h-3.5 w-3.5" />
                {detecting ? "正在扫描本机…" : "一键扫描本机服务（ComfyUI / Ollama / Jupyter）"}
              </button>
              <button
                disabled={busy}
                onClick={handleOpenNewServiceForm}
                className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
              >
                <Plus className="h-3.5 w-3.5" />
                手动添加服务
              </button>
            </div>

            {detectedPresets.length > 0 && (
              <div className="rounded-lg border border-[#0067C0]/25 bg-[#EBF3FC]/55 p-3">
                <div className="mb-2 flex items-center justify-between text-[12px]">
                  <span className="font-semibold text-[#005BA9]">
                    发现 {detectedPresets.length} 个本机可托管算力服务：
                  </span>
                  <button
                    onClick={() => setDetectedPresets([])}
                    className="text-[11px] text-[#5B6676] hover:text-[#1B222C]"
                  >
                    关闭提示
                  </button>
                </div>
                <div className="space-y-2">
                  {detectedPresets.map((p) => {
                    const already = localServices.some(
                      (s) => s.config.name.toLowerCase() === p.name.toLowerCase(),
                    );
                    return (
                      <div
                        key={p.service_id}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-md bg-white px-3 py-2 text-[12px] ring-1 ring-[#D3DAE4]"
                      >
                        <div className="min-w-0 flex-1">
                          <div className="flex items-center gap-2">
                            <strong className="text-[#1B222C]">{p.name}</strong>
                            <span className="font-mono text-[11px] text-[#5B6676]">
                              :{p.port} ({p.health_path || "TCP"})
                            </span>
                          </div>
                          <p className="mt-0.5 truncate text-[11px] text-[#5B6676]">{p.notes}</p>
                        </div>
                        <button
                          disabled={busy || already}
                          onClick={() =>
                            void onUpsertLocalService({
                              name: p.name,
                              kind: p.kind,
                              work_dir: p.work_dir,
                              command: p.command,
                              port: p.port,
                              health_path: p.health_path,
                              notes: p.notes,
                              exclusive_gpu: Boolean(p.exclusive_gpu),
                              idle_auto_stop_mins: p.idle_auto_stop_mins ?? 0,
                            })
                          }
                          className="rounded bg-[#0F7B5C] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#0B6349] disabled:opacity-50"
                        >
                          {already ? "已添加" : "一键加入托管"}
                        </button>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}

            {showServiceForm && (
              <div className="rounded-lg border border-[#D3DAE4] bg-[#FAFBFD] p-3.5 text-[12px]">
                <div className="mb-2.5 flex items-center justify-between">
                  <strong className="text-[#1B222C]">
                    {editingServiceId ? "编辑本机托管服务" : "新增本机托管服务"}
                  </strong>
                  <button
                    onClick={() => setShowServiceForm(false)}
                    className="text-[#8792A2] hover:text-[#1B222C]"
                  >
                    <X className="h-4 w-4" />
                  </button>
                </div>
                <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                  <input
                    value={svcName}
                    onChange={(e) => setSvcName(e.target.value)}
                    placeholder="服务名（如 ComfyUI）"
                    className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 focus:border-[#0067C0] focus:outline-none"
                  />
                  <input
                    type="number"
                    min={0}
                    max={65535}
                    value={svcPort}
                    onChange={(e) => setSvcPort(e.target.value)}
                    placeholder="端口（如 8188）"
                    className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono focus:border-[#0067C0] focus:outline-none"
                  />
                  <input
                    value={svcHealthPath}
                    onChange={(e) => setSvcHealthPath(e.target.value)}
                    placeholder="探活路径（如 /system_stats）"
                    className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono focus:border-[#0067C0] focus:outline-none"
                  />
                </div>
                <div className="mt-2.5 space-y-2">
                  <input
                    value={svcWorkDir}
                    onChange={(e) => setSvcWorkDir(e.target.value)}
                    placeholder="工作目录（可选，如 E:\Comfy-Desktop\ComfyUI-Installs\ComfyUI\ComfyUI）"
                    className="w-full rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[11px] focus:border-[#0067C0] focus:outline-none"
                  />
                  <input
                    value={svcCommand}
                    onChange={(e) => setSvcCommand(e.target.value)}
                    placeholder="启动命令（PowerShell，已自动注入 UTF-8 环境）"
                    className="w-full rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[11px] focus:border-[#0067C0] focus:outline-none"
                  />
                  <input
                    value={svcNotes}
                    onChange={(e) => setSvcNotes(e.target.value)}
                    placeholder="给 AI Agent 看的说明（如已装模型列表、采样参数提示）"
                    className="w-full rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[11px] focus:border-[#0067C0] focus:outline-none"
                  />
                  <div className="flex flex-wrap items-center justify-between gap-3 rounded-md border border-[#E5E9F0] bg-white px-3 py-2">
                    <label className="flex cursor-pointer items-center gap-2 text-[11.5px] font-medium text-[#1B222C]">
                      <input
                        type="checkbox"
                        checked={svcExclusiveGpu}
                        onChange={(e) => setSvcExclusiveGpu(e.target.checked)}
                        className="h-3.5 w-3.5 accent-[#0067C0]"
                      />
                      独占 GPU（启动前自动停掉其他独占 GPU 服务防爆显存）
                    </label>
                    <label className="flex items-center gap-1.5 text-[11.5px] text-[#5B6676]">
                      <span>空闲自动释放显存(分)</span>
                      <input
                        type="number"
                        min={0}
                        max={1440}
                        value={svcIdleMins}
                        onChange={(e) => setSvcIdleMins(e.target.value)}
                        className="w-16 rounded border border-[#D3DAE4] bg-[#FAFBFD] px-2 py-0.5 font-mono text-[11px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
                      />
                      <span className="text-[10.5px] text-[#8792A2]">(0=不自动停)</span>
                    </label>
                  </div>
                </div>
                <div className="mt-3 flex justify-end gap-2">
                  <button
                    onClick={() => setShowServiceForm(false)}
                    className="rounded-md border border-[#D3DAE4] bg-white px-3 py-1 text-[12px] text-[#5B6676] hover:bg-[#F0F3F7]"
                  >
                    取消
                  </button>
                  <button
                    disabled={busy || !svcName.trim() || !svcCommand.trim()}
                    onClick={() => void handleSaveServiceForm()}
                    className="rounded-md bg-[#0067C0] px-3.5 py-1 text-[12px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
                  >
                    保存服务
                  </button>
                </div>
              </div>
            )}

            {localServices.length === 0 ? (
              <p className="rounded-lg border border-dashed border-[#E5E9F0] py-4 text-center text-[12px] text-[#8792A2]">
                本机尚未配置托管服务，可点击上方「一键扫描本机服务」自动识别 ComfyUI / Ollama / Jupyter
              </p>
            ) : (
              <div className="space-y-2">
                {localServices.map(({ config, runtime }) => {
                  const isActive = runtime.status === "running" || runtime.status === "starting";
                  const logKey = `local:${config.service_id}`;
                  return (
                    <div
                      key={config.service_id}
                      className="rounded-lg border border-[#E5E9F0] bg-white p-3 text-[12px]"
                    >
                      <div className="flex flex-wrap items-start justify-between gap-2">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span
                              className={`h-2 w-2 rounded-full ${
                                runtime.ready
                                  ? "bg-[#0F7B5C]"
                                  : runtime.status === "starting"
                                    ? "bg-[#C87D0A] animate-pulse"
                                    : runtime.status === "failed"
                                      ? "bg-[#C42B1C]"
                                      : "bg-[#9AA5B4]"
                              }`}
                            />
                            <strong className="text-[#1B222C]">{config.name}</strong>
                            {config.port > 0 && (
                              <span className="font-mono text-[11px] text-[#5B6676]">
                                :{config.port}
                              </span>
                            )}
                            <span className="text-[11px] text-[#8792A2]">
                              {runtime.ready
                                ? runtime.external_running
                                  ? "运行中（外部）"
                                  : `运行中${runtime.pid ? ` · PID ${runtime.pid}` : ""}`
                                : runtime.status === "starting"
                                  ? "启动中…"
                                  : runtime.status === "failed"
                                    ? "异常退出"
                                    : "已停止"}
                            </span>
                            {config.exclusive_gpu && (
                              <span className="rounded-full bg-[#F3E8FF] px-2 py-0.5 text-[10px] font-medium text-[#6B21A8]">
                                独占 GPU
                              </span>
                            )}
                            {(config.idle_auto_stop_mins ?? 0) > 0 && (
                              <span className="rounded-full bg-[#EBF3FC] px-2 py-0.5 text-[10px] font-medium text-[#005BA9]">
                                空闲 {config.idle_auto_stop_mins}m 自动释放
                                {isActive && !runtime.external_running && (runtime.idle_seconds ?? 0) > 0
                                  ? ` (已空闲 ${Math.floor((runtime.idle_seconds ?? 0) / 60)}m)`
                                  : ""}
                              </span>
                            )}
                          </div>
                          {config.notes && (
                            <p className="mt-1 text-[11px] text-[#5B6676]">{config.notes}</p>
                          )}
                          <code className="mt-1 block truncate font-mono text-[10px] text-[#8792A2]">
                            {config.command}
                          </code>
                        </div>

                        <div className="flex shrink-0 items-center gap-1.5">
                          {!isActive ? (
                            <button
                              disabled={busy}
                              onClick={() => void onStartLocalService(config.service_id)}
                              className="inline-flex items-center gap-1 rounded bg-[#0F7B5C] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#0B6349] disabled:opacity-50"
                            >
                              <Play className="h-3 w-3 fill-current" />
                              启动
                            </button>
                          ) : !runtime.external_running ? (
                            <button
                              disabled={busy}
                              onClick={() => void onStopLocalService(config.service_id)}
                              className="inline-flex items-center gap-1 rounded bg-[#C42B1C] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#A62216] disabled:opacity-50"
                            >
                              <Square className="h-3 w-3 fill-current" />
                              停止
                            </button>
                          ) : null}
                          <button
                            onClick={() =>
                              setOpenSvcLogKey((prev) => (prev === logKey ? null : logKey))
                            }
                            className="rounded border border-[#D3DAE4] bg-white px-2 py-1 text-[11px] text-[#1B222C] hover:bg-[#F0F3F7]"
                          >
                            {openSvcLogKey === logKey ? "收起日志" : "日志"}
                          </button>
                          <button
                            onClick={() => handleEditLocalService(config)}
                            title="编辑服务"
                            className="rounded border border-[#D3DAE4] bg-white p-1 text-[#5B6676] hover:bg-[#F0F3F7] hover:text-[#1B222C]"
                          >
                            <Pencil className="h-3.5 w-3.5" />
                          </button>
                          <button
                            disabled={busy}
                            onClick={() => void onDeleteLocalService(config.service_id)}
                            title="删除服务"
                            className="rounded border border-[#D3DAE4] bg-white p-1 text-[#C42B1C] hover:bg-[#FDECEA]"
                          >
                            <Trash2 className="h-3.5 w-3.5" />
                          </button>
                        </div>
                      </div>

                      {openSvcLogKey === logKey && (
                        <pre className="mt-2.5 max-h-56 overflow-auto rounded-lg bg-[#161B22] p-3 font-mono text-[11px] leading-relaxed text-[#E6EDF3] whitespace-pre-wrap">
                          {svcLogData?.service.service_id === config.service_id
                            ? svcLogData.output || "(暂无日志输出)"
                            : "正在读取日志…"}
                        </pre>
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        )}
      </section>

      {/* 2. Host Security Policy & Live Audit Glass Box */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-center gap-3">
            <div
              className={`flex h-10 w-10 items-center justify-center rounded-xl ${
                agentConfig?.enabled
                  ? "bg-[#E9F6F1] text-[#0F7B5C]"
                  : "bg-[#F0F3F7] text-[#5B6676]"
              }`}
            >
              {agentConfig?.enabled ? (
                <ShieldCheck className="h-5 w-5" />
              ) : (
                <ShieldAlert className="h-5 w-5" />
              )}
            </div>
            <div>
              <h3 className="text-[15px] font-semibold text-[#1B222C]">
                主力机 Agent 协作授权（本机作为算力执行方）
              </h3>
              <p className="mt-0.5 text-[12px] text-[#5B6676]">
                默认关闭。开启后，仅已配对设备可在你的白名单共享目录内协作；所有命令全程透明可见，随时一键急停。
              </p>
            </div>
          </div>

          <div className="flex items-center gap-2.5">
            {(agentConfig?.enabled || runningHostTasks.length > 0) && (
              <button
                onClick={() => void onEmergencyStop()}
                disabled={busy}
                className="inline-flex items-center gap-1.5 rounded-md bg-[#C42B1C] px-3.5 py-1.5 text-[12px] font-semibold text-white shadow-xs transition hover:bg-[#A62216] disabled:opacity-50"
              >
                <OctagonAlert className="h-3.5 w-3.5" />
                一键急停 ({runningHostTasks.length})
              </button>
            )}
            {agentConfig && (
              <button
                onClick={() =>
                  void onUpdateAgentConfig({ ...agentConfig, enabled: !agentConfig.enabled })
                }
                disabled={busy}
                className={`rounded-md px-4 py-1.5 text-[12px] font-medium transition disabled:opacity-50 ${
                  agentConfig.enabled
                    ? "border border-[#D3DAE4] bg-white text-[#1B222C] hover:bg-[#F0F3F7]"
                    : "bg-[#0067C0] text-white shadow-xs hover:bg-[#005BA9]"
                }`}
              >
                {agentConfig.enabled ? "暂停协作授权" : "开启本机 Agent 协作"}
              </button>
            )}
          </div>
        </div>

        {agentConfig && (
          <div className="mt-4 space-y-3">
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
              <label className="flex cursor-pointer items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2.5 text-[12px]">
                <span className="font-medium text-[#1B222C]">允许受控命令执行</span>
                <input
                  type="checkbox"
                  checked={agentConfig.allow_commands}
                  onChange={(e) =>
                    void onUpdateAgentConfig({
                      ...agentConfig,
                      allow_commands: e.target.checked,
                    })
                  }
                  className="h-4 w-4 accent-[#0067C0]"
                />
              </label>
              <label className="flex cursor-pointer items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2.5 text-[12px]">
                <span className="font-medium text-[#1B222C]">允许白名单文件写入</span>
                <input
                  type="checkbox"
                  checked={agentConfig.allow_file_write}
                  onChange={(e) =>
                    void onUpdateAgentConfig({
                      ...agentConfig,
                      allow_file_write: e.target.checked,
                    })
                  }
                  className="h-4 w-4 accent-[#0067C0]"
                />
              </label>
              <label className="flex cursor-pointer items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2.5 text-[12px]">
                <span className="font-medium text-[#1B222C]">允许加密端口隧道</span>
                <input
                  type="checkbox"
                  checked={agentConfig.allow_port_tunnels}
                  onChange={(e) =>
                    void onUpdateAgentConfig({
                      ...agentConfig,
                      allow_port_tunnels: e.target.checked,
                    })
                  }
                  className="h-4 w-4 accent-[#0067C0]"
                />
              </label>
              <label
                title="独立高权限开关：勾选后允许已配对对端 Agent 对本机截屏并发送鼠标/键盘 GUI 操作（全程记录在审计流，急停自动关闭）"
                className={`flex cursor-pointer items-center justify-between rounded-lg border px-3 py-2.5 text-[12px] ${
                  agentConfig.allow_gui_control
                    ? "border-[#D97706]/45 bg-[#FEF4E5]"
                    : "border-[#E5E9F0] bg-[#FAFBFD]"
                }`}
              >
                <span className="flex items-center gap-1.5 font-medium text-[#1B222C]">
                  <Eye className="h-3.5 w-3.5 text-[#B45309]" />
                  GUI 视觉与键鼠（高权限）
                </span>
                <input
                  type="checkbox"
                  checked={Boolean(agentConfig.allow_gui_control)}
                  onChange={(e) =>
                    void onUpdateAgentConfig({
                      ...agentConfig,
                      allow_gui_control: e.target.checked,
                    })
                  }
                  className="h-4 w-4 accent-[#B45309]"
                />
              </label>
            </div>

            {/* Smart Scheduler Controls: Queue + High-Risk Approval + Scoped Temporary Lease */}
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
              <div className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2.5 text-[12px]">
                <label className="flex cursor-pointer items-center gap-2 font-medium text-[#1B222C]">
                  <input
                    type="checkbox"
                    checked={agentConfig.queue_excess_tasks ?? true}
                    onChange={(e) =>
                      void onUpdateAgentConfig({
                        ...agentConfig,
                        queue_excess_tasks: e.target.checked,
                      })
                    }
                    className="h-4 w-4 accent-[#0067C0]"
                  />
                  超并发自动排队（FIFO 算力队列）
                </label>
                <div className="flex items-center gap-1.5 text-[11px] text-[#5B6676]">
                  <span>并发上限</span>
                  <select
                    value={agentConfig.max_concurrent_tasks}
                    onChange={(e) =>
                      void onUpdateAgentConfig({
                        ...agentConfig,
                        max_concurrent_tasks: Number(e.target.value),
                      })
                    }
                    className="rounded border border-[#D3DAE4] bg-white px-1.5 py-0.5 font-mono text-[11px] text-[#1B222C]"
                  >
                    <option value={1}>1 (GPU 串行)</option>
                    <option value={2}>2</option>
                    <option value={3}>3</option>
                    <option value={4}>4</option>
                  </select>
                </div>
              </div>

              <label
                title="开启后，若对端 Agent 下发删除、关机、注册表、强杀进程等高危命令，将弹出主机审批确认（超时自动拒绝）"
                className="flex cursor-pointer items-center justify-between rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] px-3 py-2.5 text-[12px]"
              >
                <span className="font-medium text-[#1B222C]">
                  高危命令需主机审批（超时默认拒绝）
                </span>
                <input
                  type="checkbox"
                  checked={agentConfig.require_approval_for_high_risk ?? true}
                  onChange={(e) =>
                    void onUpdateAgentConfig({
                      ...agentConfig,
                      require_approval_for_high_risk: e.target.checked,
                    })
                  }
                  className="h-4 w-4 accent-[#0067C0]"
                />
              </label>
            </div>

            {/* Scoped Temporary Lease Bar */}
            {(() => {
              const leaseExp = agentConfig.lease_expires_at
                ? new Date(agentConfig.lease_expires_at).getTime()
                : 0;
              const remainMins = leaseExp > Date.now() ? Math.ceil((leaseExp - Date.now()) / 60000) : 0;
              return (
                <div
                  className={`flex flex-wrap items-center justify-between gap-2 rounded-lg border px-3 py-2.5 text-[12px] ${
                    remainMins > 0
                      ? "border-[#0F7B5C]/35 bg-[#E9F6F1]/70"
                      : "border-[#E5E9F0] bg-[#FAFBFD]"
                  }`}
                >
                  <div className="flex items-center gap-2">
                    <Clock className={`h-4 w-4 ${remainMins > 0 ? "text-[#0F7B5C]" : "text-[#5B6676]"}`} />
                    <div>
                      <span className="font-medium text-[#1B222C]">
                        {remainMins > 0
                          ? `限时通行证生效中 · 剩余约 ${remainMins} 分钟${agentConfig.lease_includes_gui ? "（含 GUI 操控，到期自动关闭）" : "（高危命令免审）"}`
                          : "限时临时授权（到期自动收回，免去反复弹窗或忘记关高权限）"}
                      </span>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-1.5">
                    {remainMins > 0 ? (
                      <button
                        disabled={busy}
                        onClick={() => void onGrantLease(0, false)}
                        className="rounded-md bg-[#C42B1C] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#A62216]"
                      >
                        立即收回授权
                      </button>
                    ) : (
                      <>
                        <button
                          disabled={busy}
                          onClick={() => void onGrantLease(15, false)}
                          className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
                        >
                          放行 15m
                        </button>
                        <button
                          disabled={busy}
                          onClick={() => void onGrantLease(30, false)}
                          className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
                        >
                          放行 30m
                        </button>
                        <button
                          disabled={busy}
                          onClick={() => void onGrantLease(30, true)}
                          className="rounded-md border border-[#D97706]/40 bg-[#FEF4E5] px-2.5 py-1 text-[11px] font-medium text-[#9A5B00] hover:bg-[#FDE8C8]"
                        >
                          放行 30m（含 GUI）
                        </button>
                      </>
                    )}
                  </div>
                </div>
              );
            })()}

            {/* Allowed Tunnel Ports Whitelist */}
            <div className="rounded-lg border border-[#E5E9F0] bg-[#FAFBFD] p-3">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="text-[11px] font-medium text-[#5B6676]">
                  允许对端映射的本机服务端口白名单（严禁转发 LinkDesk 自身 IPC 端口）
                </span>
                <label className="flex cursor-pointer items-center gap-1.5 text-[11px] text-[#5B6676]">
                  <input
                    type="checkbox"
                    checked={agentConfig.allow_any_localhost_port}
                    onChange={(e) =>
                      void onUpdateAgentConfig({
                        ...agentConfig,
                        allow_any_localhost_port: e.target.checked,
                      })
                    }
                    className="h-3.5 w-3.5 accent-[#0067C0]"
                  />
                  放行任意本地端口（除 LinkDesk 自身）
                </label>
              </div>
              <div className="mt-2 flex flex-wrap items-center gap-1.5">
                {agentConfig.allowed_tunnel_ports.map((p) => (
                  <span
                    key={p}
                    className="inline-flex items-center gap-1 rounded-full bg-white px-2.5 py-0.5 font-mono text-[11px] text-[#1B222C] ring-1 ring-[#D3DAE4]"
                  >
                    {p}
                    <button
                      onClick={() => void handleRemoveAllowedPort(p)}
                      className="text-[#8792A2] hover:text-[#C42B1C]"
                      title="移除端口"
                    >
                      <X className="h-3 w-3" />
                    </button>
                  </span>
                ))}
                <div className="inline-flex items-center gap-1">
                  <input
                    type="number"
                    min={1}
                    max={65535}
                    placeholder="添加端口"
                    value={newAllowedPort}
                    onChange={(e) => setNewAllowedPort(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") void handleAddAllowedPort();
                    }}
                    className="w-24 rounded-md border border-[#D3DAE4] bg-white px-2 py-0.5 font-mono text-[11px] focus:border-[#0067C0] focus:outline-none"
                  />
                  <button
                    onClick={() => void handleAddAllowedPort()}
                    className="inline-flex items-center rounded-md border border-[#D3DAE4] bg-white px-1.5 py-0.5 text-[11px] text-[#0067C0] hover:bg-[#EBF3FC]"
                  >
                    <Plus className="h-3 w-3" />
                  </button>
                </div>
              </div>
            </div>

            {/* Transparent Audit Stream of Host Tasks */}
            <div>
              <div className="mb-1.5 flex items-center justify-between">
                <span className="flex items-center gap-1.5 text-[12px] font-semibold text-[#1B222C]">
                  <Terminal className="h-3.5 w-3.5 text-[#0067C0]" />
                  本机远程任务审计流 ({hostTasks.length})
                </span>
              </div>
              {hostTasks.length === 0 ? (
                <p className="rounded-lg border border-dashed border-[#E5E9F0] py-4 text-center text-[12px] text-[#8792A2]">
                  暂无来自对端 Agent 的命令执行记录
                </p>
              ) : (
                <div className="divide-y divide-[#F0F2F6] rounded-lg border border-[#E5E9F0] bg-white">
                  {hostTasks.slice(0, 8).map((t) => (
                    <div key={t.task_id} className="p-3 text-[12px]">
                      <div className="flex flex-wrap items-center justify-between gap-2">
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center gap-2">
                            <span
                              className={`rounded-full px-2 py-0.5 text-[10px] font-medium ${
                                t.status === "running"
                                  ? "bg-[#EBF3FC] text-[#0067C0]"
                                  : t.status === "queued"
                                    ? "bg-[#FEF4E5] text-[#9A5B00]"
                                    : t.status === "completed"
                                      ? "bg-[#E9F6F1] text-[#0F7B5C]"
                                      : "bg-[#FDECEA] text-[#C42B1C]"
                              }`}
                            >
                              {t.status === "running"
                                ? "执行中"
                                : t.status === "queued"
                                  ? "排队中"
                                  : t.status === "completed"
                                    ? "已完成"
                                    : t.status === "cancelled"
                                      ? "已中止"
                                      : t.status === "timed_out"
                                        ? "已超时"
                                        : `失败 (${t.exit_code ?? "?"})`}
                            </span>
                            <span className="font-medium text-[#1B222C]">{t.requester_name}</span>
                            <span className="text-[#8792A2]">
                              [{t.share_label}
                              {t.rel_cwd ? `/${t.rel_cwd}` : ""}]
                            </span>
                          </div>
                          <code className="mt-1 block truncate font-mono text-[11px] text-[#323C4B]">
                            {t.command}
                          </code>
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          <button
                            onClick={() =>
                              setOpenLogTaskId((prev) => (prev === t.task_id ? null : t.task_id))
                            }
                            className="rounded border border-[#D3DAE4] bg-white px-2 py-1 text-[11px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
                          >
                            {openLogTaskId === t.task_id ? "收起日志" : "查看日志"}
                          </button>
                          {(t.status === "running" || t.status === "queued") && (
                            <button
                              onClick={() => void onKillTask(t.task_id)}
                              className="inline-flex items-center gap-1 rounded bg-[#C42B1C] px-2 py-1 text-[11px] font-medium text-white hover:bg-[#A62216]"
                            >
                              <Square className="h-3 w-3 fill-current" />
                              {t.status === "queued" ? "取消排队" : "中止"}
                            </button>
                          )}
                        </div>
                      </div>
                      {openLogTaskId === t.task_id && (
                        <pre className="mt-2 max-h-56 overflow-auto rounded-lg bg-[#161B22] p-3 font-mono text-[11px] leading-relaxed text-[#E6EDF3] whitespace-pre-wrap">
                          {taskLogData?.task.task_id === t.task_id
                            ? taskLogData.output || "(暂无输出)"
                            : "正在读取日志…"}
                        </pre>
                      )}
                    </div>
                  ))}
                </div>
              )}
            </div>
          </div>
        )}
      </section>

      {/* 2.5. Real-Time Workspace Watch Mode (Auto-Sync on Save) */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#E9F6F1] text-[#0F7B5C]">
              <FolderSync className="h-5 w-5" />
            </div>
            <div>
              <h3 className="text-[14px] font-semibold text-[#1B222C]">
                工作区实时监听同步（Watch Mode）
              </h3>
              <p className="text-[12px] text-[#5B6676]">
                本机写代码按 Ctrl+S 后自动防抖增量推送到主力机，自动跳过 .git / node_modules / target / __pycache__。
              </p>
            </div>
          </div>
        </div>

        {trustedPeers.length === 0 || localShares.length === 0 || remoteShares.length === 0 ? (
          <p className="mt-3 rounded-lg border border-dashed border-[#E5E9F0] bg-[#FAFBFD] px-3.5 py-2.5 text-[12px] text-[#8792A2]">
            需要两端均已配对并各自至少添加一个共享目录后即可开启实时监听同步。
          </p>
        ) : (
          <>
            <div className="mt-3.5 grid grid-cols-1 gap-2 sm:grid-cols-2 lg:grid-cols-4 text-[12px]">
              <select
                value={watchLocalShareId || localShares[0]?.share_id || ""}
                onChange={(e) => setWatchLocalShareId(e.target.value)}
                className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 focus:border-[#0067C0] focus:outline-none"
              >
                {localShares.map((s) => (
                  <option key={s.share_id} value={s.share_id}>
                    本机：{s.label}
                  </option>
                ))}
              </select>
              <input
                value={watchLocalSubpath}
                onChange={(e) => setWatchLocalSubpath(e.target.value)}
                placeholder="本机子目录（可选）"
                className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[11px] focus:border-[#0067C0] focus:outline-none"
              />
              <select
                value={watchRemoteShareId || remoteShares[0]?.share_id || ""}
                onChange={(e) => setWatchRemoteShareId(e.target.value)}
                className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 focus:border-[#0067C0] focus:outline-none"
              >
                {remoteShares.map((s) => (
                  <option key={s.share_id} value={s.share_id}>
                    对端：{s.label}
                  </option>
                ))}
              </select>
              <input
                value={watchRemoteSubpath}
                onChange={(e) => setWatchRemoteSubpath(e.target.value)}
                placeholder="对端子目录（可选）"
                className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[11px] focus:border-[#0067C0] focus:outline-none"
              />
            </div>

            <div className="mt-2 flex flex-wrap items-center gap-2 text-[12px]">
              <input
                value={watchIgnoreDraft}
                onChange={(e) => setWatchIgnoreDraft(e.target.value)}
                placeholder="忽略目录/后缀（逗号分隔）"
                className="min-w-[240px] flex-1 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[11px] focus:border-[#0067C0] focus:outline-none"
              />
              <button
                disabled={busy || !selectedPeerId}
                onClick={() => {
                  const lId = watchLocalShareId || localShares[0]?.share_id;
                  const rId = watchRemoteShareId || remoteShares[0]?.share_id;
                  if (!lId || !rId || !selectedPeerId) return;
                  const ignores = watchIgnoreDraft
                    .split(",")
                    .map((s) => s.trim())
                    .filter(Boolean);
                  void onStartWatch({
                    peer_id: selectedPeerId,
                    local_share_id: lId,
                    local_rel_path: watchLocalSubpath.trim(),
                    remote_share_id: rId,
                    remote_rel_path: watchRemoteSubpath.trim(),
                    ignore_patterns: ignores,
                    debounce_ms: 800,
                    sync_on_start: true,
                  });
                }}
                className="inline-flex items-center gap-1 rounded-md bg-[#0F7B5C] px-3.5 py-1.5 text-[12px] font-medium text-white hover:bg-[#0B6349] disabled:opacity-50"
              >
                <Play className="h-3 w-3 fill-current" />
                开启实时监听
              </button>
            </div>

            {watchRules.length > 0 && (
              <div className="mt-3 divide-y divide-[#F0F2F6] rounded-lg border border-[#E5E9F0] bg-[#FAFBFD]">
                {watchRules.map((w) => (
                  <div
                    key={w.watch_id}
                    className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-[12px]"
                  >
                    <div className="min-w-0 flex-1">
                      <div className="flex flex-wrap items-center gap-2">
                        <span
                          className={`h-2 w-2 rounded-full ${
                            w.status === "error"
                              ? "bg-[#C42B1C]"
                              : w.status === "syncing"
                                ? "bg-[#0067C0] animate-pulse"
                                : "bg-[#0F7B5C]"
                          }`}
                        />
                        <strong className="text-[#1B222C]">
                          {w.local_share_label}
                          {w.local_rel_path ? `/${w.local_rel_path}` : ""}
                        </strong>
                        <span className="text-[#8792A2]">→</span>
                        <span className="text-[#323C4B]">
                          {w.peer_name}
                          {w.remote_rel_path ? `/${w.remote_rel_path}` : ""}
                        </span>
                        <span className="rounded-full bg-[#E9F6F1] px-2 py-0.5 text-[10px] font-medium text-[#0F7B5C] tabular-nums">
                          监听 {w.watched_file_count} 文件 · 已自动同步 {w.synced_files_total} 次
                        </span>
                      </div>
                      {w.last_synced_file && (
                        <p className="mt-0.5 truncate font-mono text-[10px] text-[#5B6676]">
                          最近推送：{w.last_synced_file}
                        </p>
                      )}
                      {w.last_error && (
                        <p className="mt-0.5 text-[10px] text-[#C42B1C]">{w.last_error}</p>
                      )}
                    </div>
                    <button
                      onClick={() => void onStopWatch(w.watch_id)}
                      className="inline-flex items-center gap-1 rounded border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#C42B1C] hover:bg-[#FDECEA]"
                    >
                      <Square className="h-3 w-3 fill-current" />
                      停止
                    </button>
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </section>

      {/* 3. Encrypted TLS 1.3 Localhost Port Tunnels */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#EBF3FC] text-[#0067C0]">
              <Link2 className="h-5 w-5" />
            </div>
            <div>
              <h3 className="text-[14px] font-semibold text-[#1B222C]">
                TLS 1.3 加密端口隧道（本机 localhost 直连对端算力服务）
              </h3>
              <p className="text-[12px] text-[#5B6676]">
                无需暴露局域网或改防火墙，把主力机的 Ollama、ComfyUI、Jupyter、DevServer 安全映射到本机 127.0.0.1。
              </p>
            </div>
          </div>
        </div>

        {trustedPeers.length === 0 ? (
          <button
            onClick={onGoDevices}
            className="mt-3 rounded-md border border-dashed border-[#CBD3DE] bg-[#FAFBFD] px-3.5 py-2 text-[12px] text-[#0067C0] hover:bg-[#EBF3FC]"
          >
            请先配对对端电脑后开启端口隧道 →
          </button>
        ) : (
          <>
            <div className="mt-3.5 flex flex-wrap items-center gap-2">
              {TUNNEL_PRESETS.map((preset) => {
                const exists = tunnels.some((t) => t.local_port === preset.port);
                return (
                  <button
                    key={preset.port}
                    disabled={busy || exists || !selectedPeerId}
                    onClick={() =>
                      void onOpenTunnel(selectedPeerId, preset.port, preset.port, preset.label)
                    }
                    className={`inline-flex items-center gap-1 rounded-full px-3 py-1 text-[11px] font-medium transition ${
                      exists
                        ? "bg-[#E9F6F1] text-[#0F7B5C] ring-1 ring-[#0F7B5C]/25"
                        : "border border-[#D3DAE4] bg-white text-[#1B222C] hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0]"
                    }`}
                  >
                    <Play className="h-2.5 w-2.5 fill-current" />
                    {preset.label} ({preset.port})
                  </button>
                );
              })}
            </div>

            <div className="mt-3 flex flex-wrap items-center gap-2 text-[12px]">
              <input
                type="number"
                min={1}
                max={65535}
                value={customLocalPort}
                onChange={(e) => setCustomLocalPort(e.target.value)}
                placeholder="本地端口"
                className="w-28 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[12px] focus:border-[#0067C0] focus:outline-none"
              />
              <span className="text-[#8792A2]">→ 对端端口</span>
              <input
                type="number"
                min={1}
                max={65535}
                value={customRemotePort}
                onChange={(e) => setCustomRemotePort(e.target.value)}
                placeholder="对端端口"
                className="w-28 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 font-mono text-[12px] focus:border-[#0067C0] focus:outline-none"
              />
              <input
                type="text"
                value={customLabel}
                onChange={(e) => setCustomLabel(e.target.value)}
                placeholder="备注名（可选）"
                className="w-36 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[12px] focus:border-[#0067C0] focus:outline-none"
              />
              <button
                disabled={busy || !selectedPeerId}
                onClick={() => {
                  const lp = Number.parseInt(customLocalPort, 10);
                  const rp = Number.parseInt(customRemotePort, 10);
                  if (lp > 0 && rp > 0) {
                    void onOpenTunnel(selectedPeerId, lp, rp, customLabel.trim() || undefined);
                  }
                }}
                className="inline-flex items-center gap-1 rounded-md bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
              >
                <Plus className="h-3.5 w-3.5" />
                建立隧道
              </button>
            </div>

            {tunnels.length > 0 && (
              <div className="mt-3.5 divide-y divide-[#F0F2F6] rounded-lg border border-[#E5E9F0] bg-[#FAFBFD]">
                {tunnels.map((t) => (
                  <div
                    key={t.tunnel_id}
                    className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2.5 text-[12px]"
                  >
                    <div className="flex flex-wrap items-center gap-2">
                      <Activity className="h-3.5 w-3.5 text-[#0F7B5C]" />
                      <strong className="text-[#1B222C]">{t.label}</strong>
                      <code className="rounded bg-white px-2 py-0.5 font-mono text-[11px] text-[#0067C0] ring-1 ring-[#E5E9F0]">
                        http://127.0.0.1:{t.local_port}
                      </code>
                      <span className="text-[11px] text-[#5B6676]">
                        → {t.peer_name}:{t.remote_port}
                      </span>
                    </div>
                    <div className="flex items-center gap-3 text-[11px] text-[#5B6676] tabular-nums">
                      <span>
                        连接 {t.active_connections} · ↑{formatSize(t.bytes_tx)} / ↓
                        {formatSize(t.bytes_rx)}
                      </span>
                      <button
                        onClick={() =>
                          handleCopyWithFeedback(
                            `tun-${t.tunnel_id}`,
                            `http://127.0.0.1:${t.local_port}`,
                            "隧道地址",
                          )
                        }
                        className="text-[#0067C0] hover:underline"
                      >
                        {copiedKey === `tun-${t.tunnel_id}` ? "已复制" : "复制地址"}
                      </button>
                      <button
                        onClick={() => void onCloseTunnel(t.tunnel_id)}
                        className="inline-flex items-center gap-0.5 text-[#C42B1C] hover:underline"
                      >
                        <Trash2 className="h-3 w-3" />
                        关闭
                      </button>
                    </div>
                  </div>
                ))}
              </div>
            )}
          </>
        )}
      </section>

      {/* 4. One-Click MCP Bridge (Antigravity / DSH / Claude Code / Cursor) */}
      <section className="fluent-card rounded-xl p-5">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#E9F6F1] text-[#0F7B5C]">
              <Bot className="h-5 w-5" />
            </div>
            <div>
              <h3 className="text-[14px] font-semibold text-[#1B222C]">
                一键 MCP 接入（反重力 Antigravity / DSH / Claude Code / Cursor 通用）
              </h3>
              <p className="text-[12px] text-[#5B6676]">
                把下面 JSON 粘贴到副机 Agent 的 MCP 配置里，副机 AI 即可直接调用全部 15 项主力机算力、托管服务、实时同步与 GUI 自动化工具。
              </p>
            </div>
          </div>

          <div className="flex items-center rounded-md border border-[#D3DAE4] bg-[#F7F8FA] p-0.5 text-[12px]">
            <button
              onClick={() => setMcpTab("stdio")}
              className={`rounded px-2.5 py-1 font-medium transition ${
                mcpTab === "stdio"
                  ? "bg-white text-[#0067C0] shadow-xs"
                  : "text-[#5B6676] hover:text-[#1B222C]"
              }`}
            >
              Stdio 桥接（推荐）
            </button>
            <button
              onClick={() => setMcpTab("http")}
              className={`rounded px-2.5 py-1 font-medium transition ${
                mcpTab === "http"
                  ? "bg-white text-[#0067C0] shadow-xs"
                  : "text-[#5B6676] hover:text-[#1B222C]"
              }`}
            >
              Streamable HTTP
            </button>
          </div>
        </div>

        <div className="mt-3.5">
          <pre className="overflow-x-auto rounded-lg bg-[#161B22] p-3.5 font-mono text-[11px] leading-relaxed text-[#E6EDF3]">
            {mcpInfo
              ? mcpTab === "stdio"
                ? mcpInfo.stdio_config_json
                : mcpInfo.http_config_json
              : "正在加载本机 MCP 接入配置…"}
          </pre>

          <div className="mt-2.5 flex flex-wrap items-center justify-between gap-2">
            <div className="flex flex-wrap items-center gap-2">
              <button
                disabled={!mcpInfo}
                onClick={() => {
                  if (!mcpInfo) return;
                  handleCopyWithFeedback(
                    "mcp-cfg",
                    mcpTab === "stdio" ? mcpInfo.stdio_config_json : mcpInfo.http_config_json,
                    mcpTab === "stdio" ? "Stdio MCP 配置" : "HTTP MCP 配置",
                  );
                }}
                className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
              >
                {copiedKey === "mcp-cfg" ? (
                  <Check className="h-3.5 w-3.5" />
                ) : (
                  <Copy className="h-3.5 w-3.5" />
                )}
                {copiedKey === "mcp-cfg" ? "已复制配置" : "一键复制 MCP 配置"}
              </button>
              {mcpTab === "http" && (
                <button
                  disabled={busy}
                  onClick={() => void onRotateMcpToken()}
                  className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#5B6676] hover:bg-[#F0F3F7]"
                >
                  <KeyRound className="h-3.5 w-3.5" />
                  重置 HTTP Token
                </button>
              )}
            </div>
            <span className="text-[11px] text-[#8792A2]">
              {mcpTab === "stdio"
                ? "Stdio 模式动态读取 runtime.json，重启 LinkDesk 无需改 Token"
                : `HTTP 端点：${mcpInfo?.http_url ?? "http://127.0.0.1:45830/mcp"}`}
            </span>
          </div>

          <div className="mt-3 flex flex-wrap items-center gap-1.5">
            <span className="flex items-center gap-1 text-[11px] font-medium text-[#5B6676]">
              <Cpu className="h-3 w-3 text-[#0067C0]" />
              已暴露 15 个标准 MCP 工具：
            </span>
            {MCP_TOOLS_LIST.map((tool) => (
              <code
                key={tool}
                className="rounded bg-[#F0F3F7] px-1.5 py-0.5 font-mono text-[10px] text-[#323C4B]"
              >
                {tool}
              </code>
            ))}
          </div>

          {/* Built-in Expert Agent Skill Installer */}
          <div className="mt-4 rounded-lg border border-[#0067C0]/20 bg-[#EBF3FC]/45 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Sparkles className="h-4 w-4 text-[#0067C0]" />
                <div>
                  <div className="flex items-center gap-2">
                    <span className="text-[12.5px] font-semibold text-[#1B222C]">
                      内置专家调度 Skill（linkdesk-compute）
                    </span>
                    {mcpSkill?.installed && (
                      <span className="rounded-full bg-[#E9F6F1] px-2 py-0.5 text-[10px] font-medium text-[#0F7B5C]">
                        已安装到本机 Antigravity
                      </span>
                    )}
                  </div>
                  <p className="text-[11px] text-[#5B6676]">
                    教 AI Agent 自动按最佳实践调度主力机：查显存 → 调托管服务+自动隧道 → 排队执行 → 产物回传 → 空闲自动释显存。
                  </p>
                </div>
              </div>
              <div className="flex flex-wrap items-center gap-1.5">
                <button
                  disabled={busy || installingSkill || !mcpSkill}
                  onClick={async () => {
                    setInstallingSkill(true);
                    try {
                      await onInstallMcpSkill();
                    } finally {
                      setInstallingSkill(false);
                    }
                  }}
                  className="inline-flex items-center gap-1.5 rounded-md bg-[#0F7B5C] px-3 py-1.5 text-[11.5px] font-medium text-white hover:bg-[#0B6349] disabled:opacity-50"
                >
                  <Download className="h-3.5 w-3.5" />
                  {installingSkill
                    ? "安装中…"
                    : mcpSkill?.installed
                      ? "更新本机 Antigravity Skill"
                      : "一键安装到 Antigravity"}
                </button>
                <button
                  disabled={!mcpSkill}
                  onClick={() => {
                    if (!mcpSkill) return;
                    handleCopyWithFeedback("skill-md", mcpSkill.markdown, "linkdesk-compute SKILL.md");
                  }}
                  className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[11.5px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
                >
                  {copiedKey === "skill-md" ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
                  复制 SKILL.md
                </button>
                <button
                  onClick={() => setShowSkillPreview((v) => !v)}
                  className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1.5 text-[11.5px] text-[#5B6676] hover:bg-[#F0F3F7]"
                >
                  {showSkillPreview ? "收起" : "预览"}
                </button>
              </div>
            </div>
            {mcpSkill && (
              <p className="mt-1.5 font-mono text-[10px] text-[#8792A2]">
                安装路径：{mcpSkill.default_install_path}
              </p>
            )}
            {showSkillPreview && mcpSkill && (
              <pre className="mt-2.5 max-h-60 overflow-auto rounded-lg bg-[#161B22] p-3 font-mono text-[10.5px] leading-relaxed text-[#E6EDF3] whitespace-pre-wrap">
                {mcpSkill.markdown}
              </pre>
            )}
          </div>
        </div>
      </section>
    </main>
  );
}
