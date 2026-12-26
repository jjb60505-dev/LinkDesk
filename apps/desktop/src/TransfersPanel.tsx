import { ArrowDownLeft, ArrowUpRight, CheckCircle2, Trash2, XCircle } from "lucide-react";
import { formatSize } from "./FileIcon";
import type { TransferRecord } from "./types";

interface TransfersPanelProps {
  transfers: TransferRecord[];
  onClearFinished: () => void;
  onCancelTransfer: (transferId: string) => void;
}

export function TransfersPanel({
  transfers,
  onClearFinished,
  onCancelTransfer,
}: TransfersPanelProps) {
  return (
    <main className="mx-auto flex w-full max-w-3xl flex-1 flex-col gap-5 overflow-y-auto px-8 py-7">
      <div className="flex items-end justify-between gap-4">
        <div>
          <h2 className="text-[20px] font-semibold text-[#1B222C]">传输记录</h2>
          <p className="mt-1 text-[13px] text-[#5B6676]">
            文件与文件夹通过独立千兆 TLS 1.3 通道并发传输，完成后自动完成 SHA-256 完整性校验。
          </p>
        </div>
        {transfers.some((t) => t.status !== "running") && (
          <button
            onClick={onClearFinished}
            className="inline-flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#5B6676] transition hover:bg-[#F0F3F7] hover:text-[#1B222C]"
          >
            <Trash2 className="h-3.5 w-3.5 shrink-0" />
            清空已完成
          </button>
        )}
      </div>

      <div className="fluent-card divide-y divide-[#F0F2F6] overflow-hidden rounded-xl">
        {transfers.length === 0 ? (
          <p className="px-5 py-12 text-center text-[13px] text-[#8792A2]">
            暂无传输任务。在工作台点击上传/下载、发送整个文件夹或直接拖入文件即可开始。
          </p>
        ) : (
          transfers.map((t) => {
            const pct =
              t.total_bytes > 0 ? Math.min(100, Math.round((t.bytes_done / t.total_bytes) * 100)) : 0;
            return (
              <div key={t.transfer_id} className="flex flex-col gap-2 px-5 py-3.5">
                <div className="flex items-center justify-between gap-3">
                  <div className="flex min-w-0 items-center gap-3">
                    <div
                      className={`flex h-8 w-8 shrink-0 items-center justify-center rounded-lg ${
                        t.status === "failed"
                          ? "bg-[#FDECEA] text-[#C42B1C]"
                          : t.status === "cancelled"
                            ? "bg-[#F0F3F7] text-[#8792A2]"
                            : t.direction === "upload"
                              ? "bg-[#EBF3FC] text-[#0067C0]"
                              : "bg-[#E9F6F1] text-[#0F7B5C]"
                      }`}
                    >
                      {t.direction === "upload" ? (
                        <ArrowUpRight className="h-4 w-4" />
                      ) : (
                        <ArrowDownLeft className="h-4 w-4" />
                      )}
                    </div>
                    <div className="min-w-0">
                      <p className="truncate text-[13px] font-medium text-[#1B222C]">
                        {t.file_name}
                      </p>
                      <p className="text-[12px] text-[#8792A2] tabular-nums">
                        {t.direction === "upload" ? "发送至" : "来自"} {t.peer_name} ·{" "}
                        {formatSize(t.bytes_done)} / {formatSize(t.total_bytes)}
                      </p>
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-2 text-[12px] tabular-nums">
                    {t.status === "running" && (
                      <>
                        <span className="font-medium text-[#0067C0]">
                          {pct}% · {formatSize(t.speed_bps)}/s
                        </span>
                        <button
                          onClick={() => onCancelTransfer(t.transfer_id)}
                          className="rounded-md border border-[#D3DAE4] bg-white px-2 py-0.5 text-[11px] font-medium text-[#5B6676] hover:bg-[#FDECEA] hover:text-[#C42B1C]"
                        >
                          取消
                        </button>
                      </>
                    )}
                    {t.status === "completed" && (
                      <span className="inline-flex items-center gap-1 text-[#0F7B5C]">
                        <CheckCircle2 className="h-4 w-4" />
                        已完成
                      </span>
                    )}
                    {t.status === "cancelled" && <span className="text-[#8792A2]">已取消</span>}
                    {t.status === "failed" && (
                      <span
                        title={t.error ?? "传输失败"}
                        className="inline-flex items-center gap-1 text-[#C42B1C]"
                      >
                        <XCircle className="h-4 w-4" />
                        失败
                      </span>
                    )}
                  </div>
                </div>
                {t.status === "running" && (
                  <div className="h-1.5 w-full overflow-hidden rounded-full bg-[#EBF0F5]">
                    <div
                      className="h-full rounded-full bg-[#0067C0] transition-all"
                      style={{ width: `${pct}%` }}
                    />
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </main>
  );
}
