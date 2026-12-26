import { Suspense, lazy, useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import {
  AlertTriangle,
  ArrowLeft,
  ArrowLeftRight,
  Cable,
  CheckCircle2,
  Cpu,
  Download,
  FolderOpen,
  Gauge,
  HardDrive,
  Laptop,
  Lock,
  Maximize2,
  Monitor,
  MonitorPlay,
  MousePointerClick,
  OctagonAlert,
  RefreshCw,
  Settings,
  ShieldCheck,
  Unlink,
  Unlock,
  Upload,
  Volume2,
  Wifi,
  X,
} from "lucide-react";
import { BrandLogo } from "./BrandLogo";
import { formatSize } from "./FileIcon";
import { FilePane } from "./FilePane";
import { WorkspaceHome } from "./WorkspaceHome";

const AudioPanel = lazy(() => import("./AudioPanel").then((m) => ({ default: m.AudioPanel })));
const ComputePanel = lazy(() => import("./ComputePanel").then((m) => ({ default: m.ComputePanel })));
const DiagnosticsPanel = lazy(() =>
  import("./DiagnosticsPanel").then((m) => ({ default: m.DiagnosticsPanel })),
);
const DisplayPanel = lazy(() => import("./DisplayPanel").then((m) => ({ default: m.DisplayPanel })));
const DisplayViewer = lazy(() =>
  import("./DisplayViewer").then((m) => ({ default: m.DisplayViewer })),
);
const PreviewModal = lazy(() => import("./PreviewModal").then((m) => ({ default: m.PreviewModal })));
const SettingsPanel = lazy(() => import("./SettingsPanel").then((m) => ({ default: m.SettingsPanel })));
const TransfersPanel = lazy(() => import("./TransfersPanel").then((m) => ({ default: m.TransfersPanel })));
const SyncModal = lazy(() => import("./SyncModal").then((m) => ({ default: m.SyncModal })));
import type {
  ActiveTunnelInfo,
  AgentComputeConfig,
  AgentTaskLogsResponse,
  AgentTaskSummary,
  ApprovalDecision,
  AudioConfig,
  AudioHubSummary,
  AudioMatrixStateResponse,
  AudioRouteSpec,
  AudioRouteTargetSpec,
  AutostartStatus,
  ClipboardHistoryItem,
  ComputeSummary,
  ConflictingApp,
  DaemonConnection,
  DaemonSnapshot,
  DaemonStatus,
  DiagnosticsResponse,
  DiscoveredPeer,
  DisplayConfig,
  DisplayInfoResponse,
  DisplayMode,
  FileEntry,
  FolderDiffReport,
  HostHardwareStats,
  KvmConfig,
  KvmInfoResponse,
  LocalBuildView,
  LocalManagedServiceItem,
  LocalShareDetail,
  ManagedServiceConfig,
  ManagedServiceLogsResponse,
  ManagedServiceView,
  McpInfoResponse,
  McpSkillInfo,
  MonitorSide,
  NetShareActionResponse,
  NetShareStatus,
  NetShareSummary,
  PairAttemptStatus,
  PeerUpdatePushResult,
  PendingApprovalView,
  PendingPairingView,
  PreviewTarget,
  QosConfig,
  QosStatus,
  QuickScreenAction,
  ScreenControlBothResponse,
  ScreenControlPatch,
  ScreenControlState,
  SharePermissions,
  ShareSummary,
  SpeedtestResult,
  SyncDirection,
  SyncExecuteSummary,
  TransferRecord,
  TrustedPeerView,
  WatchRuleStatus,
} from "./types";

type NavTab = "workspace" | "display" | "audio" | "compute" | "devices" | "transfers" | "diagnostics" | "settings";

function joinRel(base: string, name: string): string {
  return base ? `${base}/${name}` : name;
}

function parentRel(path: string): string {
  const parts = path.split("/").filter(Boolean);
  parts.pop();
  return parts.join("/");
}

export default function App() {
  const [tab, setTab] = useState<NavTab>("workspace");
  const [workspaceMode, setWorkspaceMode] = useState<"home" | "files">("home");
  const [viewMode, setViewMode] = useState<"grid" | "list">("grid");

  const [conn, setConn] = useState<DaemonConnection | null>(null);
  const [status, setStatus] = useState<DaemonStatus | null>(null);
  const [peers, setPeers] = useState<DiscoveredPeer[]>([]);
  const [trustedPeers, setTrustedPeers] = useState<TrustedPeerView[]>([]);
  const [pendingPairings, setPendingPairings] = useState<PendingPairingView[]>([]);
  const [pairAttempts, setPairAttempts] = useState<PairAttemptStatus[]>([]);
  const [transfers, setTransfers] = useState<TransferRecord[]>([]);
  const [kvmConfig, setKvmConfig] = useState<KvmConfig | null>(null);
  const [kvmConflicts, setKvmConflicts] = useState<ConflictingApp[]>([]);
  const [conflictBannerDismissed, setConflictBannerDismissed] = useState(false);
  const [clipboardHistory, setClipboardHistory] = useState<ClipboardHistoryItem[]>([]);
  const [diagnostics, setDiagnostics] = useState<DiagnosticsResponse | null>(null);
  const [netshareSummary, setNetshareSummary] = useState<NetShareSummary | null>(null);
  const [netshareStatus, setNetshareStatus] = useState<NetShareStatus | null>(null);
  const [netOfferDismissed, setNetOfferDismissed] = useState(false);
  const [computeSummary, setComputeSummary] = useState<ComputeSummary | null>(null);
  const [localHwStats, setLocalHwStats] = useState<HostHardwareStats | null>(null);
  const [remoteHwStats, setRemoteHwStats] = useState<HostHardwareStats | null>(null);
  const [agentConfig, setAgentConfig] = useState<AgentComputeConfig | null>(null);
  const [hostAgentTasks, setHostAgentTasks] = useState<AgentTaskSummary[]>([]);
  const [localManagedServices, setLocalManagedServices] = useState<LocalManagedServiceItem[]>([]);
  const [remoteManagedServices, setRemoteManagedServices] = useState<ManagedServiceView[]>([]);
  const [watchRules, setWatchRules] = useState<WatchRuleStatus[]>([]);
  const [computeRemoteShares, setComputeRemoteShares] = useState<ShareSummary[]>([]);
  const [qosStatus, setQosStatus] = useState<QosStatus | null>(null);
  const [audioSummary, setAudioSummary] = useState<AudioHubSummary | null>(null);
  const [audioMatrix, setAudioMatrix] = useState<AudioMatrixStateResponse | null>(null);
  const [audioPeerId, setAudioPeerId] = useState<string>("");
  const [screenControlData, setScreenControlData] = useState<ScreenControlBothResponse | null>(null);
  const [activeTunnels, setActiveTunnels] = useState<ActiveTunnelInfo[]>([]);
  const [mcpInfo, setMcpInfo] = useState<McpInfoResponse | null>(null);
  const [mcpSkill, setMcpSkill] = useState<McpSkillInfo | null>(null);
  const [pendingApprovals, setPendingApprovals] = useState<PendingApprovalView[]>([]);
  const [computePeerId, setComputePeerId] = useState<string>("");
  const [autostartStatus, setAutostartStatus] = useState<AutostartStatus | null>(null);
  const autostartEnabled = autostartStatus?.enabled ?? false;
  const autostartSilent = autostartStatus?.silent_to_tray ?? true;
  const [buildInfo, setBuildInfo] = useState<LocalBuildView | null>(null);
  const [updatingPeerId, setUpdatingPeerId] = useState<string | null>(null);
  const [restartingDaemon, setRestartingDaemon] = useState<boolean>(false);
  const [deviceNameDraft, setDeviceNameDraft] = useState<string>("");
  const [quickClipText, setQuickClipText] = useState<string>("");
  const [syncOpen, setSyncOpen] = useState<boolean>(false);
  const [syncLoading, setSyncLoading] = useState<boolean>(false);
  const [syncExecuting, setSyncExecuting] = useState<boolean>(false);
  const [syncReport, setSyncReport] = useState<FolderDiffReport | null>(null);
  const [displayInfo, setDisplayInfo] = useState<DisplayInfoResponse | null>(null);
  const [viewerDismissed, setViewerDismissed] = useState(false);
  const [viewerForcedOpen, setViewerForcedOpen] = useState(false);

  // Local share pane
  const [shares, setShares] = useState<ShareSummary[]>([]);
  const [localShares, setLocalShares] = useState<LocalShareDetail[]>([]);
  const [activeShareId, setActiveShareId] = useState<string | null>(null);
  const [localPath, setLocalPath] = useState("");
  const [localEntries, setLocalEntries] = useState<FileEntry[]>([]);

  // Add Share Modal
  const [showAddShare, setShowAddShare] = useState(false);
  const [newShareLabel, setNewShareLabel] = useState("");
  const [newSharePath, setNewSharePath] = useState("");
  const [newShareAllowManage, setNewShareAllowManage] = useState(false);

  // Remote peer pane
  const [activePeerId, setActivePeerId] = useState<string | null>(null);
  const [remoteShares, setRemoteShares] = useState<ShareSummary[]>([]);
  const [activeRemoteShareId, setActiveRemoteShareId] = useState<string | null>(null);
  const [remotePath, setRemotePath] = useState("");
  const [remoteEntries, setRemoteEntries] = useState<FileEntry[]>([]);
  const [isDragOver, setIsDragOver] = useState(false);

  // Misc
  const [manualIp, setManualIp] = useState("192.168.137.2");
  const [preview, setPreview] = useState<PreviewTarget | null>(null);
  const [previewDownloadFn, setPreviewDownloadFn] = useState<(() => void) | undefined>(undefined);
  const [previewOpenNativeFn, setPreviewOpenNativeFn] = useState<(() => void) | undefined>(undefined);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const showNotice = useCallback((msg: string) => {
    setNotice(msg);
    window.setTimeout(() => {
      setNotice((prev) => (prev === msg ? null : prev));
    }, 3600);
  }, []);

  const apiFetch = useCallback(
    async <T,>(path: string, init?: RequestInit): Promise<T> => {
      if (!conn) throw new Error("后台服务未连接");
      const res = await fetch(`${conn.ipc_addr}${path}`, {
        ...init,
        headers: {
          "Content-Type": "application/json",
          Authorization: `Bearer ${conn.ipc_token}`,
          ...(init?.headers ?? {}),
        },
      });
      if (!res.ok) {
        const body = await res.json().catch(() => ({ error: res.statusText }));
        throw new Error(body.error ?? `请求失败 (${res.status})`);
      }
      return (await res.json()) as T;
    },
    [conn],
  );

  const connectDaemon = useCallback(async () => {
    try {
      const info = await invoke<DaemonConnection>("get_daemon_connection");
      setConn(info);
      setError(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, []);

  const refreshAll = useCallback(async () => {
    if (!conn) return;
    try {
      const snap = await apiFetch<DaemonSnapshot>("/api/snapshot");
      setStatus(snap.status);
      setDeviceNameDraft((prev) => (prev ? prev : snap.status.peer.display_name));
      setPeers(snap.peers);
      setTrustedPeers(snap.trusted_peers);
      setShares(snap.shares);
      setLocalShares(snap.local_shares ?? []);
      setPendingPairings(snap.pending_pairings);
      setPairAttempts(snap.pair_attempts);
      setTransfers(snap.transfers);
      setKvmConfig(snap.kvm.config);
      setKvmConflicts(snap.kvm.conflicts ?? []);
      setDisplayInfo(snap.display);
      setClipboardHistory(snap.clipboard_history);
      setNetshareSummary(snap.netshare ?? null);
      setComputeSummary(snap.compute ?? null);
      setPendingApprovals(snap.pending_approvals ?? []);
      setQosStatus(snap.qos ?? null);
      setAudioSummary(snap.audio ?? null);
      if (snap.build_info) {
        setBuildInfo(snap.build_info);
      }
      if (!(snap.status.display.active && snap.status.display.role === "viewer")) {
        setViewerDismissed(false);
        setViewerForcedOpen(false);
      }
      if (!activePeerId && snap.trusted_peers.length > 0) {
        const firstOnline = snap.trusted_peers.find((t) => t.online) ?? snap.trusted_peers[0];
        setActivePeerId(firstOnline.device_id);
      }
      if (!activeShareId && snap.shares.length > 0) {
        setActiveShareId(snap.shares[0].share_id);
      }
    } catch (err) {
      // Auto-recover if linkdesk-daemon was restarted from tray or via hot self-update
      try {
        const fresh = await invoke<DaemonConnection>("get_daemon_connection");
        if (fresh.ipc_token !== conn.ipc_token || fresh.ipc_addr !== conn.ipc_addr) {
          setConn(fresh);
          setError(null);
          return;
        }
      } catch {
        // Keep surfacing original error if daemon is still unavailable
      }
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [activePeerId, activeShareId, apiFetch, conn]);

  const loadLocalDir = useCallback(async () => {
    if (!conn || !activeShareId) {
      setLocalEntries([]);
      return;
    }
    try {
      const q = new URLSearchParams({ share_id: activeShareId, rel_path: localPath });
      setLocalEntries(await apiFetch<FileEntry[]>(`/api/files/list?${q.toString()}`));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [activeShareId, apiFetch, conn, localPath]);

  const loadRemoteShares = useCallback(async () => {
    if (!conn || !activePeerId) {
      setRemoteShares([]);
      setActiveRemoteShareId(null);
      return;
    }
    try {
      const data = await apiFetch<ShareSummary[]>(`/api/remote/${activePeerId}/shares`);
      setRemoteShares(data);
      setActiveRemoteShareId((prev) =>
        prev && data.some((s) => s.share_id === prev) ? prev : (data[0]?.share_id ?? null),
      );
    } catch {
      setRemoteShares([]);
      setActiveRemoteShareId(null);
    }
  }, [activePeerId, apiFetch, conn]);

  const loadRemoteDir = useCallback(async () => {
    if (!conn || !activePeerId || !activeRemoteShareId) {
      setRemoteEntries([]);
      return;
    }
    try {
      const q = new URLSearchParams({ share_id: activeRemoteShareId, rel_path: remotePath });
      setRemoteEntries(
        await apiFetch<FileEntry[]>(`/api/remote/${activePeerId}/files/list?${q.toString()}`),
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [activePeerId, activeRemoteShareId, apiFetch, conn, remotePath]);

  useEffect(() => {
    void connectDaemon();
    void invoke<AutostartStatus>("get_autostart_status")
      .then(setAutostartStatus)
      .catch(() => {});
  }, [connectDaemon]);

  const loadDiagnostics = useCallback(
    async (forceNetRefresh = false) => {
      if (!conn) return;
      try {
        const [diagRes, nsRes] = await Promise.all([
          apiFetch<DiagnosticsResponse>("/api/diagnostics"),
          apiFetch<NetShareStatus>(
            `/api/netshare/status${forceNetRefresh ? "?refresh=true" : ""}`,
          ),
        ]);
        setDiagnostics(diagRes);
        setNetshareStatus(nsRes);
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      }
    },
    [apiFetch, conn],
  );

  const effectiveComputePeerId =
    trustedPeers.some((p) => p.device_id === computePeerId)
      ? computePeerId
      : (activePeerId ?? trustedPeers[0]?.device_id ?? "");

  const loadComputeData = useCallback(async () => {
    if (!conn) return;
    try {
      const [localRes, cfgRes, tasksRes, localSvcRes, watchRes, tunnelsRes, mcpRes, skillRes] =
        await Promise.all([
          apiFetch<HostHardwareStats>("/api/compute/local-stats"),
          apiFetch<AgentComputeConfig>("/api/agent/config"),
          apiFetch<AgentTaskSummary[]>("/api/agent/tasks"),
          apiFetch<LocalManagedServiceItem[]>("/api/agent/services"),
          apiFetch<WatchRuleStatus[]>("/api/sync/watches"),
          apiFetch<ActiveTunnelInfo[]>("/api/tunnels"),
          apiFetch<McpInfoResponse>("/api/mcp/info"),
          apiFetch<McpSkillInfo>("/api/mcp/skill"),
        ]);
      setLocalHwStats(localRes);
      setAgentConfig(cfgRes);
      setHostAgentTasks(tasksRes);
      setLocalManagedServices(localSvcRes);
      setWatchRules(watchRes);
      setActiveTunnels(tunnelsRes);
      setMcpInfo(mcpRes);
      setMcpSkill(skillRes);
      if (effectiveComputePeerId) {
        const [remStats, remSvcs, remSh] = await Promise.allSettled([
          apiFetch<HostHardwareStats>(`/api/compute/remote-stats/${effectiveComputePeerId}`),
          apiFetch<ManagedServiceView[]>(`/api/remote/${effectiveComputePeerId}/services`),
          apiFetch<ShareSummary[]>(`/api/remote/${effectiveComputePeerId}/shares`),
        ]);
        setRemoteHwStats(remStats.status === "fulfilled" ? remStats.value : null);
        setRemoteManagedServices(remSvcs.status === "fulfilled" ? remSvcs.value : []);
        setComputeRemoteShares(remSh.status === "fulfilled" ? remSh.value : []);
      } else {
        setRemoteHwStats(null);
        setRemoteManagedServices([]);
        setComputeRemoteShares([]);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [apiFetch, conn, effectiveComputePeerId]);

  useEffect(() => {
    if (tab !== "compute" || !conn) return;
    void loadComputeData();
    const timer = window.setInterval(() => void loadComputeData(), 2000);
    return () => window.clearInterval(timer);
  }, [conn, loadComputeData, tab]);

  const effectiveAudioPeerId =
    audioPeerId && trustedPeers.some((p) => p.device_id === audioPeerId)
      ? audioPeerId
      : (activePeerId ||
        trustedPeers.find((p) => p.online)?.device_id ||
        trustedPeers[0]?.device_id ||
        "");

  const loadAudioMatrix = useCallback(async () => {
    if (!conn) return;
    try {
      const q = effectiveAudioPeerId ? `?peer_id=${encodeURIComponent(effectiveAudioPeerId)}` : "";
      const data = await apiFetch<AudioMatrixStateResponse>(`/api/audio/state${q}`);
      setAudioMatrix(data);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [apiFetch, conn, effectiveAudioPeerId]);

  useEffect(() => {
    if (tab !== "audio" || !conn) return;
    void loadAudioMatrix();
    const timer = window.setInterval(() => void loadAudioMatrix(), 1200);
    return () => window.clearInterval(timer);
  }, [conn, loadAudioMatrix, tab]);

  const effectiveWorkspacePeerId =
    activePeerId ||
    trustedPeers.find((p) => p.online)?.device_id ||
    trustedPeers[0]?.device_id ||
    "";

  const loadScreenControl = useCallback(async () => {
    if (!conn) return;
    try {
      const q = effectiveWorkspacePeerId
        ? `?peer_id=${encodeURIComponent(effectiveWorkspacePeerId)}`
        : "";
      const [scRes, localHw, remHw] = await Promise.allSettled([
        apiFetch<ScreenControlBothResponse>(`/api/screen-control/state${q}`),
        apiFetch<HostHardwareStats>("/api/compute/local-stats"),
        effectiveWorkspacePeerId
          ? apiFetch<HostHardwareStats>(`/api/compute/remote-stats/${effectiveWorkspacePeerId}`)
          : Promise.resolve(null),
      ]);
      if (scRes.status === "fulfilled") {
        setScreenControlData(scRes.value);
      }
      if (localHw.status === "fulfilled") {
        setLocalHwStats(localHw.value);
      }
      if (remHw.status === "fulfilled") {
        setRemoteHwStats(remHw.value);
      } else {
        setRemoteHwStats(null);
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }, [apiFetch, conn, effectiveWorkspacePeerId]);

  useEffect(() => {
    if (tab !== "workspace" || workspaceMode !== "home" || !conn) return;
    void loadScreenControl();
    const timer = window.setInterval(() => void loadScreenControl(), 3500);
    return () => window.clearInterval(timer);
  }, [conn, loadScreenControl, tab, workspaceMode]);

  useEffect(() => {
    if (tab === "diagnostics") {
      void loadDiagnostics();
    }
  }, [loadDiagnostics, tab]);

  const hasHotActivity =
    transfers.some((t) => t.status === "running") ||
    pendingPairings.length > 0 ||
    pendingApprovals.length > 0 ||
    pairAttempts.some((a) => a.status === "connecting" || a.status === "waiting_approval");

  useEffect(() => {
    if (!conn) return;
    void refreshAll();
    const timer = window.setInterval(() => void refreshAll(), hasHotActivity ? 650 : 1500);
    return () => window.clearInterval(timer);
  }, [conn, hasHotActivity, refreshAll]);

  // Global keyboard shortcut: F5 refreshes live workspace state
  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "F5") {
        e.preventDefault();
        void refreshAll();
        void loadLocalDir();
        void loadRemoteDir();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [loadLocalDir, loadRemoteDir, refreshAll]);

  useEffect(() => {
    void loadLocalDir();
  }, [loadLocalDir]);

  useEffect(() => {
    void loadRemoteShares();
  }, [loadRemoteShares]);

  useEffect(() => {
    void loadRemoteDir();
  }, [loadRemoteDir]);

  const handlePickLocalFolder = async () => {
    try {
      const chosen = await invoke<string | null>("pick_folder");
      if (chosen) {
        setNewSharePath(chosen);
        if (!newShareLabel.trim()) {
          const base = chosen.split(/[\\/]/).filter(Boolean).pop();
          if (base) setNewShareLabel(base);
        }
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleAddShare = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newShareLabel.trim() || !newSharePath.trim()) return;
    setBusy(true);
    try {
      const added = await apiFetch<ShareSummary>("/api/shares", {
        method: "POST",
        body: JSON.stringify({
          label: newShareLabel.trim(),
          root_path: newSharePath.trim(),
          permissions: {
            browse: true,
            download: true,
            upload: true,
            allow_manage: newShareAllowManage,
          },
        }),
      });
      setNewShareLabel("");
      setNewSharePath("");
      setNewShareAllowManage(false);
      setShowAddShare(false);
      setActiveShareId(added.share_id);
      setLocalPath("");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleManage = async (share: ShareSummary) => {
    const next: SharePermissions = { ...share.permissions, allow_manage: !share.permissions.allow_manage };
    try {
      await apiFetch(`/api/shares/${share.share_id}/permissions`, {
        method: "PATCH",
        body: JSON.stringify(next),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRemoveShare = async (shareId: string) => {
    try {
      await apiFetch(`/api/shares/${shareId}`, { method: "DELETE" });
      if (activeShareId === shareId) {
        setActiveShareId(null);
        setLocalPath("");
      }
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleProbeIp = async () => {
    if (!manualIp.trim()) return;
    setBusy(true);
    try {
      await apiFetch("/api/peers/probe", {
        method: "POST",
        body: JSON.stringify({ ip: manualIp.trim() }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStartPair = async (item: DiscoveredPeer) => {
    const ip = item.addr.split(":")[0];
    setBusy(true);
    try {
      await apiFetch("/api/pair/start", {
        method: "POST",
        body: JSON.stringify({
          device_id: item.peer.device_id,
          display_name: item.peer.display_name,
          ip,
          control_port: item.peer.control_port,
          cert_fingerprint: item.peer.cert_fingerprint,
        }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRespondPair = async (deviceId: string, accept: boolean) => {
    try {
      await apiFetch("/api/pair/respond", {
        method: "POST",
        body: JSON.stringify({ device_id: deviceId, accept }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleUnpair = async (deviceId: string) => {
    try {
      await apiFetch(`/api/peers/trusted/${deviceId}`, { method: "DELETE" });
      if (activePeerId === deviceId) {
        setActivePeerId(null);
        setRemoteShares([]);
        setRemoteEntries([]);
      }
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDownloadRemote = async (entry: FileEntry) => {
    if (!activePeerId || !activeRemoteShareId) return;
    if (!activeShareId) {
      setError("请先在左侧添加一个本机共享文件夹作为保存位置");
      return;
    }
    try {
      await apiFetch("/api/transfers/download", {
        method: "POST",
        body: JSON.stringify({
          peer_id: activePeerId,
          remote_share_id: activeRemoteShareId,
          rel_path: entry.rel_path,
          dest_share_id: activeShareId,
          dest_rel_path: joinRel(localPath, entry.name),
        }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSendLocalToRemote = async (entry: FileEntry) => {
    if (!activeShareId || !activePeerId || !activeRemoteShareId) {
      setError("请先连接一台对端电脑并选择目标文件夹");
      return;
    }
    try {
      await apiFetch("/api/transfers/upload", {
        method: "POST",
        body: JSON.stringify({
          peer_id: activePeerId,
          remote_share_id: activeRemoteShareId,
          remote_rel_path: joinRel(remotePath, entry.name),
          local_share_id: activeShareId,
          local_rel_path: entry.rel_path,
        }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSendFolderToRemote = async (entry: FileEntry) => {
    if (!activeShareId || !activePeerId || !activeRemoteShareId) {
      setError("请先连接一台对端电脑并选择目标文件夹");
      return;
    }
    try {
      const res = await apiFetch<{ ok: boolean; queued_files: number }>(
        "/api/transfers/upload-folder",
        {
          method: "POST",
          body: JSON.stringify({
            peer_id: activePeerId,
            remote_share_id: activeRemoteShareId,
            remote_base_rel: remotePath,
            local_share_id: activeShareId,
            local_folder_rel: entry.rel_path,
          }),
        },
      );
      showNotice(
        res.queued_files > 0
          ? `已加入文件夹「${entry.name}」的 ${res.queued_files} 个文件上传队列`
          : `文件夹「${entry.name}」中没有可上传的文件`,
      );
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleDownloadFolder = async (entry: FileEntry) => {
    if (!activePeerId || !activeRemoteShareId) return;
    if (!activeShareId) {
      setError("请先在左侧添加一个本机共享文件夹作为保存位置");
      return;
    }
    try {
      const res = await apiFetch<{ ok: boolean; queued_files: number }>(
        "/api/transfers/download-folder",
        {
          method: "POST",
          body: JSON.stringify({
            peer_id: activePeerId,
            remote_share_id: activeRemoteShareId,
            remote_folder_rel: entry.rel_path,
            dest_share_id: activeShareId,
            dest_base_rel: localPath,
          }),
        },
      );
      showNotice(
        res.queued_files > 0
          ? `已加入文件夹「${entry.name}」的 ${res.queued_files} 个文件下载队列`
          : `文件夹「${entry.name}」中没有可下载的文件`,
      );
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleOpenLocalNative = async (entry: FileEntry) => {
    if (!activeShareId) return;
    try {
      await apiFetch("/api/files/open-local", {
        method: "POST",
        body: JSON.stringify({ share_id: activeShareId, rel_path: entry.rel_path }),
      });
      showNotice(`已使用本机默认程序打开「${entry.name}」`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleOpenRemoteNative = async (entry: FileEntry) => {
    if (!activePeerId || !activeRemoteShareId) return;
    setBusy(true);
    try {
      await apiFetch("/api/files/open-remote", {
        method: "POST",
        body: JSON.stringify({
          peer_id: activePeerId,
          remote_share_id: activeRemoteShareId,
          rel_path: entry.rel_path,
        }),
      });
      showNotice(`已高速拉取并用本机默认程序打开「${entry.name}」`);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCancelTransfer = async (transferId: string) => {
    try {
      await apiFetch(`/api/transfers/${transferId}/cancel`, { method: "POST" });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearFinishedTransfers = async () => {
    try {
      await apiFetch("/api/transfers/finished", { method: "DELETE" });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleApplyClipboardItem = async (item: ClipboardHistoryItem) => {
    try {
      await apiFetch(`/api/clipboard/apply/${item.id}`, { method: "POST" });
      showNotice("已重新复制到本机剪贴板");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleClearClipboardHistory = async () => {
    try {
      await apiFetch("/api/clipboard/history", { method: "DELETE" });
      setClipboardHistory([]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSetAutostart = async (enabled: boolean, silentToTray: boolean) => {
    try {
      const next = await invoke<AutostartStatus>("set_autostart_config", {
        enabled,
        silentToTray,
      });
      setAutostartStatus(next);
      showNotice(
        next.enabled
          ? next.silent_to_tray
            ? "已开启 Windows 开机静默自启（自动常驻托盘）"
            : "已开启 Windows 登录自启动"
          : "已关闭开机自启动",
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleHideToTray = async () => {
    try {
      await invoke("hide_to_tray");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRestartDaemon = async () => {
    setRestartingDaemon(true);
    try {
      const fresh = await invoke<DaemonConnection>("restart_daemon");
      setConn(fresh);
      setError(null);
      showNotice("已重启后台服务 linkdesk-daemon 并重新连接");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setRestartingDaemon(false);
    }
  };

  const handleToggleAllowPeerUpdates = async () => {
    if (!buildInfo) return;
    try {
      const updated = await apiFetch<LocalBuildView>("/api/system/update-policy", {
        method: "POST",
        body: JSON.stringify({ allow_peer_updates: !buildInfo.allow_peer_updates }),
      });
      setBuildInfo(updated);
      showNotice(
        updated.allow_peer_updates
          ? "已允许已配对设备向本机推送一键热更新"
          : "已关闭接收对端热更新推送",
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handlePushPeerUpdate = async (peer: TrustedPeerView) => {
    setUpdatingPeerId(peer.device_id);
    setError(null);
    try {
      const res = await apiFetch<PeerUpdatePushResult>(
        `/api/system/push-update/${peer.device_id}`,
        {
          method: "POST",
          body: JSON.stringify({ dry_run: false }),
        },
      );
      showNotice(
        `已向 ${res.peer_name} 推送 v${res.app_version} (${res.build_fingerprint.slice(0, 8)}，${formatSize(res.bytes_transferred)})，等待对端重启对齐版本…`,
      );
      // Poll briefly until the peer reconnects with the updated build fingerprint
      for (let i = 0; i < 12; i++) {
        await new Promise((r) => window.setTimeout(r, 1200));
        try {
          const snap = await apiFetch<DaemonSnapshot>("/api/snapshot");
          const updatedPeer = snap.trusted_peers.find((p) => p.device_id === peer.device_id);
          if (updatedPeer?.online && updatedPeer.build_fingerprint === res.build_fingerprint) {
            await refreshAll();
            showNotice(
              `${res.peer_name} 已完成热更新并重启，双机版本已对齐 (#${res.build_fingerprint.slice(0, 8)})！`,
            );
            return;
          }
        } catch {
          // ignore transient poll hiccup
        }
      }
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setUpdatingPeerId(null);
    }
  };

  const handleRunSpeedtest = async (
    peerId: string,
    megabytes: number,
  ): Promise<SpeedtestResult | null> => {
    try {
      return await apiFetch<SpeedtestResult>("/api/diagnostics/speedtest", {
        method: "POST",
        body: JSON.stringify({ peer_id: peerId, megabytes }),
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return null;
    }
  };

  const handleClearOpenCache = async () => {
    try {
      await apiFetch("/api/diagnostics/open-cache", { method: "DELETE" });
      showNotice("已清理远程文件临时打开缓存");
      await loadDiagnostics();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleEnableNetShare = async (publicAdapter?: string, privateAdapter?: string) => {
    setBusy(true);
    try {
      const res = await apiFetch<NetShareActionResponse>("/api/netshare/enable", {
        method: "POST",
        body: JSON.stringify({
          public_adapter: publicAdapter ?? null,
          private_adapter: privateAdapter ?? null,
        }),
      });
      setNetshareStatus(res.status);
      showNotice("已开启 Windows ICS 一键网络共享，并已通知在线对端电脑");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDisableNetShare = async () => {
    setBusy(true);
    try {
      const res = await apiFetch<NetShareActionResponse>("/api/netshare/disable", {
        method: "POST",
      });
      setNetshareStatus(res.status);
      showNotice("已关闭本机网络共享");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleReactivateNetShare = async (publicAdapter?: string, privateAdapter?: string) => {
    setBusy(true);
    try {
      const res = await apiFetch<NetShareActionResponse>("/api/netshare/reactivate", {
        method: "POST",
        body: JSON.stringify({
          public_adapter: publicAdapter ?? null,
          private_adapter: privateAdapter ?? null,
        }),
      });
      setNetshareStatus(res.status);
      showNotice("已重新激活 ICS 共享服务与 NAT 转发");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleJoinNetShare = async (adapterName?: string, gatewayIp?: string) => {
    setBusy(true);
    try {
      const res = await apiFetch<NetShareActionResponse>("/api/netshare/join", {
        method: "POST",
        body: JSON.stringify({
          adapter_name: adapterName ?? null,
          gateway_ip: gatewayIp ?? null,
        }),
      });
      setNetshareStatus(res.status);
      setNetOfferDismissed(true);
      showNotice("已通过网线接入主机共享网络（原设置已自动备份，可随时一键还原）");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRestoreNetShare = async () => {
    setBusy(true);
    try {
      const res = await apiFetch<NetShareActionResponse>("/api/netshare/restore", {
        method: "POST",
      });
      setNetshareStatus(res.status);
      showNotice("已还原接入共享前的原网卡网关与 DNS 配置");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateAgentConfig = async (cfg: AgentComputeConfig) => {
    setBusy(true);
    try {
      const updated = await apiFetch<AgentComputeConfig>("/api/agent/config", {
        method: "POST",
        body: JSON.stringify(cfg),
      });
      setAgentConfig(updated);
      showNotice(updated.enabled ? "已更新主力机 Agent 协作授权策略" : "已关闭本机 Agent 协作授权");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleEmergencyStopAgent = async () => {
    setBusy(true);
    try {
      const res = await apiFetch<{
        ok: boolean;
        killed_tasks: number;
        stopped_services?: number;
      }>("/api/agent/emergency-stop", {
        method: "POST",
      });
      showNotice(
        `一键急停已触发：终止了 ${res.killed_tasks} 个任务、停止了 ${res.stopped_services ?? 0} 个托管服务并已暂停 Agent 授权`,
      );
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDetectLocalServices = useCallback(async (): Promise<ManagedServiceConfig[]> => {
    try {
      return await apiFetch<ManagedServiceConfig[]>("/api/agent/services/detect");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      return [];
    }
  }, [apiFetch]);

  const handleUpsertLocalService = async (
    svc: Omit<ManagedServiceConfig, "service_id"> & { service_id?: string },
  ) => {
    setBusy(true);
    try {
      await apiFetch<LocalManagedServiceItem>("/api/agent/services", {
        method: "POST",
        body: JSON.stringify(svc),
      });
      showNotice(`已保存本机托管服务：${svc.name}`);
      await loadComputeData();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDeleteLocalService = async (serviceId: string) => {
    setBusy(true);
    try {
      await apiFetch(`/api/agent/services/${serviceId}`, { method: "DELETE" });
      showNotice("已删除本机托管服务");
      await loadComputeData();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStartLocalService = async (serviceId: string) => {
    setBusy(true);
    try {
      await apiFetch<ManagedServiceView>(`/api/agent/services/${serviceId}/start`, {
        method: "POST",
      });
      showNotice("已触发启动本机托管服务");
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStopLocalService = async (serviceId: string) => {
    setBusy(true);
    try {
      await apiFetch<ManagedServiceView>(`/api/agent/services/${serviceId}/stop`, {
        method: "POST",
      });
      showNotice("已停止本机托管服务并释放进程/显存");
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleFetchLocalServiceLogs = useCallback(
    async (serviceId: string): Promise<ManagedServiceLogsResponse | null> => {
      try {
        return await apiFetch<ManagedServiceLogsResponse>(`/api/agent/services/${serviceId}/logs`);
      } catch {
        return null;
      }
    },
    [apiFetch],
  );

  const handleStartRemoteService = async (
    peerId: string,
    serviceId: string,
    autoTunnel: boolean,
  ) => {
    setBusy(true);
    try {
      const res = await apiFetch<{
        service: ManagedServiceView;
        tunnel: ActiveTunnelInfo | null;
      }>(`/api/remote/${peerId}/services/${serviceId}/start`, {
        method: "POST",
        body: JSON.stringify({ auto_tunnel: autoTunnel }),
      });
      if (res.tunnel) {
        showNotice(
          `已启动对端服务 ${res.service.name}，并自动映射 http://127.0.0.1:${res.tunnel.local_port}`,
        );
      } else {
        showNotice(`已向对端发送启动指令：${res.service.name}`);
      }
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStopRemoteService = async (peerId: string, serviceId: string) => {
    setBusy(true);
    try {
      const svc = await apiFetch<ManagedServiceView>(
        `/api/remote/${peerId}/services/${serviceId}/stop`,
        { method: "POST" },
      );
      showNotice(`已停止对端服务 ${svc.name}，显存与端口已释放`);
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleFetchRemoteServiceLogs = useCallback(
    async (peerId: string, serviceId: string): Promise<ManagedServiceLogsResponse | null> => {
      try {
        return await apiFetch<ManagedServiceLogsResponse>(
          `/api/remote/${peerId}/services/${serviceId}/logs`,
        );
      } catch {
        return null;
      }
    },
    [apiFetch],
  );

  const handleFetchAgentTaskLogs = useCallback(
    async (taskId: string): Promise<AgentTaskLogsResponse | null> => {
      try {
        return await apiFetch<AgentTaskLogsResponse>(`/api/agent/tasks/${taskId}/logs`);
      } catch {
        return null;
      }
    },
    [apiFetch],
  );

  const handleKillAgentTask = async (taskId: string) => {
    try {
      await apiFetch(`/api/agent/tasks/${taskId}/kill`, { method: "POST" });
      showNotice("已向该任务进程树发送终止信号");
      await loadComputeData();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleOpenTunnel = async (
    peerId: string,
    localPort: number,
    remotePort: number,
    label?: string,
  ) => {
    setBusy(true);
    try {
      await apiFetch<ActiveTunnelInfo>("/api/tunnels/open", {
        method: "POST",
        body: JSON.stringify({
          peer_id: peerId,
          local_port: localPort,
          remote_port: remotePort,
          label: label ?? null,
        }),
      });
      showNotice(`加密隧道已建立：127.0.0.1:${localPort} → 对端:${remotePort}`);
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCloseTunnel = async (tunnelId: string) => {
    try {
      await apiFetch(`/api/tunnels/${tunnelId}`, { method: "DELETE" });
      showNotice("已关闭加密端口隧道");
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRotateMcpToken = async () => {
    setBusy(true);
    try {
      const info = await apiFetch<McpInfoResponse>("/api/mcp/rotate-token", { method: "POST" });
      setMcpInfo(info);
      showNotice("已重置 HTTP MCP Bearer Token");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStartWatch = async (payload: {
    peer_id: string;
    local_share_id: string;
    local_rel_path: string;
    remote_share_id: string;
    remote_rel_path: string;
    ignore_patterns: string[];
    debounce_ms: number;
    sync_on_start: boolean;
  }) => {
    setBusy(true);
    try {
      await apiFetch<WatchRuleStatus>("/api/sync/watches", {
        method: "POST",
        body: JSON.stringify(payload),
      });
      showNotice("工作区实时监听同步已开启，保存文件将自动增量推送到对端");
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStopWatch = async (watchId: string) => {
    try {
      await apiFetch(`/api/sync/watches/${watchId}`, { method: "DELETE" });
      showNotice("已停止该工作区实时监听");
      await Promise.all([refreshAll(), loadComputeData()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleUpdateQosConfig = async (cfg: QosConfig) => {
    setBusy(true);
    try {
      const updated = await apiFetch<QosStatus>("/api/qos/config", {
        method: "POST",
        body: JSON.stringify(cfg),
      });
      setQosStatus(updated);
      showNotice(
        cfg.enabled
          ? `链路智能 QoS 已更新（实时协同限速 ${cfg.realtime_limit_mbps} MB/s）`
          : "已关闭链路 QoS 限流（文件传输将跑满千兆带宽）",
      );
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCopyText = (text: string, label: string) => {
    void navigator.clipboard.writeText(text).then(() => {
      showNotice(`已复制 ${label}`);
    });
  };

  const handleIdleCompleteAlert = useCallback(
    (peerName: string) => {
      const msg = `算力完成提醒：${peerName} 的 GPU/CPU 负载已回落至空闲，任务可能已完成！`;
      showNotice(msg);
      if ("Notification" in window && Notification.permission === "granted") {
        new Notification("LinkDesk 算力任务提醒", { body: msg });
      }
    },
    [showNotice],
  );

  const handleLocalMkdir = async () => {
    if (!activeShareId) return;
    const name = window.prompt("在本机当前目录新建文件夹：");
    if (!name?.trim()) return;
    try {
      await apiFetch("/api/files/mkdir", {
        method: "POST",
        body: JSON.stringify({
          share_id: activeShareId,
          rel_path: joinRel(localPath, name.trim()),
        }),
      });
      await loadLocalDir();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleLocalRename = async (entry: FileEntry) => {
    if (!activeShareId) return;
    const nextName = window.prompt("本机重命名为：", entry.name);
    if (!nextName?.trim() || nextName.trim() === entry.name) return;
    try {
      await apiFetch("/api/files/rename", {
        method: "POST",
        body: JSON.stringify({
          share_id: activeShareId,
          from_rel_path: entry.rel_path,
          to_rel_path: joinRel(parentRel(entry.rel_path), nextName.trim()),
        }),
      });
      await loadLocalDir();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleLocalDelete = async (entry: FileEntry) => {
    if (!activeShareId) return;
    if (!window.confirm(`确认删除本机「${entry.name}」？（此操作不可撤销）`)) return;
    try {
      await apiFetch("/api/files/delete", {
        method: "POST",
        body: JSON.stringify({
          share_id: activeShareId,
          rel_path: entry.rel_path,
        }),
      });
      await loadLocalDir();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleLocalGlobalSearch = useCallback(
    async (query: string): Promise<FileEntry[]> => {
      if (!activeShareId) return [];
      const q = new URLSearchParams({ share_id: activeShareId, q: query });
      return await apiFetch<FileEntry[]>(`/api/files/search?${q.toString()}`);
    },
    [activeShareId, apiFetch],
  );

  const handleRemoteGlobalSearch = useCallback(
    async (query: string): Promise<FileEntry[]> => {
      if (!activePeerId || !activeRemoteShareId) return [];
      const q = new URLSearchParams({ share_id: activeRemoteShareId, q: query });
      return await apiFetch<FileEntry[]>(`/api/remote/${activePeerId}/files/search?${q.toString()}`);
    },
    [activePeerId, activeRemoteShareId, apiFetch],
  );

  const handleBatchSendToRemote = async (items: FileEntry[]) => {
    for (const entry of items) {
      if (entry.is_dir) {
        await handleSendFolderToRemote(entry);
      } else {
        await handleSendLocalToRemote(entry);
      }
    }
    showNotice(`已提交 ${items.length} 项到对端传输队列`);
  };

  const handleBatchDownload = async (items: FileEntry[]) => {
    for (const entry of items) {
      if (entry.is_dir) {
        await handleDownloadFolder(entry);
      } else {
        await handleDownloadRemote(entry);
      }
    }
    showNotice(`已提交 ${items.length} 项到本机下载队列`);
  };

  const handleGrantLease = async (minutes: number, includeGui: boolean) => {
    try {
      const updated = await apiFetch<AgentComputeConfig>("/api/agent/lease", {
        method: "POST",
        body: JSON.stringify({ minutes, include_gui: includeGui }),
      });
      setAgentConfig(updated);
      showNotice(
        minutes === 0
          ? "已立即收回限时临时授权"
          : `已开启 ${minutes} 分钟临时授权${includeGui ? "（含 GUI 操控，到期自动关闭）" : ""}`,
      );
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRespondApproval = async (approvalId: string, decision: ApprovalDecision) => {
    try {
      await apiFetch(`/api/agent/approvals/${approvalId}/respond`, {
        method: "POST",
        body: JSON.stringify(decision),
      });
      showNotice(
        decision.action === "deny"
          ? "已拒绝该高危命令请求"
          : decision.action === "allow_with_lease"
            ? `已放行并授予 ${decision.minutes} 分钟临时通行证`
            : "已放行本次高危命令",
      );
      await refreshAll();
      if (tab === "compute") {
        await loadComputeData();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleInstallMcpSkill = async () => {
    try {
      const res = await apiFetch<{ ok: boolean; path: string }>("/api/mcp/skill/install", {
        method: "POST",
      });
      showNotice(`已安装 linkdesk-compute Skill 到 ${res.path}`);
      await loadComputeData();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleUpdateAudioConfig = async (cfg: AudioConfig) => {
    try {
      await apiFetch("/api/audio/config", { method: "POST", body: JSON.stringify(cfg) });
      showNotice("已更新音频共享与麦克风隐私策略");
      await loadAudioMatrix();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSetAudioEndpointState = async (
    host: string,
    deviceId: string,
    volume?: number,
    muted?: boolean,
  ) => {
    try {
      await apiFetch("/api/audio/endpoint-state", {
        method: "POST",
        body: JSON.stringify({ host, device_id: deviceId, volume, muted }),
      });
      await loadAudioMatrix();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSetAudioSessionState = async (
    host: string,
    pid: number,
    volume?: number,
    muted?: boolean,
  ) => {
    try {
      await apiFetch("/api/audio/session-state", {
        method: "POST",
        body: JSON.stringify({ host, pid, volume, muted }),
      });
      await loadAudioMatrix();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleStartAudioRoute = async (spec: AudioRouteSpec) => {
    try {
      await apiFetch("/api/audio/routes", {
        method: "POST",
        body: JSON.stringify(spec),
      });
      showNotice(`已启动音频路由：${spec.name}`);
      await Promise.all([loadAudioMatrix(), refreshAll()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleStopAudioRoute = async (routeId: string) => {
    try {
      await apiFetch(`/api/audio/routes/${routeId}`, { method: "DELETE" });
      showNotice("已停止音频路由");
      await Promise.all([loadAudioMatrix(), refreshAll()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleAddAudioRouteTarget = async (routeId: string, target: AudioRouteTargetSpec) => {
    try {
      await apiFetch(`/api/audio/routes/${routeId}/targets`, {
        method: "POST",
        body: JSON.stringify(target),
      });
      showNotice(`已追加发声设备：${target.device_name}`);
      await loadAudioMatrix();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleUpdateAudioRouteTarget = async (
    routeId: string,
    targetId: string,
    patch: { gain?: number; muted?: boolean; delay_ms?: number },
  ) => {
    try {
      await apiFetch(`/api/audio/routes/${routeId}/targets/${targetId}`, {
        method: "PATCH",
        body: JSON.stringify(patch),
      });
      await loadAudioMatrix();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRemoveAudioRouteTarget = async (routeId: string, targetId: string) => {
    try {
      await apiFetch(`/api/audio/routes/${routeId}/targets/${targetId}`, { method: "DELETE" });
      await Promise.all([loadAudioMatrix(), refreshAll()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleStopAudioInbound = async (streamId: string) => {
    try {
      await apiFetch(`/api/audio/inbound/${streamId}`, { method: "DELETE" });
      showNotice("已断开对端音频流");
      await Promise.all([loadAudioMatrix(), refreshAll()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleStopAllAudio = async () => {
    try {
      await apiFetch("/api/audio/stop-all", { method: "POST" });
      showNotice("已停止所有双机音频路由与共享流");
      await Promise.all([loadAudioMatrix(), refreshAll()]);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleOpenSystemAudioMixer = async () => {
    try {
      await apiFetch("/api/audio/open-system-mixer", { method: "POST" });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleApplyScreenControl = async (host: string, patch: ScreenControlPatch) => {
    try {
      const updated = await apiFetch<ScreenControlState>("/api/screen-control/apply", {
        method: "POST",
        body: JSON.stringify({ host, ...patch }),
      });
      setScreenControlData((prev) => {
        if (!prev) {
          return host === "local"
            ? { local: updated, remote: null, remote_error: null }
            : { local: updated, remote: updated, remote_error: null };
        }
        return host === "local"
          ? { ...prev, local: updated }
          : { ...prev, remote: updated, remote_error: null };
      });
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSyncScreenToPeer = async (peerId: string) => {
    try {
      const res = await apiFetch<{
        ok: boolean;
        local: ScreenControlState;
        remote: ScreenControlState;
      }>("/api/screen-control/sync-to-peer", {
        method: "POST",
        body: JSON.stringify({ peer_id: peerId }),
      });
      setScreenControlData({
        local: res.local,
        remote: res.remote,
        remote_error: null,
      });
      showNotice("已将本机亮度与护眼设置同步至对端电脑");
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleQuickScreenAction = async (host: string, action: QuickScreenAction) => {
    try {
      await apiFetch("/api/screen-control/action", {
        method: "POST",
        body: JSON.stringify({ host, action }),
      });
      const label =
        action === "screen_off"
          ? "已发送息屏指令"
          : action === "lock_screen"
            ? "已锁屏"
            : "已还原标准亮度与色温";
      showNotice(`${host === "local" ? "本机" : "对端"}${label}`);
      if (action === "reset_display") {
        await loadScreenControl();
      }
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleSaveDeviceName = async () => {
    const clean = deviceNameDraft.trim();
    if (!clean) return;
    try {
      await apiFetch("/api/device/name", {
        method: "PATCH",
        body: JSON.stringify({ display_name: clean }),
      });
      showNotice(`设备显示名称已更新为「${clean}」`);
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleToggleKvmLock = async () => {
    if (!status?.kvm.active) return;
    try {
      await apiFetch("/api/kvm/lock", {
        method: "POST",
        body: JSON.stringify({ locked: !status.kvm.cursor_locked }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handlePushClipboardText = async () => {
    const peerTarget = activePeerId ?? trustedPeers.find((t) => t.online)?.device_id;
    if (!peerTarget) {
      setError("请先配对并连接对端电脑后再发送剪贴板文本");
      return;
    }
    if (!quickClipText.trim()) return;
    setBusy(true);
    try {
      await apiFetch("/api/clipboard/push", {
        method: "POST",
        body: JSON.stringify({ peer_id: peerTarget, text: quickClipText }),
      });
      setQuickClipText("");
      showNotice("已通过加密通道推送至对端电脑剪贴板，可直接 Ctrl+V 粘贴");
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const loadFolderSyncDiff = async () => {
    if (!activePeerId || !activeShareId || !activeRemoteShareId) {
      setError("请先在左右两侧分别选好本机和对端共享目录");
      return;
    }
    setSyncOpen(true);
    setSyncLoading(true);
    setSyncReport(null);
    try {
      const report = await apiFetch<FolderDiffReport>("/api/sync/diff", {
        method: "POST",
        body: JSON.stringify({
          peer_id: activePeerId,
          local_share_id: activeShareId,
          local_rel_path: localPath,
          remote_share_id: activeRemoteShareId,
          remote_rel_path: remotePath,
        }),
      });
      setSyncReport(report);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
      setSyncOpen(false);
    } finally {
      setSyncLoading(false);
    }
  };

  const handleExecuteFolderSync = async (direction: SyncDirection) => {
    if (!activePeerId || !activeShareId || !activeRemoteShareId) return;
    setSyncExecuting(true);
    try {
      const res = await apiFetch<SyncExecuteSummary>("/api/sync/execute", {
        method: "POST",
        body: JSON.stringify({
          peer_id: activePeerId,
          local_share_id: activeShareId,
          local_rel_path: localPath,
          remote_share_id: activeRemoteShareId,
          remote_rel_path: remotePath,
          direction,
        }),
      });
      setSyncOpen(false);
      showNotice(
        `增量同步已启动：上传 ${res.uploaded_count} 个、下载 ${res.downloaded_count} 个（已跳过 ${res.skipped_same} 个相同文件）`,
      );
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSyncExecuting(false);
    }
  };

  const handleDropFiles = async (files: FileList) => {
    if (!conn || !activePeerId || !activeRemoteShareId) {
      setError("请先连接对端并选择一个共享文件夹后再拖入文件");
      return;
    }
    for (const file of Array.from(files)) {
      const q = new URLSearchParams({
        peer_id: activePeerId,
        remote_share_id: activeRemoteShareId,
        remote_rel_path: joinRel(remotePath, file.name),
      });
      try {
        const res = await fetch(`${conn.ipc_addr}/api/transfers/upload-stream?${q.toString()}`, {
          method: "POST",
          headers: {
            Authorization: `Bearer ${conn.ipc_token}`,
            "Content-Type": "application/octet-stream",
          },
          body: file,
        });
        if (!res.ok) {
          const body = await res.json().catch(() => ({ error: res.statusText }));
          throw new Error(body.error ?? "上传失败");
        }
      } catch (err) {
        setError(err instanceof Error ? err.message : String(err));
      }
    }
    await refreshAll();
  };

  const handleRemoteMkdir = async () => {
    if (!activePeerId || !activeRemoteShareId) return;
    const name = window.prompt("新建文件夹名称：");
    if (!name?.trim()) return;
    try {
      await apiFetch(`/api/remote/${activePeerId}/files/mkdir`, {
        method: "POST",
        body: JSON.stringify({
          share_id: activeRemoteShareId,
          rel_path: joinRel(remotePath, name.trim()),
        }),
      });
      await loadRemoteDir();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRemoteRename = async (entry: FileEntry) => {
    if (!activePeerId || !activeRemoteShareId) return;
    const nextName = window.prompt("重命名为：", entry.name);
    if (!nextName?.trim() || nextName.trim() === entry.name) return;
    try {
      await apiFetch(`/api/remote/${activePeerId}/files/rename`, {
        method: "POST",
        body: JSON.stringify({
          share_id: activeRemoteShareId,
          from_rel_path: entry.rel_path,
          to_rel_path: joinRel(parentRel(entry.rel_path), nextName.trim()),
        }),
      });
      await loadRemoteDir();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleRemoteDelete = async (entry: FileEntry) => {
    if (!activePeerId || !activeRemoteShareId) return;
    if (!window.confirm(`确认删除对端「${entry.name}」？`)) return;
    try {
      await apiFetch(`/api/remote/${activePeerId}/files/delete`, {
        method: "POST",
        body: JSON.stringify({
          share_id: activeRemoteShareId,
          rel_path: entry.rel_path,
        }),
      });
      await loadRemoteDir();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleUpdateKvmConfig = async (patch: Partial<KvmConfig>) => {
    if (!kvmConfig) return;
    try {
      const res = await apiFetch<KvmInfoResponse>("/api/kvm/config", {
        method: "POST",
        body: JSON.stringify({ ...kvmConfig, ...patch }),
      });
      setKvmConfig(res.config);
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleToggleKvm = async () => {
    if (!status) return;
    try {
      if (status.kvm.active) {
        await apiFetch("/api/kvm/stop", { method: "POST" });
      } else {
        const target = activePeerId ?? trustedPeers.find((t) => t.online)?.device_id;
        if (!target) {
          setError("请先配对一台对端电脑，再开启跨屏控制");
          setTab("devices");
          return;
        }
        await apiFetch("/api/kvm/start", {
          method: "POST",
          body: JSON.stringify({ peer_id: target }),
        });
      }
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleToggleVirtualDriver = async (enable: boolean) => {
    setBusy(true);
    try {
      await apiFetch("/api/display/driver", {
        method: "POST",
        body: JSON.stringify({ enable }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleExtendDisplayLayout = async (monitorId: string | undefined, side: MonitorSide) => {
    setBusy(true);
    try {
      await apiFetch("/api/display/extend", {
        method: "POST",
        body: JSON.stringify({ monitor_id: monitorId ?? null, side }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleLoadDisplayModes = useCallback(
    async (monitorId: string): Promise<DisplayMode[]> => {
      const q = new URLSearchParams({ monitor_id: monitorId });
      return await apiFetch<DisplayMode[]>(`/api/display/modes?${q.toString()}`);
    },
    [apiFetch],
  );

  const handleSetDisplayResolution = async (
    monitorId: string,
    width: number,
    height: number,
    refreshHz?: number,
  ) => {
    setBusy(true);
    try {
      await apiFetch("/api/display/resolution", {
        method: "POST",
        body: JSON.stringify({
          monitor_id: monitorId,
          width,
          height,
          refresh_hz: refreshHz ?? null,
        }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateDisplayConfig = async (patch: Partial<DisplayConfig>) => {
    if (!displayInfo) return;
    try {
      const res = await apiFetch<DisplayInfoResponse>("/api/display/config", {
        method: "POST",
        body: JSON.stringify({ ...displayInfo.config, ...patch }),
      });
      setDisplayInfo(res);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const handleStartDisplayHost = async (peerId: string, monitorId: string | null, fps: number) => {
    setBusy(true);
    try {
      await apiFetch("/api/display/start", {
        method: "POST",
        body: JSON.stringify({ peer_id: peerId, monitor_id: monitorId, fps }),
      });
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleStopDisplay = async () => {
    setBusy(true);
    try {
      await apiFetch("/api/display/stop", { method: "POST" });
      setViewerDismissed(false);
      setViewerForcedOpen(false);
      await refreshAll();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleQuickToggleDisplay = async () => {
    if (!status) return;
    if (status.display.active && status.display.role === "host") {
      await handleStopDisplay();
      return;
    }
    if (status.display.active && status.display.role === "viewer") {
      setViewerForcedOpen(true);
      setViewerDismissed(false);
      return;
    }
    const secondary = displayInfo?.monitors.find((m) => m.is_virtual || !m.is_primary);
    const target =
      displayInfo?.config.target_peer_id ??
      activePeerId ??
      trustedPeers.find((t) => t.online)?.device_id;
    if (!secondary || !target) {
      setTab("display");
      return;
    }
    await handleStartDisplayHost(target, secondary.id, displayInfo?.config.fps ?? 30);
  };

  const localPreviewUrl = (entry: FileEntry): string | null => {
    if (!conn || !activeShareId) return null;
    const q = new URLSearchParams({
      share_id: activeShareId,
      rel_path: entry.rel_path,
      token: conn.ipc_token,
    });
    return `${conn.ipc_addr}/api/preview/local?${q.toString()}`;
  };

  const remotePreviewUrl = (entry: FileEntry): string | null => {
    if (!conn || !activePeerId || !activeRemoteShareId) return null;
    const q = new URLSearchParams({
      share_id: activeRemoteShareId,
      rel_path: entry.rel_path,
      token: conn.ipc_token,
    });
    return `${conn.ipc_addr}/api/preview/remote/${activePeerId}?${q.toString()}`;
  };

  const activePeer = trustedPeers.find((p) => p.device_id === activePeerId) ?? null;
  const directIface = status?.interfaces.find((i) => i.tier === "direct_wired");
  const trustedIds = new Set(trustedPeers.map((t) => t.device_id));
  const unpairedPeers = peers.filter((p) => !trustedIds.has(p.peer.device_id));
  const activeAttempt = pairAttempts.find(
    (a) => a.status === "connecting" || a.status === "waiting_approval",
  );
  const activeTransfers = transfers.filter((t) => t.status === "running");
  const isDisplayViewerActive = Boolean(
    status?.display.active && status.display.role === "viewer",
  );
  const showDisplayViewer =
    Boolean(conn && status && isDisplayViewerActive) &&
    (viewerForcedOpen || ((displayInfo?.config.auto_open_viewer ?? true) && !viewerDismissed));

  const navItems: { id: NavTab; label: string; icon: typeof HardDrive; badge?: number }[] = [
    { id: "workspace", label: "工作台", icon: HardDrive },
    { id: "display", label: "扩展屏", icon: MonitorPlay },
    {
      id: "audio",
      label: "音频",
      icon: Volume2,
      badge:
        (audioSummary?.active_route_count ?? 0) + (audioSummary?.active_inbound_count ?? 0) ||
        undefined,
    },
    {
      id: "compute",
      label: "算力",
      icon: Cpu,
      badge:
        (computeSummary?.running_host_tasks ?? 0) + (computeSummary?.active_tunnel_count ?? 0) ||
        undefined,
    },
    { id: "devices", label: "设备", icon: Laptop, badge: unpairedPeers.length || undefined },
    { id: "transfers", label: "传输", icon: ArrowLeftRight, badge: activeTransfers.length || undefined },
    {
      id: "diagnostics",
      label: "网络",
      icon: Gauge,
      badge:
        kvmConflicts.length +
          (!netshareSummary?.ics_active &&
          !netshareSummary?.joined_via_linkdesk &&
          (netshareSummary?.peer_offers.length ?? 0) > 0
            ? 1
            : 0) || undefined,
    },
    { id: "settings", label: "设置", icon: Settings },
  ];

  return (
    <Suspense
      fallback={
        <div className="flex h-full w-full items-center justify-center bg-[#F3F5F8] text-[13px] text-[#5B6676]">
          正在加载 LinkDesk 模块…
        </div>
      }
    >
    <div className="flex h-full bg-[#F3F5F8] text-[#1B222C]">
      {/* Left Narrow Navigation Rail */}
      <nav className="flex w-[68px] shrink-0 flex-col items-center gap-1 border-r border-[#E5E9F0] bg-[#F3F5F8] py-3">
        <div
          title="LinkDesk"
          className="mb-2.5 flex h-10 w-10 items-center justify-center"
        >
          <BrandLogo className="h-10 w-10 drop-shadow-xs" />
        </div>
        {navItems.map((item) => {
          const Icon = item.icon;
          const active = tab === item.id;
          return (
            <button
              key={item.id}
              onClick={() => setTab(item.id)}
              className={`relative flex w-14 flex-col items-center gap-1 rounded-lg py-2 text-[11px] transition ${
                active
                  ? "bg-white font-medium text-[#0067C0] shadow-xs ring-1 ring-[#E5E9F0]"
                  : "text-[#5B6676] hover:bg-[#E7EBF1] hover:text-[#1B222C]"
              }`}
            >
              {active && (
                <span className="absolute top-2.5 bottom-2.5 left-0 w-[3px] rounded-r bg-[#0067C0]" />
              )}
              <Icon className="h-[18px] w-[18px]" strokeWidth={active ? 2 : 1.7} />
              <span>{item.label}</span>
              {item.badge !== undefined && (
                <span className="absolute top-1.5 right-2 flex h-4 min-w-4 items-center justify-center rounded-full bg-[#0067C0] px-1 text-[10px] font-medium text-white tabular-nums">
                  {item.badge}
                </span>
              )}
            </button>
          );
        })}
      </nav>

      {/* Main Content Shell */}
      <div className="flex min-w-0 flex-1 flex-col bg-[#F7F8FA]">
        {/* Top Dual-PC Bridge Header (The Signature Element) */}
        <header className="flex h-14 shrink-0 items-center justify-between border-b border-[#E5E9F0] bg-white px-5">
          <div className="w-24 shrink-0 text-[14px] font-semibold tracking-tight text-[#1B222C]">
            LinkDesk
          </div>

          {/* Center Bridge */}
          <div className="flex items-center gap-3">
            <div className="flex items-center gap-2 rounded-lg bg-[#F7F8FA] px-3 py-1.5 ring-1 ring-[#E5E9F0]">
              <Monitor className="h-4 w-4 text-[#0067C0]" strokeWidth={1.8} />
              <span className="text-[12px] font-medium text-[#1B222C]">
                {status?.peer.display_name ?? "本机"}
              </span>
            </div>

            <div className="flex items-center gap-2">
              <span
                className={`h-[2px] w-6 rounded-full transition ${
                  status?.kvm.active ? "bg-[#0F7B5C]" : directIface ? "bg-[#0067C0]/50" : "bg-[#D3DAE4]"
                }`}
              />
              <button
                onClick={() => void handleToggleKvm()}
                title={
                  status?.kvm.active
                    ? "点击停止跨屏控制（紧急释放：Ctrl+Alt+Shift+Q）"
                    : "点击开启键鼠跨屏控制"
                }
                className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-[12px] font-medium transition ${
                  status?.kvm.active
                    ? "bg-[#0F7B5C] text-white shadow-xs hover:bg-[#0C664C]"
                    : directIface
                      ? "bg-[#E9F6F1] text-[#0F7B5C] ring-1 ring-[#0F7B5C]/25 hover:bg-[#D9EFE6]"
                      : "bg-[#F0F3F7] text-[#5B6676] hover:bg-[#E5E9F0]"
                }`}
              >
                <MousePointerClick className="h-3.5 w-3.5" strokeWidth={1.9} />
                {status?.kvm.active
                  ? status.kvm.cursor_locked
                    ? "光标已锁定"
                    : status.kvm.capturing_remote
                      ? "正在控制对端"
                      : "跨屏已就绪"
                  : directIface
                    ? "键鼠跨屏"
                    : "等待直连"}
              </button>
              {status?.kvm.active && (
                <button
                  onClick={() => void handleToggleKvmLock()}
                  title="锁定/解锁鼠标在当前屏幕（快捷键 Ctrl+Alt+Shift+L）"
                  className={`inline-flex items-center rounded-full p-1.5 transition ${
                    status.kvm.cursor_locked
                      ? "bg-[#FEF4E5] text-[#9A5B00] ring-1 ring-[#F3D8A8]"
                      : "bg-[#F0F3F7] text-[#5B6676] hover:bg-[#E5E9F0]"
                  }`}
                >
                  {status.kvm.cursor_locked ? (
                    <Lock className="h-3.5 w-3.5" />
                  ) : (
                    <Unlock className="h-3.5 w-3.5" />
                  )}
                </button>
              )}
              <button
                onClick={() => void handleQuickToggleDisplay()}
                title={
                  status?.display.active
                    ? status.display.role === "host"
                      ? "点击停止扩展副屏推流"
                      : "点击进入全屏副屏显示"
                    : "把对端屏幕作为扩展副屏，直接拖入 Word/PPT"
                }
                className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-[12px] font-medium transition ${
                  status?.display.active
                    ? "bg-[#0067C0] text-white shadow-xs hover:bg-[#005BA9]"
                    : "bg-[#EBF3FC] text-[#0067C0] ring-1 ring-[#0067C0]/20 hover:bg-[#DCEAF9]"
                }`}
              >
                <MonitorPlay className="h-3.5 w-3.5" strokeWidth={1.9} />
                {status?.display.active
                  ? status.display.role === "host"
                    ? `扩展屏推流中 · ${Math.round(status.display.actual_fps)}fps`
                    : "正在作为副屏"
                  : "扩展副屏"}
              </button>
              <button
                onClick={() => {
                  setTab("diagnostics");
                  void loadDiagnostics(true);
                }}
                title={
                  netshareSummary?.ics_active
                    ? `正在通过 Windows ICS 共享网络（${netshareSummary.public_adapter ?? "出口"} → ${netshareSummary.private_adapter ?? "直连"}）`
                    : netshareSummary?.joined_via_linkdesk
                      ? "本机已通过网线共用主机网络"
                      : (netshareSummary?.peer_offers.length ?? 0) > 0
                        ? "对端已开启网络共享，点击进入一键接入"
                        : "打开一键网络共享 (Windows ICS) 配置面板"
                }
                className={`inline-flex items-center gap-1.5 rounded-full px-3 py-1 text-[12px] font-medium transition ${
                  netshareSummary?.ics_active || netshareSummary?.joined_via_linkdesk
                    ? "bg-[#E9F6F1] text-[#0F7B5C] ring-1 ring-[#0F7B5C]/25 hover:bg-[#D9EFE6]"
                    : (netshareSummary?.peer_offers.length ?? 0) > 0
                      ? "bg-[#0067C0] text-white shadow-xs hover:bg-[#005BA9]"
                      : "bg-[#F0F3F7] text-[#5B6676] hover:bg-[#E5E9F0] hover:text-[#1B222C]"
                }`}
              >
                <Wifi className="h-3.5 w-3.5" strokeWidth={1.9} />
                {netshareSummary?.ics_active
                  ? "网络共享中"
                  : netshareSummary?.joined_via_linkdesk
                    ? "已共用网络"
                    : (netshareSummary?.peer_offers.length ?? 0) > 0
                      ? "接入对端网络"
                      : "共享网络"}
              </button>
              <span
                className={`h-[2px] w-6 rounded-full transition ${
                  status?.kvm.active || status?.display.active
                    ? "bg-[#0F7B5C]"
                    : directIface
                      ? "bg-[#0067C0]/50"
                      : "bg-[#D3DAE4]"
                }`}
              />
            </div>

            <button
              onClick={() => setTab("devices")}
              className="flex items-center gap-2 rounded-lg bg-[#F7F8FA] px-3 py-1.5 ring-1 ring-[#E5E9F0] transition hover:bg-[#F0F3F7]"
            >
              <span
                className={`h-2 w-2 rounded-full ${
                  activePeer?.online ? "bg-[#0F7B5C]" : "bg-[#CBD3DE]"
                }`}
              />
              <span className="text-[12px] font-medium text-[#1B222C]">
                {activePeer ? activePeer.display_name : "未连接对端"}
              </span>
            </button>
          </div>

          <div className="flex shrink-0 items-center justify-end gap-1.5">
            {tab === "workspace" && workspaceMode === "files" && (
              <button
                onClick={() => setWorkspaceMode("home")}
                title="返回双机工作台（亮度与护眼控制）"
                className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] font-medium text-[#1B222C] transition hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0]"
              >
                <ArrowLeft className="h-3.5 w-3.5" />
                返回工作台
              </button>
            )}
            {tab === "workspace" && workspaceMode === "files" && activePeerId && activeShareId && activeRemoteShareId && (
              <button
                onClick={() => void loadFolderSyncDiff()}
                title="比对左右当前目录并增量同步差异文件"
                className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] font-medium text-[#1B222C] transition hover:border-[#0067C0] hover:bg-[#EBF3FC] hover:text-[#0067C0]"
              >
                <ArrowLeftRight className="h-3.5 w-3.5" />
                对比同步
              </button>
            )}
            <button
              onClick={() => {
                if (!conn) void connectDaemon();
                else {
                  void refreshAll();
                  void loadLocalDir();
                  void loadRemoteDir();
                }
              }}
              title="刷新 (F5)"
              className="rounded-md p-1.5 text-[#5B6676] transition hover:bg-[#F0F3F7] hover:text-[#1B222C]"
            >
              <RefreshCw className="h-4 w-4" strokeWidth={1.8} />
            </button>
          </div>
        </header>

        {/* Notice Bars */}
        {isDisplayViewerActive && !showDisplayViewer && status && (
          <div className="flex items-center justify-between border-b border-[#C5DDF7] bg-[#EBF3FC] px-5 py-2 text-[12px] text-[#004E93]">
            <span>
              正在接收 <strong>{status.display.peer_name ?? "主控电脑"}</strong> 的扩展副屏画面（
              {status.display.width}×{status.display.height} · {Math.round(status.display.actual_fps)} FPS）
            </span>
            <div className="flex items-center gap-2">
              <button
                onClick={() => {
                  setViewerForcedOpen(true);
                  setViewerDismissed(false);
                }}
                className="inline-flex items-center gap-1 rounded bg-[#0067C0] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#005BA9]"
              >
                <Maximize2 className="h-3 w-3" />
                全屏显示
              </button>
              <button
                onClick={() => void handleStopDisplay()}
                className="font-medium text-[#A4262C] hover:underline"
              >
                断开
              </button>
            </div>
          </div>
        )}
        {(computeSummary?.running_host_tasks ?? 0) > 0 && (
          <div className="flex items-center justify-between border-b border-[#F1C5C1] bg-[#FDECEA] px-5 py-2 text-[12px] text-[#8E1B12]">
            <span className="flex items-center gap-2 truncate">
              <OctagonAlert className="h-3.5 w-3.5 shrink-0" />
              对端 AI Agent 正在本机白名单目录中执行{" "}
              <strong>{computeSummary!.running_host_tasks}</strong> 个受控算力任务。
            </span>
            <div className="ml-4 flex shrink-0 items-center gap-2.5">
              <button
                onClick={() => setTab("compute")}
                className="font-medium text-[#0067C0] hover:underline"
              >
                查看实时日志
              </button>
              <button
                onClick={() => void handleEmergencyStopAgent()}
                className="rounded bg-[#C42B1C] px-2.5 py-0.5 text-[11px] font-semibold text-white hover:bg-[#A62216]"
              >
                一键急停
              </button>
            </div>
          </div>
        )}
        {!netshareSummary?.ics_active &&
          !netshareSummary?.joined_via_linkdesk &&
          !netOfferDismissed &&
          (netshareSummary?.peer_offers.length ?? 0) > 0 && (
            <div className="flex items-center justify-between border-b border-[#C5DDF7] bg-[#EBF3FC] px-5 py-2 text-[12px] text-[#004E93]">
              <span className="flex items-center gap-2 truncate">
                <Wifi className="h-3.5 w-3.5 shrink-0" />
                对端 <strong>{netshareSummary!.peer_offers[0].peer_name}</strong> 已开启网络共享（网关{" "}
                <code className="font-mono">{netshareSummary!.peer_offers[0].gateway_ip}</code>
                ），可一键通过直连网线共用网络。
              </span>
              <div className="ml-4 flex shrink-0 items-center gap-2.5">
                <button
                  onClick={() =>
                    void handleJoinNetShare(undefined, netshareSummary!.peer_offers[0].gateway_ip)
                  }
                  disabled={busy}
                  className="rounded bg-[#0067C0] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
                >
                  一键接入网络
                </button>
                <button
                  onClick={() => setNetOfferDismissed(true)}
                  className="text-[#004E93]/75 hover:underline"
                >
                  稍后
                </button>
              </div>
            </div>
          )}
        {kvmConflicts.length > 0 && !conflictBannerDismissed && (
          <div className="flex items-center justify-between border-b border-[#F3D8A8] bg-[#FEF4E5] px-5 py-2 text-[12px] text-[#8A5100]">
            <span className="flex items-center gap-2 truncate">
              <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
              检测到本机同时运行{" "}
              <strong>{kvmConflicts.map((c) => c.display_name).join("、")}</strong>
              ，可能会抢占跨屏光标或影响拖移窗口到扩展副屏。
            </span>
            <div className="ml-4 flex shrink-0 items-center gap-3">
              <button
                onClick={() => setTab("diagnostics")}
                className="font-medium text-[#0067C0] hover:underline"
              >
                查看详情
              </button>
              <button
                onClick={() => setConflictBannerDismissed(true)}
                className="text-[#8A5100]/80 hover:underline"
              >
                忽略
              </button>
            </div>
          </div>
        )}
        {notice && (
          <div className="flex items-center justify-between border-b border-[#BFE6D7] bg-[#E9F6F1] px-5 py-2 text-[12px] text-[#0B5B44]">
            <span className="truncate">{notice}</span>
            <button onClick={() => setNotice(null)} className="ml-4 font-medium hover:underline">
              关闭
            </button>
          </div>
        )}
        {error && (
          <div className="flex items-center justify-between border-b border-[#F2C6C2] bg-[#FDECEA] px-5 py-2 text-[12px] text-[#A4262C]">
            <span className="truncate">{error}</span>
            <button onClick={() => setError(null)} className="ml-4 font-medium hover:underline">
              知道了
            </button>
          </div>
        )}
        {activeAttempt && (
          <div className="flex items-center justify-between border-b border-[#C5DDF7] bg-[#EBF3FC] px-5 py-2 text-[12px] text-[#004E93]">
            <span>
              正在连接 <strong>{activeAttempt.display_name}</strong>，请确认对方屏幕上的配对码为{" "}
              <strong className="rounded bg-white px-2 py-0.5 font-mono text-[13px] tracking-widest shadow-xs">
                {activeAttempt.pairing_code}
              </strong>
            </span>
            <span>{activeAttempt.message ?? "等待确认"}</span>
          </div>
        )}

        {/* Active View */}
        {tab === "workspace" && workspaceMode === "home" && (
          <WorkspaceHome
            localHostname={status?.peer.display_name ?? "本机"}
            localDirectIp={directIface?.ipv4 ?? null}
            trustedPeers={trustedPeers}
            selectedPeerId={effectiveWorkspacePeerId}
            screenData={screenControlData}
            localStats={localHwStats}
            remoteStats={remoteHwStats}
            shareCount={shares.length}
            kvmActive={Boolean(status?.kvm.active)}
            displayActive={Boolean(status?.display.active)}
            audioActiveCount={
              (audioSummary?.active_route_count ?? 0) + (audioSummary?.active_inbound_count ?? 0)
            }
            busy={busy}
            onSelectPeer={setActivePeerId}
            onRefresh={() => {
              void refreshAll();
              void loadScreenControl();
            }}
            onApplyScreen={handleApplyScreenControl}
            onSyncToPeer={handleSyncScreenToPeer}
            onQuickAction={handleQuickScreenAction}
            onOpenFileWorkbench={() => setWorkspaceMode("files")}
            onJumpTab={(next) => setTab(next)}
          />
        )}

        {tab === "workspace" && workspaceMode === "files" && (
          <main className="grid min-h-0 flex-1 grid-cols-2 divide-x divide-[#E5E9F0]">
            <FilePane
              title="本机"
              subtitle={status?.peer.display_name}
              accent="local"
              shares={shares}
              activeShareId={activeShareId}
              onSelectShare={(id) => {
                setActiveShareId(id);
                setLocalPath("");
              }}
              path={localPath}
              onNavigate={setLocalPath}
              entries={localEntries}
              viewMode={viewMode}
              onChangeViewMode={setViewMode}
              getPreviewUrl={localPreviewUrl}
              onPreview={(entry) => {
                const url = localPreviewUrl(entry);
                if (!url) return;
                setPreviewDownloadFn(undefined);
                setPreviewOpenNativeFn(() => () => void handleOpenLocalNative(entry));
                setPreview({
                  title: entry.name,
                  url,
                  mime: entry.mime_hint,
                  sourceLabel: "本机共享目录",
                  size: entry.size,
                });
              }}
              onOpenNative={(entry) => void handleOpenLocalNative(entry)}
              onAddShare={() => setShowAddShare(true)}
              onMkdir={() => void handleLocalMkdir()}
              onRename={(entry) => void handleLocalRename(entry)}
              onDelete={(entry) => void handleLocalDelete(entry)}
              onGlobalSearch={handleLocalGlobalSearch}
              canSendToPeer={Boolean(activePeerId && activeRemoteShareId)}
              onSendToPeer={(entry) => void handleSendLocalToRemote(entry)}
              onSendFolderToPeer={(entry) => void handleSendFolderToRemote(entry)}
              onBatchSendToPeer={(items) => void handleBatchSendToRemote(items)}
              onDropFromOppositePane={(entry) => {
                if (entry.is_dir) void handleDownloadFolder(entry);
                else void handleDownloadRemote(entry);
              }}
            />

            <FilePane
              title="对端"
              subtitle={activePeer?.online ? "已在线" : activePeer ? "当前离线" : undefined}
              accent="remote"
              shares={remoteShares}
              activeShareId={activeRemoteShareId}
              onSelectShare={(id) => {
                setActiveRemoteShareId(id);
                setRemotePath("");
              }}
              path={remotePath}
              onNavigate={setRemotePath}
              entries={remoteEntries}
              viewMode={viewMode}
              onChangeViewMode={setViewMode}
              getPreviewUrl={remotePreviewUrl}
              onPreview={(entry) => {
                const url = remotePreviewUrl(entry);
                if (!url) return;
                setPreviewDownloadFn(() => () => void handleDownloadRemote(entry));
                setPreviewOpenNativeFn(() => () => void handleOpenRemoteNative(entry));
                setPreview({
                  title: entry.name,
                  url,
                  mime: entry.mime_hint,
                  sourceLabel: activePeer?.display_name ?? "对端",
                  size: entry.size,
                });
              }}
              onOpenNative={(entry) => void handleOpenRemoteNative(entry)}
              onDownload={(entry) => void handleDownloadRemote(entry)}
              onDownloadFolder={(entry) => void handleDownloadFolder(entry)}
              onBatchDownload={(items) => void handleBatchDownload(items)}
              onMkdir={() => void handleRemoteMkdir()}
              onRename={(entry) => void handleRemoteRename(entry)}
              onDelete={(entry) => void handleRemoteDelete(entry)}
              onGlobalSearch={handleRemoteGlobalSearch}
              headerExtra={
                trustedPeers.length > 1 ? (
                  <select
                    value={activePeerId ?? ""}
                    onChange={(e) => {
                      setActivePeerId(e.target.value || null);
                      setRemotePath("");
                    }}
                    className="rounded-md border border-[#E5E9F0] bg-[#F7F8FA] px-2 py-1 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
                  >
                    {trustedPeers.map((tp) => (
                      <option key={tp.device_id} value={tp.device_id}>
                        {tp.display_name}
                      </option>
                    ))}
                  </select>
                ) : undefined
              }
              emptyState={
                !activePeerId ? (
                  <div className="flex max-w-xs flex-col items-center gap-3 text-center">
                    <div className="flex h-12 w-12 items-center justify-center rounded-xl bg-[#EBF3FC] text-[#0067C0]">
                      <Cable className="h-6 w-6" strokeWidth={1.7} />
                    </div>
                    <h3 className="text-[14px] font-semibold text-[#1B222C]">连接另一台电脑</h3>
                    <p className="text-[12px] leading-relaxed text-[#5B6676]">
                      在两台电脑上都打开 LinkDesk 并完成一次配对，就能在这里直接浏览、预览和拖拽互传文件。
                    </p>
                    <button
                      onClick={() => setTab("devices")}
                      className="rounded-md bg-[#0067C0] px-4 py-2 text-[12px] font-medium text-white transition hover:bg-[#005BA9]"
                    >
                      前往配对
                    </button>
                  </div>
                ) : undefined
              }
              dragOver={isDragOver}
              onDragOver={(e) => {
                e.preventDefault();
                if (activePeerId && activeRemoteShareId) setIsDragOver(true);
              }}
              onDragLeave={() => setIsDragOver(false)}
              onDrop={(e) => {
                e.preventDefault();
                setIsDragOver(false);
                if (e.dataTransfer.files.length > 0) void handleDropFiles(e.dataTransfer.files);
              }}
              onDropFromOppositePane={(entry) => {
                if (entry.is_dir) void handleSendFolderToRemote(entry);
                else void handleSendLocalToRemote(entry);
              }}
            />
          </main>
        )}

        {tab === "display" && (
          <DisplayPanel
            info={displayInfo}
            trustedPeers={trustedPeers}
            activePeerId={activePeerId}
            busy={busy}
            onRefresh={() => void refreshAll()}
            onToggleDriver={(enable) => void handleToggleVirtualDriver(enable)}
            onExtendLayout={(monId, side) => void handleExtendDisplayLayout(monId, side)}
            onLoadModes={handleLoadDisplayModes}
            onSetResolution={(monId, w, h, hz) => void handleSetDisplayResolution(monId, w, h, hz)}
            onUpdateConfig={(patch) => void handleUpdateDisplayConfig(patch)}
            onStartHost={(peerId, monId, fps) => void handleStartDisplayHost(peerId, monId, fps)}
            onStopSession={() => void handleStopDisplay()}
            onOpenViewer={() => {
              setViewerForcedOpen(true);
              setViewerDismissed(false);
            }}
            onGoDevices={() => setTab("devices")}
          />
        )}

        {tab === "devices" && (
          <main className="mx-auto flex w-full max-w-3xl flex-1 flex-col gap-6 overflow-y-auto px-8 py-7">
            <div className="flex items-end justify-between gap-4">
              <div>
                <h2 className="text-[20px] font-semibold text-[#1B222C]">设备与配对</h2>
                <p className="mt-1 text-[13px] text-[#5B6676]">
                  通过网线直连或局域网自动发现对端电脑，首次配对需核对 6 位确认码。
                </p>
              </div>
              <div className="flex items-center gap-2">
                <input
                  type="text"
                  value={manualIp}
                  onChange={(e) => setManualIp(e.target.value)}
                  placeholder="手动输入 IP"
                  className="w-40 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] text-[#1B222C] tabular-nums focus:border-[#0067C0] focus:outline-none"
                />
                <button
                  onClick={() => void handleProbeIp()}
                  disabled={busy || !conn}
                  className="rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:bg-[#F0F3F7] disabled:opacity-50"
                >
                  探测
                </button>
              </div>
            </div>

            {/* Paired Devices */}
            <section>
              <h3 className="mb-2.5 text-[13px] font-semibold text-[#1B222C]">已配对设备</h3>
              <div className="fluent-card divide-y divide-[#F0F2F6] overflow-hidden rounded-xl">
                {trustedPeers.length === 0 ? (
                  <p className="px-5 py-6 text-center text-[13px] text-[#8792A2]">暂无已配对设备</p>
                ) : (
                  trustedPeers.map((tp) => {
                    const localFp = buildInfo?.build_fingerprint ?? "";
                    const peerFp = tp.build_fingerprint ?? "";
                    const isSynced = Boolean(tp.online && localFp && peerFp && localFp === peerFp);
                    const needsSync = Boolean(tp.online && localFp && (!peerFp || localFp !== peerFp));
                    const isPushing = updatingPeerId === tp.device_id;
                    return (
                    <div key={tp.device_id} className="flex flex-wrap items-center justify-between gap-3 px-5 py-3.5">
                      <div className="flex items-center gap-3.5">
                        <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#E9F6F1] text-[#0F7B5C]">
                          <Laptop className="h-5 w-5" strokeWidth={1.7} />
                        </div>
                        <div>
                          <div className="flex flex-wrap items-center gap-2">
                            <span className="text-[13px] font-semibold text-[#1B222C]">
                              {tp.display_name}
                            </span>
                            <span
                              className={`rounded-full px-2 py-0.5 text-[11px] font-medium ${
                                tp.online
                                  ? "bg-[#E9F6F1] text-[#0F7B5C]"
                                  : "bg-[#F0F3F7] text-[#5B6676]"
                              }`}
                            >
                              {tp.online ? "在线" : "离线"}
                            </span>
                            {isSynced && (
                              <span
                                title={`构建指纹 ${peerFp}`}
                                className="inline-flex items-center gap-1 rounded-full bg-[#E9F6F1] px-2 py-0.5 text-[11px] font-medium text-[#0F7B5C]"
                              >
                                <CheckCircle2 className="h-3 w-3" />
                                版本一致
                              </span>
                            )}
                            {needsSync && (
                              <span
                                title={
                                  peerFp
                                    ? `对端指纹 ${peerFp}，本机指纹 ${localFp}`
                                    : "对端未广播构建指纹（旧版本）"
                                }
                                className="inline-flex items-center gap-1 rounded-full bg-[#FEF4E5] px-2 py-0.5 text-[11px] font-medium text-[#9A5B00]"
                              >
                                <AlertTriangle className="h-3 w-3" />
                                {peerFp ? `版本不同 (${peerFp.slice(0, 6)})` : "旧版待更新"}
                              </span>
                            )}
                          </div>
                          <p className="mt-0.5 text-[12px] text-[#8792A2] tabular-nums">
                            {tp.last_known_ip ?? "等待上线"}
                            {tp.online && peerFp ? ` · v${tp.app_version ?? "0.1.0"} (${peerFp.slice(0, 8)})` : ""}
                          </p>
                        </div>
                      </div>
                      <div className="flex items-center gap-2">
                        {tp.online && buildInfo?.can_push_update && (
                          <button
                            onClick={() => void handlePushPeerUpdate(tp)}
                            disabled={updatingPeerId !== null}
                            className={`inline-flex items-center gap-1.5 rounded-md px-3 py-1.5 text-[12px] font-medium transition disabled:opacity-50 ${
                              needsSync
                                ? "bg-[#0067C0] text-white hover:bg-[#005BA9]"
                                : "border border-[#D3DAE4] bg-white text-[#323C4B] hover:bg-[#F0F3F7]"
                            }`}
                          >
                            <Upload className={`h-3.5 w-3.5 ${isPushing ? "animate-bounce" : ""}`} />
                            {isPushing ? "推送中…" : needsSync ? "一键热更新" : "同步版本"}
                          </button>
                        )}
                        <button
                          onClick={() => {
                            setActivePeerId(tp.device_id);
                            setTab("workspace");
                          }}
                          className="rounded-md bg-[#EBF3FC] px-3 py-1.5 text-[12px] font-medium text-[#0067C0] hover:bg-[#DCEAF9]"
                        >
                          打开工作台
                        </button>
                        <button
                          onClick={() => void handleUnpair(tp.device_id)}
                          className="inline-flex items-center gap-1 rounded-md px-2.5 py-1.5 text-[12px] text-[#5B6676] hover:bg-[#FDECEA] hover:text-[#C42B1C]"
                        >
                          <Unlink className="h-3.5 w-3.5" />
                          取消配对
                        </button>
                      </div>
                    </div>
                  );
                  })
                )}
              </div>
            </section>

            {/* Discovered Nearby */}
            <section>
              <h3 className="mb-2.5 text-[13px] font-semibold text-[#1B222C]">附近发现</h3>
              <div className="fluent-card divide-y divide-[#F0F2F6] overflow-hidden rounded-xl">
                {unpairedPeers.length === 0 ? (
                  <p className="px-5 py-6 text-center text-[13px] text-[#8792A2]">
                    正在监听直连与局域网设备，也可在右上角输入对端 IP 主动探测。
                  </p>
                ) : (
                  unpairedPeers.map((item) => (
                    <div key={item.peer.device_id} className="flex items-center justify-between px-5 py-3.5">
                      <div className="flex items-center gap-3.5">
                        <div className="flex h-9 w-9 items-center justify-center rounded-lg bg-[#EBF3FC] text-[#0067C0]">
                          <Monitor className="h-5 w-5" strokeWidth={1.7} />
                        </div>
                        <div>
                          <div className="flex items-center gap-2">
                            <span className="text-[13px] font-semibold text-[#1B222C]">
                              {item.peer.display_name}
                            </span>
                            {item.direct_link_hint && (
                              <span className="rounded-full bg-[#E9F6F1] px-2 py-0.5 text-[11px] font-medium text-[#0F7B5C]">
                                有线直连
                              </span>
                            )}
                          </div>
                          <p className="mt-0.5 text-[12px] text-[#8792A2] tabular-nums">{item.addr}</p>
                        </div>
                      </div>
                      <button
                        onClick={() => void handleStartPair(item)}
                        disabled={busy}
                        className="rounded-md bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white transition hover:bg-[#005BA9] disabled:opacity-50"
                      >
                        发起配对
                      </button>
                    </div>
                  ))
                )}
              </div>
            </section>

            {/* Local Identity Footer Card */}
            <section className="fluent-card flex items-center justify-between rounded-xl px-5 py-3.5">
              <div className="flex items-center gap-3">
                <ShieldCheck className="h-5 w-5 text-[#0F7B5C]" strokeWidth={1.8} />
                <div>
                  <p className="text-[13px] font-medium text-[#1B222C]">
                    本机地址 {directIface ? directIface.ipv4 : status?.interfaces[0]?.ipv4 ?? "未获取到"}
                  </p>
                  <p className="text-[12px] text-[#8792A2] tabular-nums">
                    全程加密通信 · 设备指纹 {status?.peer.cert_fingerprint.slice(0, 16) ?? "—"}
                  </p>
                </div>
              </div>
            </section>
          </main>
        )}

        {tab === "transfers" && (
          <TransfersPanel
            transfers={transfers}
            onClearFinished={() => void handleClearFinishedTransfers()}
            onCancelTransfer={(id) => void handleCancelTransfer(id)}
          />
        )}

        {tab === "audio" && (
          <AudioPanel
            audioState={audioMatrix}
            trustedPeers={trustedPeers}
            selectedPeerId={effectiveAudioPeerId}
            busy={busy}
            onSelectPeer={setAudioPeerId}
            onRefresh={() => void loadAudioMatrix()}
            onUpdateConfig={handleUpdateAudioConfig}
            onSetEndpointState={handleSetAudioEndpointState}
            onSetSessionState={handleSetAudioSessionState}
            onStartRoute={handleStartAudioRoute}
            onStopRoute={handleStopAudioRoute}
            onAddRouteTarget={handleAddAudioRouteTarget}
            onUpdateRouteTarget={handleUpdateAudioRouteTarget}
            onRemoveRouteTarget={handleRemoveAudioRouteTarget}
            onStopInbound={handleStopAudioInbound}
            onStopAll={handleStopAllAudio}
            onOpenSystemMixer={handleOpenSystemAudioMixer}
            onGoDevices={() => setTab("devices")}
          />
        )}

        {tab === "compute" && (
          <ComputePanel
            localStats={localHwStats}
            remoteStats={remoteHwStats}
            agentConfig={agentConfig}
            hostTasks={hostAgentTasks}
            localServices={localManagedServices}
            remoteServices={remoteManagedServices}
            localShares={shares}
            remoteShares={computeRemoteShares}
            watchRules={watchRules}
            tunnels={activeTunnels}
            mcpInfo={mcpInfo}
            mcpSkill={mcpSkill}
            trustedPeers={trustedPeers}
            selectedPeerId={effectiveComputePeerId}
            busy={busy}
            onSelectPeer={setComputePeerId}
            onRefresh={() => void loadComputeData()}
            onUpdateAgentConfig={handleUpdateAgentConfig}
            onGrantLease={handleGrantLease}
            onInstallMcpSkill={handleInstallMcpSkill}
            onEmergencyStop={handleEmergencyStopAgent}
            onFetchTaskLogs={handleFetchAgentTaskLogs}
            onKillTask={handleKillAgentTask}
            onDetectLocalServices={handleDetectLocalServices}
            onUpsertLocalService={handleUpsertLocalService}
            onDeleteLocalService={handleDeleteLocalService}
            onStartLocalService={handleStartLocalService}
            onStopLocalService={handleStopLocalService}
            onFetchLocalServiceLogs={handleFetchLocalServiceLogs}
            onStartRemoteService={handleStartRemoteService}
            onStopRemoteService={handleStopRemoteService}
            onFetchRemoteServiceLogs={handleFetchRemoteServiceLogs}
            onStartWatch={handleStartWatch}
            onStopWatch={handleStopWatch}
            onOpenTunnel={handleOpenTunnel}
            onCloseTunnel={handleCloseTunnel}
            onRotateMcpToken={handleRotateMcpToken}
            onCopyText={handleCopyText}
            onIdleCompleteAlert={handleIdleCompleteAlert}
            onGoDevices={() => setTab("devices")}
          />
        )}

        {tab === "diagnostics" && (
          <DiagnosticsPanel
            diag={diagnostics}
            netshare={netshareStatus}
            qos={qosStatus}
            trustedPeers={trustedPeers}
            activePeerId={activePeerId}
            busy={busy}
            onRefresh={() => void loadDiagnostics(true)}
            onRunSpeedtest={handleRunSpeedtest}
            onClearOpenCache={() => void handleClearOpenCache()}
            onEnableNetShare={handleEnableNetShare}
            onDisableNetShare={handleDisableNetShare}
            onReactivateNetShare={handleReactivateNetShare}
            onJoinNetShare={handleJoinNetShare}
            onRestoreNetShare={handleRestoreNetShare}
            onUpdateQos={handleUpdateQosConfig}
            onGoDevices={() => setTab("devices")}
          />
        )}

        {tab === "settings" && (
          <SettingsPanel
            status={status}
            kvmConfig={kvmConfig}
            clipboardHistory={clipboardHistory}
            quickClipText={quickClipText}
            onQuickClipTextChange={setQuickClipText}
            busy={busy}
            trustedPeers={trustedPeers}
            deviceNameDraft={deviceNameDraft}
            onDeviceNameDraftChange={setDeviceNameDraft}
            autostartEnabled={autostartEnabled}
            autostartSilent={autostartSilent}
            autostartStatus={autostartStatus}
            restartingDaemon={restartingDaemon}
            buildInfo={buildInfo}
            updatingPeerId={updatingPeerId}
            shares={shares}
            localShares={localShares}
            onUpdateKvmConfig={(patch) => void handleUpdateKvmConfig(patch)}
            onClearClipboardHistory={() => void handleClearClipboardHistory()}
            onPushClipboardText={() => void handlePushClipboardText()}
            onApplyClipboardItem={(item) => void handleApplyClipboardItem(item)}
            onSaveDeviceName={() => void handleSaveDeviceName()}
            onSetAutostart={(en, si) => void handleSetAutostart(en, si)}
            onHideToTray={() => void handleHideToTray()}
            onRestartDaemon={() => void handleRestartDaemon()}
            onToggleAllowPeerUpdates={() => void handleToggleAllowPeerUpdates()}
            onPushPeerUpdate={(tp) => void handlePushPeerUpdate(tp)}
            onOpenAddShare={() => setShowAddShare(true)}
            onToggleManage={(sh) => void handleToggleManage(sh)}
            onRemoveShare={(id) => void handleRemoveShare(id)}
          />
        )}

        {/* Slim Bottom Status Strip (Expands usefully when transferring) */}
        {tab === "workspace" && (activeTransfers.length > 0 || status?.kvm.active) && (
          <footer className="flex h-9 shrink-0 items-center justify-between border-t border-[#E5E9F0] bg-white px-5 text-[12px]">
            <button
              onClick={() => setTab("transfers")}
              className="flex min-w-0 items-center gap-2 text-[#1B222C] hover:text-[#0067C0]"
            >
              {activeTransfers.length > 0 ? (
                <>
                  {activeTransfers[0].direction === "upload" ? (
                    <Upload className="h-3.5 w-3.5 text-[#0067C0]" />
                  ) : (
                    <Download className="h-3.5 w-3.5 text-[#0F7B5C]" />
                  )}
                  <span className="truncate">{activeTransfers[0].file_name}</span>
                  <span className="text-[#8792A2] tabular-nums">
                    {activeTransfers[0].total_bytes > 0
                      ? `${Math.round((activeTransfers[0].bytes_done / activeTransfers[0].total_bytes) * 100)}%`
                      : "0%"}{" "}
                    · {formatSize(activeTransfers[0].speed_bps)}/s
                  </span>
                </>
              ) : (
                <span className="text-[#8792A2]">传输空闲</span>
              )}
            </button>
            {status?.kvm.active && (
              <span className="text-[#0F7B5C]">
                跨屏已开启 · 按 Ctrl+Alt+Shift+Q 随时释放
              </span>
            )}
          </footer>
        )}
      </div>

      {/* Add Share Modal */}
      {showAddShare && (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center bg-[#1B222C]/35 p-4 backdrop-blur-[2px]"
          onClick={() => setShowAddShare(false)}
        >
          <form
            onSubmit={handleAddShare}
            onClick={(e) => e.stopPropagation()}
            className="fluent-modal w-full max-w-md rounded-xl p-5"
          >
            <div className="flex items-center justify-between">
              <h3 className="text-[15px] font-semibold text-[#1B222C]">添加本机共享文件夹</h3>
              <button
                type="button"
                onClick={() => setShowAddShare(false)}
                className="rounded-md p-1 text-[#8792A2] hover:bg-[#F0F3F7]"
              >
                <X className="h-4 w-4" />
              </button>
            </div>
            <p className="mt-1 text-[12px] text-[#5B6676]">
              只有加入此列表的文件夹才会对已配对的对端电脑可见。
            </p>

            <div className="mt-4 space-y-3">
              <div>
                <label className="mb-1 block text-[12px] font-medium text-[#1B222C]">文件夹位置</label>
                <div className="flex gap-2">
                  <input
                    type="text"
                    required
                    value={newSharePath}
                    onChange={(e) => setNewSharePath(e.target.value)}
                    placeholder="D:\Share"
                    className="min-w-0 flex-1 rounded-md border border-[#D3DAE4] bg-white px-3 py-2 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
                  />
                  <button
                    type="button"
                    onClick={() => void handlePickLocalFolder()}
                    className="inline-flex shrink-0 items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-[#F7F8FA] px-3 py-2 text-[12px] font-medium text-[#1B222C] hover:bg-[#EDF0F5]"
                  >
                    <FolderOpen className="h-4 w-4 text-[#0067C0]" />
                    浏览
                  </button>
                </div>
              </div>

              <div>
                <label className="mb-1 block text-[12px] font-medium text-[#1B222C]">显示名称</label>
                <input
                  type="text"
                  required
                  value={newShareLabel}
                  onChange={(e) => setNewShareLabel(e.target.value)}
                  placeholder="例如：素材盘"
                  className="w-full rounded-md border border-[#D3DAE4] bg-white px-3 py-2 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
                />
              </div>

              <label className="flex cursor-pointer items-center gap-2 pt-1 text-[12px] text-[#5B6676]">
                <input
                  type="checkbox"
                  checked={newShareAllowManage}
                  onChange={(e) => setNewShareAllowManage(e.target.checked)}
                  className="h-4 w-4 rounded accent-[#0067C0]"
                />
                允许对端在此文件夹内重命名与删除
              </label>
            </div>

            <div className="mt-5 flex justify-end gap-2">
              <button
                type="button"
                onClick={() => setShowAddShare(false)}
                className="rounded-md border border-[#D3DAE4] bg-white px-3.5 py-1.5 text-[12px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
              >
                取消
              </button>
              <button
                type="submit"
                disabled={busy}
                className="rounded-md bg-[#0067C0] px-4 py-1.5 text-[12px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-50"
              >
                添加共享
              </button>
            </div>
          </form>
        </div>
      )}

      {/* High-Risk Agent Command Approval Modal (Fail-Closed on Timeout) */}
      {pendingApprovals.length > 0 && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-[#1B222C]/45 p-4 backdrop-blur-[2px]">
          <div className="fluent-modal w-full max-w-md rounded-xl p-6">
            <div className="flex items-center gap-2.5 text-[#B45309]">
              <AlertTriangle className="h-5 w-5 shrink-0" />
              <h3 className="text-[15px] font-semibold text-[#1B222C]">
                收到对端 Agent 高危操作审批请求
              </h3>
            </div>
            <p className="mt-2 text-[12px] text-[#5B6676]">
              来自 <strong className="text-[#1B222C]">{pendingApprovals[0].requester_name}</strong> ·
              风险识别：<span className="font-medium text-[#C42B1C]">{pendingApprovals[0].reason}</span>
            </p>
            <pre className="mt-3 max-h-36 overflow-auto rounded-lg bg-[#161B22] p-3 font-mono text-[11px] leading-relaxed text-[#E6EDF3] whitespace-pre-wrap">
              {pendingApprovals[0].summary}
            </pre>
            <p className="mt-2 text-[11px] text-[#8792A2]">
              若未及时处理，系统将在超时后自动拒绝执行（Fail-Closed）。
            </p>
            <div className="mt-4 flex flex-wrap justify-end gap-2">
              <button
                onClick={() =>
                  void handleRespondApproval(pendingApprovals[0].approval_id, { action: "deny" })
                }
                className="rounded-md border border-[#D3DAE4] bg-white px-3.5 py-1.5 text-[12px] font-medium text-[#C42B1C] hover:bg-[#FDECEA]"
              >
                拒绝
              </button>
              <button
                onClick={() =>
                  void handleRespondApproval(pendingApprovals[0].approval_id, {
                    action: "allow_once",
                  })
                }
                className="rounded-md bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white hover:bg-[#005BA9]"
              >
                仅允许本次
              </button>
              <button
                onClick={() =>
                  void handleRespondApproval(pendingApprovals[0].approval_id, {
                    action: "allow_with_lease",
                    minutes: 30,
                    include_gui: false,
                  })
                }
                className="rounded-md bg-[#0F7B5C] px-3.5 py-1.5 text-[12px] font-medium text-white hover:bg-[#0B6349]"
              >
                放行并授 30m 临时通行证
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Inbound Pairing Confirmation Modal */}
      {pendingPairings.length > 0 && (
        <div className="fixed inset-0 z-50 flex items-center justify-center bg-[#1B222C]/35 p-4 backdrop-blur-[2px]">
          <div className="fluent-modal w-full max-w-sm rounded-xl p-6 text-center">
            <h3 className="text-[15px] font-semibold text-[#1B222C]">收到配对请求</h3>
            <p className="mt-1.5 text-[12px] text-[#5B6676]">
              来自 <strong className="text-[#1B222C]">{pendingPairings[0].display_name}</strong>（
              {pendingPairings[0].remote_ip}）。请核对两台电脑显示的数字一致：
            </p>
            <div className="my-5 rounded-lg border border-[#E5E9F0] bg-[#F7F8FA] py-3 font-mono text-[28px] font-semibold tracking-[0.28em] text-[#0067C0] tabular-nums">
              {pendingPairings[0].pairing_code}
            </div>
            <div className="flex justify-center gap-2.5">
              <button
                onClick={() => void handleRespondPair(pendingPairings[0].device_id, false)}
                className="rounded-md border border-[#D3DAE4] bg-white px-4 py-2 text-[12px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
              >
                拒绝
              </button>
              <button
                onClick={() => void handleRespondPair(pendingPairings[0].device_id, true)}
                className="rounded-md bg-[#0067C0] px-4 py-2 text-[12px] font-medium text-white hover:bg-[#005BA9]"
              >
                允许连接
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Preview Modal */}
      <PreviewModal
        target={preview}
        onClose={() => setPreview(null)}
        onDownload={previewDownloadFn}
        onOpenNative={previewOpenNativeFn}
      />

      {/* Folder Diff & Incremental Sync Modal */}
      <SyncModal
        open={syncOpen}
        localLabel={
          (shares.find((s) => s.share_id === activeShareId)?.label ?? "本机") +
          (localPath ? `/${localPath}` : "")
        }
        remoteLabel={
          (remoteShares.find((s) => s.share_id === activeRemoteShareId)?.label ?? "对端") +
          (remotePath ? `/${remotePath}` : "")
        }
        loading={syncLoading}
        executing={syncExecuting}
        report={syncReport}
        onRefresh={() => void loadFolderSyncDiff()}
        onExecute={(dir) => void handleExecuteFolderSync(dir)}
        onClose={() => setSyncOpen(false)}
      />

      {/* Fullscreen Extended Display Receiver */}
      {showDisplayViewer && conn && status && (
        <DisplayViewer
          conn={conn}
          status={status.display}
          onExitFullscreen={() => {
            setViewerDismissed(true);
            setViewerForcedOpen(false);
          }}
          onStopSession={() => void handleStopDisplay()}
        />
      )}
    </div>
    </Suspense>
  );
}
