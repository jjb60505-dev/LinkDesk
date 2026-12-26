import {
  File,
  FileArchive,
  FileAudio,
  FileCode2,
  FileImage,
  FileSpreadsheet,
  FileText,
  FileVideo,
  Folder,
} from "lucide-react";

export function formatSize(bytes: number): string {
  if (bytes === 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const idx = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  return `${(bytes / Math.pow(1024, idx)).toFixed(idx === 0 ? 0 : 1)} ${units[idx]}`;
}

export function isImageMime(mime: string | null): boolean {
  return Boolean(mime && mime.startsWith("image/"));
}

export function isPreviewable(mime: string | null): boolean {
  if (!mime) return false;
  return (
    mime.startsWith("image/") ||
    mime.startsWith("video/") ||
    mime.startsWith("audio/") ||
    mime.startsWith("text/") ||
    mime === "application/pdf" ||
    mime === "application/json"
  );
}

export function fileExt(name: string): string {
  const parts = name.split(".");
  return parts.length > 1 ? parts.pop()!.toLowerCase() : "";
}

interface FileGlyphProps {
  name: string;
  isDir: boolean;
  mime: string | null;
  size?: "sm" | "lg";
}

export function FileGlyph({ name, isDir, mime, size = "sm" }: FileGlyphProps) {
  const ext = fileExt(name);
  const iconClass = size === "lg" ? "h-8 w-8" : "h-4 w-4";

  if (isDir) {
    return <Folder className={`${iconClass} fill-[#F8C957]/40 text-[#D48A00]`} strokeWidth={1.7} />;
  }
  if (mime?.startsWith("image/")) {
    return <FileImage className={`${iconClass} text-[#0067C0]`} strokeWidth={1.6} />;
  }
  if (mime?.startsWith("video/")) {
    return <FileVideo className={`${iconClass} text-[#6B4EFF]`} strokeWidth={1.6} />;
  }
  if (mime?.startsWith("audio/")) {
    return <FileAudio className={`${iconClass} text-[#0F7B5C]`} strokeWidth={1.6} />;
  }
  if (mime === "application/pdf") {
    return <FileText className={`${iconClass} text-[#C42B1C]`} strokeWidth={1.6} />;
  }
  if (["doc", "docx"].includes(ext)) {
    return <FileText className={`${iconClass} text-[#185ABD]`} strokeWidth={1.6} />;
  }
  if (["ppt", "pptx"].includes(ext)) {
    return <FileText className={`${iconClass} text-[#C43E1C]`} strokeWidth={1.6} />;
  }
  if (["zip", "rar", "7z", "tar", "gz"].includes(ext)) {
    return <FileArchive className={`${iconClass} text-[#9A5B00]`} strokeWidth={1.6} />;
  }
  if (["csv", "xls", "xlsx"].includes(ext)) {
    return <FileSpreadsheet className={`${iconClass} text-[#0F7B5C]`} strokeWidth={1.6} />;
  }
  if (
    ["rs", "ts", "tsx", "js", "jsx", "py", "json", "toml", "yaml", "yml", "html", "css", "md"].includes(ext)
  ) {
    return <FileCode2 className={`${iconClass} text-[#335C85]`} strokeWidth={1.6} />;
  }
  if (mime?.startsWith("text/")) {
    return <FileText className={`${iconClass} text-[#5B6676]`} strokeWidth={1.6} />;
  }
  return <File className={`${iconClass} text-[#8792A2]`} strokeWidth={1.6} />;
}

export function tileTint(name: string, isDir: boolean, mime: string | null): string {
  const ext = fileExt(name);
  if (isDir) return "bg-[#FFF8E6]";
  if (mime?.startsWith("image/")) return "bg-[#EBF3FC]";
  if (mime?.startsWith("video/")) return "bg-[#F2EEFF]";
  if (mime?.startsWith("audio/")) return "bg-[#E9F6F1]";
  if (mime === "application/pdf") return "bg-[#FDECEA]";
  if (["doc", "docx"].includes(ext)) return "bg-[#EBF3FC]";
  if (["ppt", "pptx"].includes(ext)) return "bg-[#FDECE7]";
  if (["csv", "xls", "xlsx"].includes(ext)) return "bg-[#E9F6F1]";
  if (["zip", "rar", "7z", "tar", "gz"].includes(ext)) return "bg-[#FEF4E5]";
  return "bg-[#F3F5F8]";
}
