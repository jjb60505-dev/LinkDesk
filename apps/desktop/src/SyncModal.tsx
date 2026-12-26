import { ArrowDownLeft, ArrowLeftRight, ArrowUpRight, CheckCircle2, RefreshCw, X } from "lucide-react";
import { formatSize } from "./FileIcon";
import type { FolderDiffReport, SyncDirection } from "./types";

interface SyncModalProps {
  open: boolean;
  localLabel: string;
  remoteLabel: string;
  loading: boolean;
  executing: boolean;
  report: FolderDiffReport | null;
  onRefresh: () => void;
  onExecute: (direction: SyncDirection) => void;
  onClose: () => void;
}

export function SyncModal({
  open,
  localLabel,
  remoteLabel,
  loading,
  executing,
  report,
  onRefresh,
  onExecute,
  onClose,
}: SyncModalProps) {
  if (!open) return null;

  const pushCount = report ? report.only_local.length + report.newer_local.length : 0;
  const pullCount = report ? report.only_remote.length + report.newer_remote.length : 0;
  const totalDiff = pushCount + pullCount;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[#1B222C]/35 p-5 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <div
        className="fluent-modal flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-xl"
        onClick={(e) => e.stopPropagation()}
      >
        {/* Header */}
        <div className="flex items-center justify-between border-b border-[#E5E9F0] bg-white px-5 py-4">
          <div className="min-w-0">
            <h3 className="text-[15px] font-semibold text-[#1B222C]">
              双端目录智能对比与增量同步
            </h3>
            <p className="mt-0.5 truncate text-[12px] text-[#5B6676]">
              本机 <strong className="text-[#1B222C]">{localLabel}</strong> ↔ 对端{" "}
              <strong className="text-[#1B222C]">{remoteLabel}</strong>
            </p>
          </div>
          <div className="flex items-center gap-1.5">
            <button
              onClick={onRefresh}
              disabled={loading || executing}
              title="重新扫描差异"
              className="rounded-md p-1.5 text-[#5B6676] transition hover:bg-[#F0F3F7] hover:text-[#1B222C] disabled:opacity-40"
            >
              <RefreshCw className={`h-4 w-4 ${loading ? "animate-spin" : ""}`} />
            </button>
            <button
              onClick={onClose}
              className="rounded-md p-1.5 text-[#5B6676] transition hover:bg-[#F0F3F7] hover:text-[#1B222C]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        {/* Body */}
        <div className="flex min-h-[260px] flex-1 flex-col gap-4 overflow-y-auto bg-[#F7F8FA] p-5">
          {loading || !report ? (
            <div className="flex flex-1 flex-col items-center justify-center gap-2 text-[13px] text-[#5B6676]">
              <RefreshCw className="h-6 w-6 animate-spin text-[#0067C0]" />
              <span>正在递归比对双端目录元数据…</span>
            </div>
          ) : (
            <>
              {/* Summary Metrics */}
              <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
                <div className="fluent-card rounded-lg px-3.5 py-2.5">
                  <p className="text-[11px] text-[#8792A2]">仅本机新增</p>
                  <p className="mt-0.5 text-[18px] font-semibold text-[#0067C0] tabular-nums">
                    {report.only_local.length}
                  </p>
                </div>
                <div className="fluent-card rounded-lg px-3.5 py-2.5">
                  <p className="text-[11px] text-[#8792A2]">本机较新</p>
                  <p className="mt-0.5 text-[18px] font-semibold text-[#0067C0] tabular-nums">
                    {report.newer_local.length}
                  </p>
                </div>
                <div className="fluent-card rounded-lg px-3.5 py-2.5">
                  <p className="text-[11px] text-[#8792A2]">仅对端新增</p>
                  <p className="mt-0.5 text-[18px] font-semibold text-[#0F7B5C] tabular-nums">
                    {report.only_remote.length}
                  </p>
                </div>
                <div className="fluent-card rounded-lg px-3.5 py-2.5">
                  <p className="text-[11px] text-[#8792A2]">对端较新</p>
                  <p className="mt-0.5 text-[18px] font-semibold text-[#0F7B5C] tabular-nums">
                    {report.newer_remote.length}
                  </p>
                </div>
              </div>

              {totalDiff === 0 ? (
                <div className="fluent-card flex flex-1 flex-col items-center justify-center gap-2 rounded-xl p-8 text-center">
                  <CheckCircle2 className="h-8 w-8 text-[#0F7B5C]" />
                  <p className="text-[14px] font-semibold text-[#1B222C]">两端目录已完全一致</p>
                  <p className="text-[12px] text-[#5B6676] tabular-nums">
                    共比对 {report.same_count} 个文件（本机 {formatSize(report.total_local_bytes)} · 对端{" "}
                    {formatSize(report.total_remote_bytes)}），无需传输。
                  </p>
                </div>
              ) : (
                <div className="fluent-card divide-y divide-[#F0F2F6] overflow-hidden rounded-xl">
                  {[
                    ...report.only_local.map((i) => ({ ...i, tag: "仅本机", color: "bg-[#EBF3FC] text-[#0067C0]" })),
                    ...report.newer_local.map((i) => ({ ...i, tag: "本机较新", color: "bg-[#EBF3FC] text-[#0067C0]" })),
                    ...report.only_remote.map((i) => ({ ...i, tag: "仅对端", color: "bg-[#E9F6F1] text-[#0F7B5C]" })),
                    ...report.newer_remote.map((i) => ({ ...i, tag: "对端较新", color: "bg-[#E9F6F1] text-[#0F7B5C]" })),
                  ]
                    .slice(0, 80)
                    .map((item) => (
                      <div
                        key={`${item.tag}-${item.rel_path}`}
                        className="flex items-center justify-between gap-3 px-4 py-2.5 text-[12px]"
                      >
                        <div className="flex min-w-0 items-center gap-2">
                          <span
                            className={`shrink-0 rounded-full px-2 py-0.5 text-[10px] font-medium ${item.color}`}
                          >
                            {item.tag}
                          </span>
                          <span className="truncate font-mono text-[11px] text-[#1B222C]">
                            {item.rel_path}
                          </span>
                        </div>
                        <span className="shrink-0 text-[11px] text-[#8792A2] tabular-nums">
                          {formatSize(item.local_size ?? item.remote_size ?? 0)}
                        </span>
                      </div>
                    ))}
                  {totalDiff > 80 && (
                    <p className="px-4 py-2 text-center text-[11px] text-[#8792A2]">
                      仅展示前 80 项，共 {totalDiff} 项差异文件（另跳过 {report.same_count} 个相同文件）
                    </p>
                  )}
                </div>
              )}
            </>
          )}
        </div>

        {/* Footer Actions */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[#E5E9F0] bg-white px-5 py-3.5">
          <span className="text-[11px] text-[#8792A2] tabular-nums">
            {report ? `已跳过 ${report.same_count} 个相同文件 · 不执行删除操作` : ""}
          </span>
          <div className="flex flex-wrap items-center gap-2">
            <button
              onClick={() => onExecute("push_local")}
              disabled={loading || executing || pushCount === 0}
              className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#0067C0] transition hover:bg-[#EBF3FC] disabled:opacity-40"
            >
              <ArrowUpRight className="h-3.5 w-3.5" />
              推送到对端 ({pushCount})
            </button>
            <button
              onClick={() => onExecute("pull_remote")}
              disabled={loading || executing || pullCount === 0}
              className="inline-flex items-center gap-1 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#0F7B5C] transition hover:bg-[#E9F6F1] disabled:opacity-40"
            >
              <ArrowDownLeft className="h-3.5 w-3.5" />
              拉取到本机 ({pullCount})
            </button>
            <button
              onClick={() => onExecute("bidirectional_newest")}
              disabled={loading || executing || totalDiff === 0}
              className="inline-flex items-center gap-1 rounded-md bg-[#0067C0] px-3.5 py-1.5 text-[12px] font-medium text-white shadow-xs transition hover:bg-[#005BA9] disabled:opacity-40"
            >
              <ArrowLeftRight className="h-3.5 w-3.5" />
              双向同步 ({totalDiff})
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
