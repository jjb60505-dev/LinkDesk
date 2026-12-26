import { useEffect, useState } from "react";
import { Download, ExternalLink, FileText, X } from "lucide-react";
import { formatSize } from "./FileIcon";
import type { PreviewTarget } from "./types";

interface PreviewModalProps {
  target: PreviewTarget | null;
  onClose: () => void;
  onDownload?: () => void;
  onOpenNative?: () => void;
}

function isTextMime(mime: string | null): boolean {
  if (!mime) return false;
  return mime.startsWith("text/") || mime === "application/json";
}

export function PreviewModal({
  target,
  onClose,
  onDownload,
  onOpenNative,
}: PreviewModalProps) {
  const [textContent, setTextContent] = useState<string | null>(null);
  const [textError, setTextError] = useState<string | null>(null);

  useEffect(() => {
    if (!target) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, target]);

  useEffect(() => {
    if (!target || !isTextMime(target.mime)) {
      setTextContent(null);
      setTextError(null);
      return;
    }
    const ctrl = new AbortController();
    setTextContent(null);
    setTextError(null);
    fetch(target.url, { signal: ctrl.signal })
      .then(async (res) => {
        if (!res.ok) throw new Error(`预览加载失败 (${res.status})`);
        const raw = await res.text();
        setTextContent(
          raw.length > 200_000
            ? `${raw.slice(0, 200_000)}\n\n（内容过长已截断，请下载查看完整文件）`
            : raw,
        );
      })
      .catch((err) => {
        if (err.name !== "AbortError") {
          setTextError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => ctrl.abort();
  }, [target]);

  if (!target) return null;

  const mime = target.mime ?? "";

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-[#1B222C]/35 p-6 backdrop-blur-[2px]"
      onClick={onClose}
    >
      <div
        className="fluent-modal flex max-h-[88vh] w-full max-w-4xl flex-col overflow-hidden rounded-xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center justify-between border-b border-[#E5E9F0] bg-white px-5 py-3.5">
          <div className="min-w-0">
            <h3 className="truncate text-[14px] font-semibold text-[#1B222C]">{target.title}</h3>
            <p className="mt-0.5 text-[12px] text-[#5B6676] tabular-nums">
              {target.sourceLabel} · {formatSize(target.size)}
            </p>
          </div>
          <div className="flex items-center gap-2">
            {onOpenNative && (
              <button
                onClick={onOpenNative}
                className="inline-flex items-center gap-1.5 rounded-md border border-[#D3DAE4] bg-white px-3 py-1.5 text-[12px] font-medium text-[#1B222C] transition hover:bg-[#F0F3F7]"
              >
                <ExternalLink className="h-3.5 w-3.5" />
                用本机应用打开
              </button>
            )}
            {onDownload && (
              <button
                onClick={onDownload}
                className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-3 py-1.5 text-[12px] font-medium text-white transition hover:bg-[#005BA9]"
              >
                <Download className="h-3.5 w-3.5" />
                保存到本机
              </button>
            )}
            <button
              onClick={onClose}
              title="关闭 (Esc)"
              className="rounded-md p-1.5 text-[#5B6676] transition hover:bg-[#F0F3F7] hover:text-[#1B222C]"
            >
              <X className="h-4 w-4" />
            </button>
          </div>
        </div>

        <div className="flex min-h-[340px] flex-1 items-center justify-center overflow-auto bg-[#F7F8FA] p-5">
          {mime.startsWith("image/") ? (
            <img
              src={target.url}
              alt={target.title}
              className="max-h-[70vh] max-w-full rounded-lg border border-[#E5E9F0] bg-white object-contain shadow-sm"
            />
          ) : mime.startsWith("video/") ? (
            <video
              src={target.url}
              controls
              autoPlay={false}
              className="max-h-[70vh] w-full rounded-lg bg-[#11151B] shadow-sm"
            />
          ) : mime.startsWith("audio/") ? (
            <div className="fluent-card w-full max-w-md rounded-xl p-6">
              <p className="mb-3 truncate text-center text-[13px] font-medium text-[#1B222C]">
                {target.title}
              </p>
              <audio src={target.url} controls className="w-full" />
            </div>
          ) : mime === "application/pdf" ? (
            <iframe
              src={target.url}
              title={target.title}
              className="h-[72vh] w-full rounded-lg border border-[#E5E9F0] bg-white"
            />
          ) : isTextMime(mime) ? (
            textError ? (
              <p className="text-[13px] text-[#C42B1C]">{textError}</p>
            ) : textContent === null ? (
              <p className="text-[13px] text-[#5B6676]">正在加载内容…</p>
            ) : (
              <pre className="max-h-[70vh] w-full overflow-auto rounded-lg border border-[#E5E9F0] bg-white p-5 font-mono text-[12px] leading-relaxed whitespace-pre-wrap text-[#1B222C]">
                {textContent}
              </pre>
            )
          ) : (
            <div className="flex flex-col items-center gap-3 text-center">
              <div className="flex h-14 w-14 items-center justify-center rounded-xl bg-[#EBF3FC] text-[#0067C0]">
                <FileText className="h-7 w-7" strokeWidth={1.6} />
              </div>
              <p className="text-[13px] text-[#5B6676]">当前格式暂不支持直接预览，保存到本机后即可打开。</p>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
