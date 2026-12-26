import { useEffect, useMemo, useState } from "react";
import {
  ArrowDownAZ,
  ArrowUpDown,
  Check,
  ChevronRight,
  Download,
  ExternalLink,
  Eye,
  FolderDown,
  FolderPlus,
  FolderUp,
  LayoutGrid,
  List,
  Pencil,
  Plus,
  Search,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { FileGlyph, formatSize, isImageMime, isPreviewable, tileTint } from "./FileIcon";
import type { FileEntry, ShareSummary } from "./types";

type SortKey = "name" | "size" | "modified";

interface FilePaneProps {
  title: string;
  subtitle?: string;
  accent: "local" | "remote";
  shares: ShareSummary[];
  activeShareId: string | null;
  onSelectShare: (shareId: string) => void;
  path: string;
  onNavigate: (relPath: string) => void;
  entries: FileEntry[];
  viewMode: "grid" | "list";
  onChangeViewMode: (mode: "grid" | "list") => void;
  getPreviewUrl: (entry: FileEntry) => string | null;
  onPreview: (entry: FileEntry) => void;
  onOpenNative?: (entry: FileEntry) => void;
  // Local pane actions
  onAddShare?: () => void;
  onSendToPeer?: (entry: FileEntry) => void;
  onSendFolderToPeer?: (entry: FileEntry) => void;
  onBatchSendToPeer?: (entries: FileEntry[]) => void;
  canSendToPeer?: boolean;
  // Remote pane actions
  onDownload?: (entry: FileEntry) => void;
  onDownloadFolder?: (entry: FileEntry) => void;
  onBatchDownload?: (entries: FileEntry[]) => void;
  onMkdir?: () => void;
  onRename?: (entry: FileEntry) => void;
  onDelete?: (entry: FileEntry) => void;
  // Header right slot (e.g. peer switcher)
  headerExtra?: React.ReactNode;
  // Empty state override (e.g. not paired yet)
  emptyState?: React.ReactNode;
  // Drag and drop upload / cross-pane drag transfer
  dragOver?: boolean;
  onDragOver?: (e: React.DragEvent) => void;
  onDragLeave?: () => void;
  onDrop?: (e: React.DragEvent) => void;
  onDropFromOppositePane?: (entry: FileEntry) => void;
  // Optional global recursive search across the whole active share
  onGlobalSearch?: (query: string) => Promise<FileEntry[]>;
}

const LINKDESK_DRAG_MIME = "application/x-linkdesk-entry";

function parentRel(path: string): string {
  const parts = path.split("/").filter(Boolean);
  parts.pop();
  return parts.join("/");
}

function formatShortDate(iso: string | null): string {
  if (!iso) return "";
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  const pad = (n: number) => String(n).padStart(2, "0");
  return `${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(d.getHours())}:${pad(d.getMinutes())}`;
}

export function FilePane({
  title,
  subtitle,
  accent,
  shares,
  activeShareId,
  onSelectShare,
  path,
  onNavigate,
  entries,
  viewMode,
  onChangeViewMode,
  getPreviewUrl,
  onPreview,
  onOpenNative,
  onAddShare,
  onSendToPeer,
  onSendFolderToPeer,
  onBatchSendToPeer,
  canSendToPeer,
  onDownload,
  onDownloadFolder,
  onBatchDownload,
  onMkdir,
  onRename,
  onDelete,
  headerExtra,
  emptyState,
  dragOver,
  onDragOver,
  onDragLeave,
  onDrop,
  onDropFromOppositePane,
  onGlobalSearch,
}: FilePaneProps) {
  const [searchQuery, setSearchQuery] = useState("");
  const [globalSearchMode, setGlobalSearchMode] = useState(false);
  const [globalResults, setGlobalResults] = useState<FileEntry[] | null>(null);
  const [globalSearching, setGlobalSearching] = useState(false);
  const [sortBy, setSortBy] = useState<SortKey>("name");
  const [sortAsc, setSortAsc] = useState(true);
  const [selectedPaths, setSelectedPaths] = useState<Set<string>>(() => new Set());
  const [internalDragOver, setInternalDragOver] = useState(false);

  useEffect(() => {
    setGlobalResults(null);
  }, [activeShareId]);

  useEffect(() => {
    const q = searchQuery.trim();
    if (!globalSearchMode || !onGlobalSearch || !activeShareId || !q) {
      setGlobalResults(null);
      setGlobalSearching(false);
      return;
    }
    let cancelled = false;
    setGlobalSearching(true);
    const timer = window.setTimeout(() => {
      onGlobalSearch(q)
        .then((res) => {
          if (!cancelled) setGlobalResults(res);
        })
        .catch(() => {
          if (!cancelled) setGlobalResults([]);
        })
        .finally(() => {
          if (!cancelled) setGlobalSearching(false);
        });
    }, 220);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [activeShareId, globalSearchMode, onGlobalSearch, searchQuery]);

  const handlePaneDragOver = (e: React.DragEvent) => {
    if (e.dataTransfer.types.includes(LINKDESK_DRAG_MIME) && onDropFromOppositePane) {
      e.preventDefault();
      e.dataTransfer.dropEffect = "copy";
      setInternalDragOver(true);
      return;
    }
    onDragOver?.(e);
  };

  const handlePaneDragLeave = () => {
    setInternalDragOver(false);
    onDragLeave?.();
  };

  const handlePaneDrop = (e: React.DragEvent) => {
    setInternalDragOver(false);
    const raw = e.dataTransfer.getData(LINKDESK_DRAG_MIME);
    if (raw && onDropFromOppositePane) {
      e.preventDefault();
      try {
        const parsed = JSON.parse(raw) as { sourceAccent: "local" | "remote"; entry: FileEntry };
        if (parsed.sourceAccent !== accent && parsed.entry) {
          onDropFromOppositePane(parsed.entry);
        }
      } catch {
        // ignore malformed payload
      }
      return;
    }
    onDrop?.(e);
  };

  const startEntryDrag = (e: React.DragEvent, entry: FileEntry) => {
    e.dataTransfer.setData(
      LINKDESK_DRAG_MIME,
      JSON.stringify({ sourceAccent: accent, entry }),
    );
    e.dataTransfer.effectAllowed = "copy";
  };

  useEffect(() => {
    setSelectedPaths(new Set());
  }, [activeShareId, path]);

  const toggleSelect = (relPath: string) => {
    setSelectedPaths((prev) => {
      const next = new Set(prev);
      if (next.has(relPath)) next.delete(relPath);
      else next.add(relPath);
      return next;
    });
  };

  const isShowingGlobalResults = Boolean(globalSearchMode && searchQuery.trim() && globalResults !== null);

  const visibleEntries = useMemo(() => {
    const base = isShowingGlobalResults ? (globalResults ?? []) : entries;
    const q = searchQuery.trim().toLowerCase();
    const filtered =
      isShowingGlobalResults || !q
        ? base
        : base.filter((e) => e.name.toLowerCase().includes(q));

    return [...filtered].sort((a, b) => {
      if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1;
      let cmp = 0;
      if (sortBy === "size") {
        cmp = a.size - b.size;
      } else if (sortBy === "modified") {
        const ta = a.modified_at ? Date.parse(a.modified_at) : 0;
        const tb = b.modified_at ? Date.parse(b.modified_at) : 0;
        cmp = ta - tb;
      } else {
        cmp = a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });
      }
      return sortAsc ? cmp : -cmp;
    });
  }, [entries, globalResults, isShowingGlobalResults, searchQuery, sortAsc, sortBy]);

  const segments = path.split("/").filter(Boolean);
  const pillActive =
    accent === "local"
      ? "bg-[#EBF3FC] text-[#0067C0] ring-1 ring-[#0067C0]/25"
      : "bg-[#E9F6F1] text-[#0F7B5C] ring-1 ring-[#0F7B5C]/25";

  const handlePrimaryItemClick = (entry: FileEntry) => {
    if (entry.is_dir) {
      setSearchQuery("");
      onNavigate(entry.rel_path);
    } else if (isPreviewable(entry.mime_hint)) {
      onPreview(entry);
    } else if (onOpenNative) {
      onOpenNative(entry);
    }
  };

  return (
    <section
      onDragOver={handlePaneDragOver}
      onDragLeave={handlePaneDragLeave}
      onDrop={handlePaneDrop}
      className={`relative flex min-h-0 flex-1 flex-col bg-white transition-colors ${
        dragOver || internalDragOver ? "bg-[#F2F7FD]" : ""
      }`}
    >
      {/* Pane Header */}
      <div className="flex h-12 shrink-0 items-center justify-between gap-2 border-b border-[#E5E9F0] px-4">
        <div className="flex min-w-0 items-center gap-2">
          <h2 className="shrink-0 text-[13px] font-semibold text-[#1B222C]">{title}</h2>
          {subtitle && <span className="truncate text-[12px] text-[#8792A2]">{subtitle}</span>}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          {headerExtra}
          {!emptyState && activeShareId && (
            <>
              <div className="relative flex items-center">
                <Search className="pointer-events-none absolute left-2 h-3 w-3 text-[#8792A2]" />
                <input
                  type="text"
                  value={searchQuery}
                  onChange={(e) => setSearchQuery(e.target.value)}
                  placeholder={globalSearchMode ? "全目录搜索…" : "筛选当前…"}
                  className="w-24 rounded-l-md border border-[#E5E9F0] bg-[#F7F8FA] py-1 pr-5 pl-6 text-[11px] text-[#1B222C] transition focus:w-36 focus:border-[#0067C0] focus:bg-white focus:outline-none"
                />
                {searchQuery && (
                  <button
                    onClick={() => setSearchQuery("")}
                    className="absolute right-1.5 text-[#8792A2] hover:text-[#1B222C]"
                  >
                    <X className="h-3 w-3" />
                  </button>
                )}
              </div>
              {onGlobalSearch && (
                <button
                  type="button"
                  onClick={() => setGlobalSearchMode((v) => !v)}
                  title={
                    globalSearchMode
                      ? "当前为全共享目录递归搜索，点击切回当前文件夹筛选"
                      : "切换为全共享目录递归搜索（跨所有子文件夹查找）"
                  }
                  className={`-ml-1.5 rounded-r-md border border-l-0 px-1.5 py-1 text-[10px] font-medium transition ${
                    globalSearchMode
                      ? "border-[#0067C0] bg-[#EBF3FC] text-[#0067C0]"
                      : "border-[#E5E9F0] bg-[#F7F8FA] text-[#8792A2] hover:text-[#1B222C]"
                  }`}
                >
                  {globalSearchMode ? "全目录" : "当前"}
                </button>
              )}
              <div className="flex items-center rounded-md border border-[#E5E9F0] bg-[#F7F8FA]">
                <select
                  value={sortBy}
                  onChange={(e) => setSortBy(e.target.value as SortKey)}
                  title="排序字段"
                  className="bg-transparent py-1 pl-1.5 pr-1 text-[11px] text-[#5B6676] focus:outline-none"
                >
                  <option value="name">名称</option>
                  <option value="size">大小</option>
                  <option value="modified">时间</option>
                </select>
                <button
                  onClick={() => setSortAsc((v) => !v)}
                  title={sortAsc ? "当前升序，点击切换降序" : "当前降序，点击切换升序"}
                  className="border-l border-[#E5E9F0] p-1 text-[#5B6676] hover:text-[#1B222C]"
                >
                  {sortAsc ? (
                    <ArrowDownAZ className="h-3.5 w-3.5" />
                  ) : (
                    <ArrowUpDown className="h-3.5 w-3.5" />
                  )}
                </button>
              </div>
            </>
          )}
          <div className="flex items-center rounded-md border border-[#E5E9F0] bg-[#F7F8FA] p-0.5">
            <button
              onClick={() => onChangeViewMode("grid")}
              title="缩略图网格"
              className={`rounded p-1 transition ${
                viewMode === "grid"
                  ? "bg-white text-[#1B222C] shadow-xs"
                  : "text-[#8792A2] hover:text-[#1B222C]"
              }`}
            >
              <LayoutGrid className="h-3.5 w-3.5" />
            </button>
            <button
              onClick={() => onChangeViewMode("list")}
              title="列表视图"
              className={`rounded p-1 transition ${
                viewMode === "list"
                  ? "bg-white text-[#1B222C] shadow-xs"
                  : "text-[#8792A2] hover:text-[#1B222C]"
              }`}
            >
              <List className="h-3.5 w-3.5" />
            </button>
          </div>
        </div>
      </div>

      {emptyState ? (
        <div className="flex flex-1 items-center justify-center p-8">{emptyState}</div>
      ) : (
        <>
          {/* Shared Folder Pill Strip */}
          <div className="flex shrink-0 items-center gap-1.5 overflow-x-auto border-b border-[#F0F2F6] bg-[#FAFBFD] px-4 py-2">
            {shares.map((sh) => {
              const active = sh.share_id === activeShareId;
              return (
                <button
                  key={sh.share_id}
                  onClick={() => {
                    setSearchQuery("");
                    onSelectShare(sh.share_id);
                  }}
                  className={`shrink-0 rounded-md px-2.5 py-1 text-[12px] font-medium transition ${
                    active
                      ? pillActive
                      : "text-[#5B6676] hover:bg-[#EDF0F5] hover:text-[#1B222C]"
                  }`}
                >
                  {sh.label}
                </button>
              );
            })}
            {onAddShare && (
              <button
                onClick={onAddShare}
                className="inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[12px] text-[#0067C0] transition hover:bg-[#EBF3FC]"
              >
                <Plus className="h-3.5 w-3.5" />
                添加目录
              </button>
            )}
            {onMkdir && activeShareId && (
              <button
                onClick={onMkdir}
                className="ml-auto inline-flex shrink-0 items-center gap-1 rounded-md px-2 py-1 text-[12px] text-[#5B6676] transition hover:bg-[#EDF0F5] hover:text-[#1B222C]"
              >
                <FolderPlus className="h-3.5 w-3.5" />
                新建文件夹
              </button>
            )}
          </div>

          {/* Breadcrumb Strip */}
          {activeShareId && (
            <div className="flex h-8 shrink-0 items-center gap-1 border-b border-[#F0F2F6] px-4 text-[12px] text-[#5B6676]">
              <button
                onClick={() => {
                  setSearchQuery("");
                  onNavigate("");
                }}
                className="rounded px-1 py-0.5 hover:bg-[#F0F3F7] hover:text-[#1B222C]"
              >
                根目录
              </button>
              {segments.map((seg, i) => {
                const target = segments.slice(0, i + 1).join("/");
                const isLast = i === segments.length - 1;
                return (
                  <span key={target} className="flex min-w-0 items-center gap-1">
                    <ChevronRight className="h-3 w-3 shrink-0 text-[#A9B4C4]" />
                    <button
                      onClick={() => {
                        setSearchQuery("");
                        onNavigate(target);
                      }}
                      className={`truncate rounded px-1 py-0.5 hover:bg-[#F0F3F7] ${
                        isLast ? "font-medium text-[#1B222C]" : "hover:text-[#1B222C]"
                      }`}
                    >
                      {seg}
                    </button>
                  </span>
                );
              })}
              <span className="ml-auto flex items-center gap-2 text-[11px] text-[#8792A2] tabular-nums">
                {globalSearching
                  ? "全目录搜索中…"
                  : isShowingGlobalResults
                    ? `全目录命中 ${visibleEntries.length} 项`
                    : searchQuery
                      ? `匹配 ${visibleEntries.length} / ${entries.length} 项`
                      : `${entries.length} 项`}
                {path && (
                  <button
                    onClick={() => {
                      setSearchQuery("");
                      onNavigate(parentRel(path));
                    }}
                    className="text-[#5B6676] hover:text-[#1B222C]"
                  >
                    返回上一级
                  </button>
                )}
              </span>
            </div>
          )}

          {/* File Content Area */}
          <div className="min-h-0 flex-1 overflow-y-auto p-4">
            {!activeShareId ? (
              <div className="flex h-full flex-col items-center justify-center gap-3 text-center">
                <p className="text-[13px] text-[#5B6676]">
                  {shares.length === 0
                    ? accent === "local"
                      ? "还没有添加本机共享目录"
                      : "对端暂未共享任何文件夹"
                    : "请选择上方的共享目录"}
                </p>
                {onAddShare && shares.length === 0 && (
                  <button
                    onClick={onAddShare}
                    className="inline-flex items-center gap-1.5 rounded-md bg-[#0067C0] px-3.5 py-2 text-[12px] font-medium text-white transition hover:bg-[#005BA9]"
                  >
                    <Plus className="h-4 w-4" />
                    选择文件夹
                  </button>
                )}
              </div>
            ) : visibleEntries.length === 0 ? (
              <div className="flex h-full flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-[#D3DAE4] bg-[#FAFBFD] p-6 text-center">
                <p className="text-[13px] text-[#5B6676]">
                  {searchQuery
                    ? `未找到包含「${searchQuery}」的文件`
                    : accent === "remote"
                      ? "拖入文件即可高速上传到这里"
                      : "这个文件夹还是空的"}
                </p>
              </div>
            ) : viewMode === "grid" ? (
              <div className="grid grid-cols-[repeat(auto-fill,minmax(124px,1fr))] gap-3">
                {visibleEntries.map((entry) => {
                  const previewUrl =
                    !entry.is_dir && isImageMime(entry.mime_hint) ? getPreviewUrl(entry) : null;
                  const isSelected = selectedPaths.has(entry.rel_path);
                  return (
                    <div
                      key={entry.rel_path}
                      draggable
                      onDragStart={(e) => startEntryDrag(e, entry)}
                      onDoubleClick={() => handlePrimaryItemClick(entry)}
                      onClick={(e) => {
                        if (e.ctrlKey || e.metaKey || selectedPaths.size > 0) {
                          toggleSelect(entry.rel_path);
                        } else {
                          handlePrimaryItemClick(entry);
                        }
                      }}
                      className={`group relative flex cursor-pointer flex-col rounded-lg border p-2 transition ${
                        isSelected
                          ? "border-[#0067C0] bg-[#EBF3FC]/60"
                          : "border-transparent hover:border-[#E5E9F0] hover:bg-[#F7F8FA]"
                      }`}
                    >
                      {/* Thumbnail / File Tile */}
                      <div
                        className={`relative flex aspect-square w-full items-center justify-center overflow-hidden rounded-lg ${
                          previewUrl
                            ? "bg-[#F3F5F8]"
                            : tileTint(entry.name, entry.is_dir, entry.mime_hint)
                        }`}
                      >
                        <button
                          type="button"
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleSelect(entry.rel_path);
                          }}
                          title="多选"
                          className={`absolute top-1.5 left-1.5 z-10 flex h-4.5 w-4.5 items-center justify-center rounded border transition ${
                            isSelected
                              ? "border-[#0067C0] bg-[#0067C0] text-white opacity-100"
                              : "border-[#CBD3DE] bg-white/90 text-transparent opacity-0 group-hover:opacity-100"
                          }`}
                        >
                          <Check className="h-3 w-3" strokeWidth={2.5} />
                        </button>
                        {previewUrl ? (
                          <img
                            src={previewUrl}
                            alt={entry.name}
                            loading="lazy"
                            className="h-full w-full object-cover"
                          />
                        ) : (
                          <FileGlyph
                            name={entry.name}
                            isDir={entry.is_dir}
                            mime={entry.mime_hint}
                            size="lg"
                          />
                        )}

                        {/* Hover Quick Actions */}
                        <div
                          onClick={(e) => e.stopPropagation()}
                          className="absolute right-1.5 bottom-1.5 flex items-center gap-0.5 rounded-md bg-white/95 p-0.5 opacity-0 shadow-sm ring-1 ring-black/5 transition group-hover:opacity-100"
                        >
                          {entry.is_dir ? (
                            <>
                              {canSendToPeer && onSendFolderToPeer && (
                                <button
                                  onClick={() => onSendFolderToPeer(entry)}
                                  title="发送整个文件夹到对端"
                                  className="rounded p-1 text-[#0067C0] hover:bg-[#EBF3FC]"
                                >
                                  <FolderUp className="h-3.5 w-3.5" />
                                </button>
                              )}
                              {onDownloadFolder && (
                                <button
                                  onClick={() => onDownloadFolder(entry)}
                                  title="下载整个文件夹到本机"
                                  className="rounded p-1 text-[#0F7B5C] hover:bg-[#E9F6F1]"
                                >
                                  <FolderDown className="h-3.5 w-3.5" />
                                </button>
                              )}
                              {onRename && (
                                <button
                                  onClick={() => onRename(entry)}
                                  title="重命名"
                                  className="rounded p-1 text-[#5B6676] hover:bg-[#F0F3F7]"
                                >
                                  <Pencil className="h-3 w-3" />
                                </button>
                              )}
                              {onDelete && (
                                <button
                                  onClick={() => onDelete(entry)}
                                  title="删除"
                                  className="rounded p-1 text-[#C42B1C] hover:bg-[#FDECEA]"
                                >
                                  <Trash2 className="h-3 w-3" />
                                </button>
                              )}
                            </>
                          ) : (
                            <>
                              {onOpenNative && (
                                <button
                                  onClick={() => onOpenNative(entry)}
                                  title="用本机默认应用打开（如 Word / PPT）"
                                  className="rounded p-1 text-[#1B222C] hover:bg-[#EDF0F5]"
                                >
                                  <ExternalLink className="h-3.5 w-3.5" />
                                </button>
                              )}
                              {canSendToPeer && onSendToPeer && (
                                <button
                                  onClick={() => onSendToPeer(entry)}
                                  title="发送到对端"
                                  className="rounded p-1 text-[#0067C0] hover:bg-[#EBF3FC]"
                                >
                                  <Upload className="h-3.5 w-3.5" />
                                </button>
                              )}
                              {onDownload && (
                                <button
                                  onClick={() => onDownload(entry)}
                                  title="保存到本机"
                                  className="rounded p-1 text-[#0F7B5C] hover:bg-[#E9F6F1]"
                                >
                                  <Download className="h-3.5 w-3.5" />
                                </button>
                              )}
                              {onRename && (
                                <button
                                  onClick={() => onRename(entry)}
                                  title="重命名"
                                  className="rounded p-1 text-[#5B6676] hover:bg-[#F0F3F7]"
                                >
                                  <Pencil className="h-3 w-3" />
                                </button>
                              )}
                              {onDelete && (
                                <button
                                  onClick={() => onDelete(entry)}
                                  title="删除"
                                  className="rounded p-1 text-[#C42B1C] hover:bg-[#FDECEA]"
                                >
                                  <Trash2 className="h-3 w-3" />
                                </button>
                              )}
                            </>
                          )}
                        </div>
                      </div>

                      <span
                        title={entry.rel_path}
                        className="mt-2 line-clamp-2 text-center text-[12px] leading-snug text-[#1B222C]"
                      >
                        {entry.name}
                      </span>
                      {isShowingGlobalResults && parentRel(entry.rel_path) && (
                        <span
                          title={parentRel(entry.rel_path)}
                          className="truncate text-center text-[10px] text-[#0067C0]/80"
                        >
                          {parentRel(entry.rel_path)}
                        </span>
                      )}
                      <span className="mt-0.5 text-center text-[11px] text-[#8792A2] tabular-nums">
                        {entry.is_dir ? "文件夹" : formatSize(entry.size)}
                      </span>
                    </div>
                  );
                })}
              </div>
            ) : (
              <div className="divide-y divide-[#F0F2F6]">
                {visibleEntries.map((entry) => {
                  const isSelected = selectedPaths.has(entry.rel_path);
                  return (
                    <div
                      key={entry.rel_path}
                      draggable
                      onDragStart={(e) => startEntryDrag(e, entry)}
                      className={`group flex items-center justify-between gap-2 rounded-md px-2 py-2 transition ${
                        isSelected ? "bg-[#EBF3FC]/70" : "hover:bg-[#F7F8FA]"
                      }`}
                    >
                      <button
                        type="button"
                        onClick={() => toggleSelect(entry.rel_path)}
                        title="多选"
                        className={`flex h-4 w-4 shrink-0 items-center justify-center rounded border transition ${
                          isSelected
                            ? "border-[#0067C0] bg-[#0067C0] text-white"
                            : "border-[#CBD3DE] bg-white text-transparent opacity-0 group-hover:opacity-100"
                        }`}
                      >
                        <Check className="h-3 w-3" strokeWidth={2.5} />
                      </button>
                      <button
                        onClick={(e) => {
                          if (e.ctrlKey || e.metaKey || selectedPaths.size > 0) {
                            toggleSelect(entry.rel_path);
                          } else {
                            handlePrimaryItemClick(entry);
                          }
                        }}
                        className="flex min-w-0 flex-1 items-center gap-2.5 text-left"
                      >
                        <FileGlyph name={entry.name} isDir={entry.is_dir} mime={entry.mime_hint} />
                        <div className="min-w-0">
                          <span className="block truncate text-[13px] text-[#1B222C]">{entry.name}</span>
                          {isShowingGlobalResults && parentRel(entry.rel_path) && (
                            <span className="block truncate text-[10px] text-[#0067C0]/80">
                              {parentRel(entry.rel_path)}
                            </span>
                          )}
                        </div>
                      </button>

                    <div className="flex shrink-0 items-center gap-1">
                      {!entry.is_dir && isPreviewable(entry.mime_hint) && (
                        <button
                          onClick={() => onPreview(entry)}
                          title="内置预览"
                          className="rounded p-1.5 text-[#5B6676] opacity-0 transition hover:bg-[#EDF0F5] hover:text-[#1B222C] group-hover:opacity-100"
                        >
                          <Eye className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {!entry.is_dir && onOpenNative && (
                        <button
                          onClick={() => onOpenNative(entry)}
                          title="用本机默认应用打开"
                          className="rounded p-1.5 text-[#1B222C] opacity-0 transition hover:bg-[#EDF0F5] group-hover:opacity-100"
                        >
                          <ExternalLink className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {entry.is_dir && canSendToPeer && onSendFolderToPeer && (
                        <button
                          onClick={() => onSendFolderToPeer(entry)}
                          title="发送整个文件夹到对端"
                          className="rounded p-1.5 text-[#0067C0] opacity-0 transition hover:bg-[#EBF3FC] group-hover:opacity-100"
                        >
                          <FolderUp className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {entry.is_dir && onDownloadFolder && (
                        <button
                          onClick={() => onDownloadFolder(entry)}
                          title="下载整个文件夹到本机"
                          className="rounded p-1.5 text-[#0F7B5C] opacity-0 transition hover:bg-[#E9F6F1] group-hover:opacity-100"
                        >
                          <FolderDown className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {!entry.is_dir && canSendToPeer && onSendToPeer && (
                        <button
                          onClick={() => onSendToPeer(entry)}
                          title="发送到对端"
                          className="rounded p-1.5 text-[#0067C0] opacity-0 transition hover:bg-[#EBF3FC] group-hover:opacity-100"
                        >
                          <Upload className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {!entry.is_dir && onDownload && (
                        <button
                          onClick={() => onDownload(entry)}
                          title="保存到本机"
                          className="rounded p-1.5 text-[#0F7B5C] opacity-0 transition hover:bg-[#E9F6F1] group-hover:opacity-100"
                        >
                          <Download className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {onRename && (
                        <button
                          onClick={() => onRename(entry)}
                          title="重命名"
                          className="rounded p-1.5 text-[#5B6676] opacity-0 transition hover:bg-[#EDF0F5] group-hover:opacity-100"
                        >
                          <Pencil className="h-3.5 w-3.5" />
                        </button>
                      )}
                      {onDelete && (
                        <button
                          onClick={() => onDelete(entry)}
                          title="删除"
                          className="rounded p-1.5 text-[#C42B1C] opacity-0 transition hover:bg-[#FDECEA] group-hover:opacity-100"
                        >
                          <Trash2 className="h-3.5 w-3.5" />
                        </button>
                      )}
                      <span className="hidden w-24 text-right text-[11px] text-[#A9B4C4] tabular-nums xl:inline">
                        {formatShortDate(entry.modified_at)}
                      </span>
                      <span className="w-18 text-right text-[12px] text-[#8792A2] tabular-nums">
                        {entry.is_dir ? "文件夹" : formatSize(entry.size)}
                      </span>
                    </div>
                  </div>
                  );
                })}
              </div>
            )}
          </div>

          {/* Floating Multi-Select Batch Action Bar */}
          {selectedPaths.size > 0 && (
            <div className="flex shrink-0 items-center justify-between gap-2 border-t border-[#C5DDF7] bg-[#EBF3FC] px-4 py-2 text-[12px] text-[#004E93]">
              <span className="font-medium tabular-nums">已选择 {selectedPaths.size} 项</span>
              <div className="flex items-center gap-2">
                {canSendToPeer && onBatchSendToPeer && (
                  <button
                    onClick={() => {
                      const picked = visibleEntries.filter((e) => selectedPaths.has(e.rel_path));
                      onBatchSendToPeer(picked);
                      setSelectedPaths(new Set());
                    }}
                    className="inline-flex items-center gap-1 rounded-md bg-[#0067C0] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#005BA9]"
                  >
                    <Upload className="h-3 w-3" />
                    批量发送到对端
                  </button>
                )}
                {onBatchDownload && (
                  <button
                    onClick={() => {
                      const picked = visibleEntries.filter((e) => selectedPaths.has(e.rel_path));
                      onBatchDownload(picked);
                      setSelectedPaths(new Set());
                    }}
                    className="inline-flex items-center gap-1 rounded-md bg-[#0F7B5C] px-2.5 py-1 text-[11px] font-medium text-white hover:bg-[#0C664C]"
                  >
                    <Download className="h-3 w-3" />
                    批量保存到本机
                  </button>
                )}
                <button
                  onClick={() =>
                    setSelectedPaths(
                      selectedPaths.size === visibleEntries.length
                        ? new Set()
                        : new Set(visibleEntries.map((e) => e.rel_path)),
                    )
                  }
                  className="rounded px-2 py-1 text-[11px] hover:bg-white/60"
                >
                  {selectedPaths.size === visibleEntries.length ? "取消全选" : "全选当前"}
                </button>
                <button
                  onClick={() => setSelectedPaths(new Set())}
                  className="rounded px-2 py-1 text-[11px] hover:bg-white/60"
                >
                  取消
                </button>
              </div>
            </div>
          )}
        </>
      )}

      {/* Drag & Drop Upload Overlay */}
      {(dragOver || internalDragOver) && (
        <div className="pointer-events-none absolute inset-3 flex flex-col items-center justify-center rounded-xl border-2 border-dashed border-[#0067C0] bg-[#EBF3FC]/85 backdrop-blur-[1px]">
          <Upload className="h-8 w-8 text-[#0067C0]" strokeWidth={1.7} />
          <p className="mt-2 text-[14px] font-semibold text-[#004E93]">
            {accent === "remote" ? "松开即可高速发送到对端" : "松开即可高速保存到本机"}
          </p>
          <p className="mt-0.5 text-[12px] text-[#5B6676]">支持单文件与整个文件夹递归直连传输</p>
        </div>
      )}
    </section>
  );
}
