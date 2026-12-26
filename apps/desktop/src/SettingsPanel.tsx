import {
  AlertTriangle,
  Clipboard,
  Copy,
  FolderOpen,
  Image as ImageIcon,
  Keyboard,
  Minimize2,
  Monitor,
  Plus,
  Power,
  RefreshCw,
  Send,
  Trash2,
  Upload,
} from "lucide-react";
import { formatSize } from "./FileIcon";
import type {
  AutostartStatus,
  ClipboardHistoryItem,
  DaemonStatus,
  KvmConfig,
  LocalBuildView,
  LocalShareDetail,
  ScreenEdge,
  ShareSummary,
  TrustedPeerView,
} from "./types";

interface SettingsPanelProps {
  status: DaemonStatus | null;
  kvmConfig: KvmConfig | null;
  clipboardHistory: ClipboardHistoryItem[];
  quickClipText: string;
  onQuickClipTextChange: (value: string) => void;
  busy: boolean;
  trustedPeers: TrustedPeerView[];
  deviceNameDraft: string;
  onDeviceNameDraftChange: (value: string) => void;
  autostartEnabled: boolean;
  autostartSilent: boolean;
  autostartStatus: AutostartStatus | null;
  restartingDaemon: boolean;
  buildInfo: LocalBuildView | null;
  updatingPeerId: string | null;
  shares: ShareSummary[];
  localShares: LocalShareDetail[];
  onUpdateKvmConfig: (patch: Partial<KvmConfig>) => void;
  onClearClipboardHistory: () => void;
  onPushClipboardText: () => void;
  onApplyClipboardItem: (item: ClipboardHistoryItem) => void;
  onSaveDeviceName: () => void;
  onSetAutostart: (enabled: boolean, silentToTray: boolean) => void;
  onHideToTray: () => void;
  onRestartDaemon: () => void;
  onToggleAllowPeerUpdates: () => void;
  onPushPeerUpdate: (peer: TrustedPeerView) => void;
  onOpenAddShare: () => void;
  onToggleManage: (share: ShareSummary) => void;
  onRemoveShare: (shareId: string) => void;
}

export function SettingsPanel({
  status,
  kvmConfig,
  clipboardHistory,
  quickClipText,
  onQuickClipTextChange,
  busy,
  trustedPeers,
  deviceNameDraft,
  onDeviceNameDraftChange,
  autostartEnabled,
  autostartSilent,
  autostartStatus,
  restartingDaemon,
  buildInfo,
  updatingPeerId,
  shares,
  localShares,
  onUpdateKvmConfig,
  onClearClipboardHistory,
  onPushClipboardText,
  onApplyClipboardItem,
  onSaveDeviceName,
  onSetAutostart,
  onHideToTray,
  onRestartDaemon,
  onToggleAllowPeerUpdates,
  onPushPeerUpdate,
  onOpenAddShare,
  onToggleManage,
  onRemoveShare,
}: SettingsPanelProps) {
  return (
    <main className="mx-auto flex w-full max-w-3xl flex-1 flex-col gap-6 overflow-y-auto px-8 py-7">
      <div>
        <h2 className="text-[20px] font-semibold text-[#1B222C]">设置</h2>
        <p className="mt-1 text-[13px] text-[#5B6676]">
          配置键鼠跨屏位置、剪贴板共享以及本机共享目录权限。
        </p>
      </div>

      {/* Visual KVM Edge Config */}
      <section>
        <h3 className="mb-2.5 flex items-center gap-1.5 text-[13px] font-semibold text-[#1B222C]">
          <Keyboard className="h-4 w-4 text-[#0067C0]" />
          键鼠跨屏布局
        </h3>
        <div className="fluent-card rounded-xl p-5">
          <p className="text-[12px] text-[#5B6676]">选择对端电脑相对于本机屏幕的位置：</p>
          {kvmConfig && (
            <div className="mx-auto mt-4 grid max-w-sm grid-cols-3 items-center justify-items-center gap-2">
              <div />
              {(["top"] as ScreenEdge[]).map((edge) => (
                <button
                  key={edge}
                  onClick={() => onUpdateKvmConfig({ peer_edge: edge })}
                  className={`w-28 rounded-lg border py-2 text-[12px] font-medium transition ${
                    kvmConfig.peer_edge === edge
                      ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                      : "border-[#E5E9F0] bg-[#FAFBFD] text-[#5B6676] hover:border-[#CBD3DE]"
                  }`}
                >
                  上方
                </button>
              ))}
              <div />
              <button
                onClick={() => onUpdateKvmConfig({ peer_edge: "left" })}
                className={`w-28 rounded-lg border py-4 text-[12px] font-medium transition ${
                  kvmConfig.peer_edge === "left"
                    ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                    : "border-[#E5E9F0] bg-[#FAFBFD] text-[#5B6676] hover:border-[#CBD3DE]"
                }`}
              >
                左侧
              </button>
              <div className="flex w-28 flex-col items-center justify-center rounded-lg border-2 border-[#1B222C]/80 bg-white py-3 text-[12px] font-semibold text-[#1B222C]">
                <Monitor className="mb-1 h-4 w-4 text-[#0067C0]" />
                本机
              </div>
              <button
                onClick={() => onUpdateKvmConfig({ peer_edge: "right" })}
                className={`w-28 rounded-lg border py-4 text-[12px] font-medium transition ${
                  kvmConfig.peer_edge === "right"
                    ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                    : "border-[#E5E9F0] bg-[#FAFBFD] text-[#5B6676] hover:border-[#CBD3DE]"
                }`}
              >
                右侧
              </button>
              <div />
              <button
                onClick={() => onUpdateKvmConfig({ peer_edge: "bottom" })}
                className={`w-28 rounded-lg border py-2 text-[12px] font-medium transition ${
                  kvmConfig.peer_edge === "bottom"
                    ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                    : "border-[#E5E9F0] bg-[#FAFBFD] text-[#5B6676] hover:border-[#CBD3DE]"
                }`}
              >
                下方
              </button>
              <div />
            </div>
          )}

          {kvmConfig && (
            <div className="mt-5 divide-y divide-[#F0F2F6] border-t border-[#F0F2F6] pt-2">
              <div className="flex items-center justify-between py-3">
                <div>
                  <p className="text-[13px] font-medium text-[#1B222C]">双向同步文本剪贴板</p>
                  <p className="text-[12px] text-[#8792A2]">
                    在一台电脑复制文字，另一台电脑直接粘贴
                  </p>
                </div>
                <button
                  onClick={() =>
                    onUpdateKvmConfig({
                      sync_clipboard_text: !kvmConfig.sync_clipboard_text,
                    })
                  }
                  className={`relative h-5 w-10 rounded-full transition ${
                    kvmConfig.sync_clipboard_text ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
                  }`}
                >
                  <span
                    className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                      kvmConfig.sync_clipboard_text ? "left-[22px]" : "left-0.5"
                    }`}
                  />
                </button>
              </div>

              <div className="flex items-center justify-between py-3">
                <div>
                  <p className="text-[13px] font-medium text-[#1B222C]">双向同步剪贴板图片（截图）</p>
                  <p className="text-[12px] text-[#8792A2]">
                    支持高分屏截图无损跨机粘贴 · 边缘自动滑回本机 · 紧急释放{" "}
                    <span className="font-mono text-[#5B6676]">Ctrl+Alt+Shift+Q</span>
                  </p>
                </div>
                <button
                  onClick={() =>
                    onUpdateKvmConfig({
                      sync_clipboard_images: !kvmConfig.sync_clipboard_images,
                    })
                  }
                  className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                    kvmConfig.sync_clipboard_images ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
                  }`}
                >
                  <span
                    className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                      kvmConfig.sync_clipboard_images ? "left-[22px]" : "left-0.5"
                    }`}
                  />
                </button>
              </div>

              <div className="flex items-center justify-between py-3">
                <div>
                  <p className="text-[13px] font-medium text-[#1B222C]">角落防误触死区</p>
                  <p className="text-[12px] text-[#8792A2]">
                    点击窗口右上角关闭按钮或任务栏角落时，避免光标意外穿屏
                  </p>
                </div>
                <select
                  value={kvmConfig.corner_deadzone_px ?? 48}
                  onChange={(e) =>
                    onUpdateKvmConfig({ corner_deadzone_px: Number(e.target.value) })
                  }
                  className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] text-[#1B222C] tabular-nums focus:border-[#0067C0] focus:outline-none"
                >
                  <option value={0}>关闭 (0 px)</option>
                  <option value={32}>轻度 (32 px)</option>
                  <option value={48}>推荐 (48 px)</option>
                  <option value={96}>宽容 (96 px)</option>
                </select>
              </div>

              <div className="flex items-center justify-between py-3">
                <div>
                  <p className="text-[13px] font-medium text-[#1B222C]">边缘穿越延迟</p>
                  <p className="text-[12px] text-[#8792A2]">
                    光标贴边停留指定毫秒后再穿越到对端屏幕
                  </p>
                </div>
                <select
                  value={kvmConfig.switch_delay_ms ?? 0}
                  onChange={(e) =>
                    onUpdateKvmConfig({ switch_delay_ms: Number(e.target.value) })
                  }
                  className="rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] text-[#1B222C] tabular-nums focus:border-[#0067C0] focus:outline-none"
                >
                  <option value={0}>即时穿越 (0 ms)</option>
                  <option value={80}>轻停顿 (80 ms)</option>
                  <option value={150}>防误触 (150 ms)</option>
                  <option value={250}>长停顿 (250 ms)</option>
                </select>
              </div>

              <div className="flex items-center justify-between py-3">
                <div>
                  <p className="text-[13px] font-medium text-[#1B222C]">断线自动重连</p>
                  <p className="text-[12px] text-[#8792A2]">
                    网线热插拔或对端重启后自动恢复跨屏连接（最多重试 12 次）
                  </p>
                </div>
                <button
                  onClick={() =>
                    onUpdateKvmConfig({
                      auto_reconnect: !(kvmConfig.auto_reconnect ?? true),
                    })
                  }
                  className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                    (kvmConfig.auto_reconnect ?? true) ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
                  }`}
                >
                  <span
                    className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                      (kvmConfig.auto_reconnect ?? true) ? "left-[22px]" : "left-0.5"
                    }`}
                  />
                </button>
              </div>
            </div>
          )}
        </div>
      </section>

      {/* Clipboard Quick Push & Sync History */}
      <section>
        <div className="mb-2.5 flex items-center justify-between">
          <h3 className="flex items-center gap-1.5 text-[13px] font-semibold text-[#1B222C]">
            <Clipboard className="h-4 w-4 text-[#0067C0]" />
            跨机文本快传 & 剪贴板历史（最近 {clipboardHistory.length} 条）
          </h3>
          {clipboardHistory.length > 0 && (
            <button
              onClick={onClearClipboardHistory}
              className="text-[12px] text-[#5B6676] hover:text-[#C42B1C]"
            >
              清空历史
            </button>
          )}
        </div>
        <div className="fluent-card mb-3 flex items-center gap-2 rounded-xl p-3">
          <input
            type="text"
            value={quickClipText}
            onChange={(e) => onQuickClipTextChange(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && quickClipText.trim()) {
                onPushClipboardText();
              }
            }}
            placeholder="无需开启 KVM，直接输入网址/命令/文字一键发送到对端剪贴板…"
            className="min-w-0 flex-1 rounded-md border border-[#D3DAE4] bg-[#FAFBFD] px-3 py-1.5 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:bg-white focus:outline-none"
          />
          <button
            onClick={onPushClipboardText}
            disabled={busy || !quickClipText.trim() || trustedPeers.length === 0}
            className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white transition hover:bg-[#005BA9] disabled:opacity-40"
          >
            <Send className="h-3.5 w-3.5 shrink-0" />
            发送到对端
          </button>
        </div>
        <div className="fluent-card divide-y divide-[#F0F2F6] overflow-hidden rounded-xl">
          {clipboardHistory.length === 0 ? (
            <p className="px-5 py-5 text-center text-[12px] text-[#8792A2]">
              开启键鼠跨屏后，双机之间复制同步的文字与截图会记录在这里，方便一键取回。
            </p>
          ) : (
            clipboardHistory.slice(0, 10).map((item) => (
              <div key={item.id} className="flex items-center justify-between gap-3 px-5 py-3">
                <div className="flex min-w-0 items-center gap-2.5">
                  <div
                    className={`flex h-7 w-7 shrink-0 items-center justify-center rounded-md ${
                      item.kind === "image"
                        ? "bg-[#F2EEFF] text-[#6B4EFF]"
                        : "bg-[#EBF3FC] text-[#0067C0]"
                    }`}
                  >
                    {item.kind === "image" ? (
                      <ImageIcon className="h-3.5 w-3.5" />
                    ) : (
                      <Clipboard className="h-3.5 w-3.5" />
                    )}
                  </div>
                  <div className="min-w-0">
                    <p className="truncate text-[12px] font-medium text-[#1B222C]">
                      {item.preview}
                    </p>
                    <p className="text-[11px] text-[#8792A2]">
                      {item.direction === "sent" ? "发送至" : "来自"} {item.peer_name}
                    </p>
                  </div>
                </div>
                <button
                  onClick={() => onApplyClipboardItem(item)}
                  className="inline-flex shrink-0 items-center gap-1 whitespace-nowrap rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[11px] font-medium text-[#1B222C] hover:bg-[#EBF3FC] hover:text-[#0067C0]"
                >
                  <Copy className="h-3 w-3 shrink-0" />
                  复制
                </button>
              </div>
            ))
          )}
        </div>
      </section>

      {/* System & Startup */}
      <section>
        <h3 className="mb-2.5 flex items-center gap-1.5 text-[13px] font-semibold text-[#1B222C]">
          <Power className="h-4 w-4 text-[#0067C0]" />
          系统与启动
        </h3>
        <div className="fluent-card divide-y divide-[#F0F2F6] rounded-xl px-5">
          <div className="flex flex-wrap items-center justify-between gap-3 py-3.5">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">本机显示名称</p>
              <p className="text-[12px] text-[#8792A2]">
                在对端电脑发现列表、顶部双机桥接栏和扩展副屏状态栏中显示
              </p>
            </div>
            <div className="flex items-center gap-2">
              <input
                type="text"
                value={deviceNameDraft}
                onChange={(e) => onDeviceNameDraftChange(e.target.value)}
                maxLength={48}
                className="w-44 rounded-md border border-[#D3DAE4] bg-white px-2.5 py-1 text-[12px] text-[#1B222C] focus:border-[#0067C0] focus:outline-none"
              />
              <button
                onClick={onSaveDeviceName}
                disabled={
                  !deviceNameDraft.trim() || deviceNameDraft.trim() === status?.peer.display_name
                }
                className="rounded-md bg-[#0067C0] px-3 py-1 text-[12px] font-medium text-white hover:bg-[#005BA9] disabled:opacity-40"
              >
                保存
              </button>
            </div>
          </div>
          <div className="flex items-center justify-between gap-3 py-3.5">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">
                开机自动启动 LinkDesk（当前用户）
              </p>
              <p className="text-[12px] text-[#8792A2]">
                写入当前用户登录项，无需管理员权限；开机自动拉起后台服务保持双机直连与 MCP 待命
              </p>
            </div>
            <button
              onClick={() => onSetAutostart(!autostartEnabled, autostartSilent)}
              className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                autostartEnabled ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
              }`}
            >
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                  autostartEnabled ? "left-[22px]" : "left-0.5"
                }`}
              />
            </button>
          </div>

          {autostartEnabled && (
            <div className="flex flex-wrap items-center justify-between gap-3 py-3.5">
              <div>
                <p className="text-[13px] font-medium text-[#1B222C]">
                  开机静默常驻系统托盘（不弹出主窗口）
                </p>
                <p className="text-[12px] text-[#8792A2]">
                  启动时附加{" "}
                  <code className="rounded bg-[#F0F3F7] px-1 py-0.5 font-mono text-[11px]">
                    --minimized
                  </code>
                  ，无白屏闪烁；双击桌面图标或点击右下角托盘即可瞬间唤起
                </p>
                {autostartStatus && !autostartStatus.path_matches && (
                  <div className="mt-2 flex flex-wrap items-center gap-2 rounded-md bg-[#FEF4E5] px-2.5 py-1.5 text-[11px] text-[#9A5B00]">
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0" />
                    <span>检测到自启路径与当前程序位置不一致，建议一键修复。</span>
                    <button
                      onClick={() => onSetAutostart(true, autostartSilent)}
                      className="rounded bg-[#9A5B00] px-2 py-0.5 font-medium text-white hover:bg-[#7E4A00]"
                    >
                      修复自启路径
                    </button>
                  </div>
                )}
              </div>
              <button
                onClick={() => onSetAutostart(true, !autostartSilent)}
                className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                  autostartSilent ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
                }`}
              >
                <span
                  className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                    autostartSilent ? "left-[22px]" : "left-0.5"
                  }`}
                />
              </button>
            </div>
          )}

          <div className="flex flex-wrap items-center justify-between gap-3 py-3.5">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">托盘常驻与后台服务控制</p>
              <p className="text-[12px] text-[#8792A2]">
                关闭窗口自动缩入右下角托盘（右键支持跨屏指针锁定、Agent 急停、重启后台与彻底退出）
              </p>
            </div>
            <div className="flex items-center gap-2">
              <button
                onClick={onHideToTray}
                className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] hover:bg-[#F0F3F7]"
              >
                <Minimize2 className="h-3.5 w-3.5 shrink-0" />
                最小化到托盘
              </button>
              <button
                onClick={onRestartDaemon}
                disabled={restartingDaemon}
                className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] hover:bg-[#F0F3F7] disabled:opacity-50"
              >
                <RefreshCw
                  className={`h-3.5 w-3.5 shrink-0 ${restartingDaemon ? "animate-spin" : ""}`}
                />
                {restartingDaemon ? "重启中…" : "重启后台服务"}
              </button>
            </div>
          </div>
        </div>
      </section>

      {/* Peer Hot Self-Update & Version Alignment */}
      <section>
        <h3 className="mb-2.5 flex items-center gap-1.5 text-[13px] font-semibold text-[#1B222C]">
          <Upload className="h-4 w-4 text-[#0067C0]" />
          双机版本对齐与一键热更新
        </h3>
        <div className="fluent-card divide-y divide-[#F0F2F6] rounded-xl px-5">
          <div className="flex flex-wrap items-center justify-between gap-3 py-3.5">
            <div>
              <div className="flex flex-wrap items-center gap-2">
                <p className="text-[13px] font-medium text-[#1B222C]">
                  本机版本 v{buildInfo?.app_version ?? "0.1.0"}
                </p>
                {buildInfo?.build_fingerprint && (
                  <span className="rounded bg-[#EBF3FC] px-2 py-0.5 font-mono text-[11px] font-medium text-[#0067C0]">
                    #{buildInfo.build_fingerprint}
                  </span>
                )}
                {buildInfo?.pid && (
                  <span className="rounded bg-[#F0F3F7] px-2 py-0.5 font-mono text-[11px] text-[#5B6676]">
                    Daemon PID {buildInfo.pid}
                  </span>
                )}
              </div>
              <p className="mt-0.5 text-[12px] text-[#8792A2]">
                {buildInfo?.can_push_update
                  ? `可推送完整 Release 更新包（daemon ${formatSize(buildInfo.daemon_size)} + desktop ${formatSize(buildInfo.desktop_size ?? 0)}），经现有 TLS 1.3 加密通道直传并校验 SHA-256`
                  : "未在同级目录同时检测到 daemon 与 desktop 二进制，暂不可向外推送热更新"}
              </p>
            </div>
          </div>

          <div className="flex items-center justify-between gap-3 py-3.5">
            <div>
              <p className="text-[13px] font-medium text-[#1B222C]">
                允许已配对设备向本机推送一键热更新
              </p>
              <p className="text-[12px] text-[#8792A2]">
                仅接受已通过 6 位码配对的信任设备；自动校验 SHA-256 与 Windows PE 头，并在替换时安全避开占用的 MCP 进程
              </p>
            </div>
            <button
              onClick={onToggleAllowPeerUpdates}
              disabled={!buildInfo}
              className={`relative h-5 w-10 shrink-0 rounded-full transition ${
                buildInfo?.allow_peer_updates ? "bg-[#0067C0]" : "bg-[#CBD3DE]"
              }`}
            >
              <span
                className={`absolute top-0.5 h-4 w-4 rounded-full bg-white shadow transition-transform ${
                  buildInfo?.allow_peer_updates ? "left-[22px]" : "left-0.5"
                }`}
              />
            </button>
          </div>

          <div className="py-3.5">
            <p className="mb-2 text-[12px] font-medium text-[#5B6676]">已配对设备版本状态</p>
            {trustedPeers.length === 0 ? (
              <p className="text-[12px] text-[#8792A2]">暂无已配对设备。</p>
            ) : (
              <div className="space-y-2">
                {trustedPeers.map((tp) => {
                  const localFp = buildInfo?.build_fingerprint ?? "";
                  const peerFp = tp.build_fingerprint ?? "";
                  const synced = Boolean(tp.online && localFp && peerFp && localFp === peerFp);
                  const isPushing = updatingPeerId === tp.device_id;
                  return (
                    <div
                      key={tp.device_id}
                      className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-[#E5E9F0] bg-[#F8FAFC] px-3.5 py-2.5"
                    >
                      <div className="min-w-0">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-[12.5px] font-semibold text-[#1B222C]">
                            {tp.display_name}
                          </span>
                          <span
                            className={`rounded-full px-2 py-0.5 text-[10.5px] font-medium ${
                              tp.online
                                ? synced
                                  ? "bg-[#E9F6F1] text-[#0F7B5C]"
                                  : "bg-[#FEF4E5] text-[#9A5B00]"
                                : "bg-[#EEF1F5] text-[#5B6676]"
                            }`}
                          >
                            {!tp.online
                              ? "离线"
                              : synced
                                ? `版本已对齐 (#${peerFp.slice(0, 8)})`
                                : peerFp
                                  ? `版本不一致 (#${peerFp.slice(0, 8)})`
                                  : "旧版本（需先 update.ps1 一次）"}
                          </span>
                        </div>
                        <p className="mt-0.5 text-[11px] text-[#8792A2] tabular-nums">
                          {tp.last_known_ip ?? "等待发现"}
                        </p>
                      </div>
                      <button
                        onClick={() => onPushPeerUpdate(tp)}
                        disabled={!tp.online || !buildInfo?.can_push_update || updatingPeerId !== null}
                        className={`inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md px-3 py-1.5 text-[12px] font-medium transition disabled:opacity-40 ${
                          tp.online && !synced
                            ? "bg-[#0067C0] text-white hover:bg-[#005BA9]"
                            : "border border-[#D3DAE4] bg-white text-[#323C4B] hover:bg-[#F0F3F7]"
                        }`}
                      >
                        <Upload className={`h-3.5 w-3.5 shrink-0 ${isPushing ? "animate-bounce" : ""}`} />
                        {isPushing ? "推送校验中…" : "推送本机版本到对端"}
                      </button>
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </div>
      </section>

      {/* Shared Folder Permissions */}
      <section>
        <div className="mb-2.5 flex items-center justify-between">
          <h3 className="flex items-center gap-1.5 text-[13px] font-semibold text-[#1B222C]">
            <FolderOpen className="h-4 w-4 text-[#0067C0]" />
            本机共享目录权限
          </h3>
          <button
            onClick={onOpenAddShare}
            className="inline-flex items-center gap-1 text-[12px] font-medium text-[#0067C0] hover:underline"
          >
            <Plus className="h-3.5 w-3.5" />
            添加目录
          </button>
        </div>
        <div className="fluent-card divide-y divide-[#F0F2F6] overflow-hidden rounded-xl">
          {shares.length === 0 ? (
            <p className="px-5 py-6 text-center text-[13px] text-[#8792A2]">
              尚未添加任何共享目录。未授权的盘符和文件不会对外暴露。
            </p>
          ) : (
            shares.map((sh) => {
              const detail = localShares.find((d) => d.share_id === sh.share_id);
              return (
                <div key={sh.share_id} className="flex items-center justify-between gap-3 px-5 py-3.5">
                  <div className="min-w-0">
                    <p className="text-[13px] font-medium text-[#1B222C]">{sh.label}</p>
                    {detail?.root_path && (
                      <p className="mt-0.5 truncate font-mono text-[11px] text-[#5B6676]">
                        {detail.root_path}
                      </p>
                    )}
                    <p className="text-[12px] text-[#8792A2]">
                      {sh.permissions.allow_manage
                        ? "可浏览、下载、上传、重命名与删除"
                        : "可浏览、下载与上传（禁止删除与重命名）"}
                    </p>
                  </div>
                  <div className="flex shrink-0 items-center gap-3">
                    <button
                      onClick={() => onToggleManage(sh)}
                      className={`whitespace-nowrap rounded-md px-2.5 py-1 text-[12px] font-medium transition ${
                        sh.permissions.allow_manage
                          ? "bg-[#FEF4E5] text-[#9A5B00]"
                          : "bg-[#F0F3F7] text-[#5B6676] hover:bg-[#E5E9F0]"
                      }`}
                    >
                      {sh.permissions.allow_manage ? "允许管理" : "保护模式"}
                    </button>
                    <button
                      onClick={() => onRemoveShare(sh.share_id)}
                      title="移除共享"
                      className="rounded-md p-1.5 text-[#8792A2] hover:bg-[#FDECEA] hover:text-[#C42B1C]"
                    >
                      <Trash2 className="h-4 w-4" />
                    </button>
                  </div>
                </div>
              );
            })
          )}
        </div>
      </section>
    </main>
  );
}
