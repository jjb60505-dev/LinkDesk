//! Strict whitelist file sharing engine with per-share permissions and
//! canonical path traversal protection.

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Utc};
use linkdesk_proto::{FileEntry, SharePermissions, ShareSummary};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum FileEngineError {
    #[error("share not found: {0}")]
    ShareNotFound(Uuid),
    #[error("permission denied: {0}")]
    PermissionDenied(&'static str),
    #[error("invalid or unsafe relative path: {0}")]
    UnsafePath(String),
    #[error("directory does not exist: {0}")]
    MissingRoot(PathBuf),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Persisted configuration for a single whitelisted shared folder.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShareConfig {
    pub share_id: Uuid,
    pub label: String,
    pub root_path: PathBuf,
    pub permissions: SharePermissions,
}

#[derive(Debug, Clone)]
struct RegisteredShare {
    config: ShareConfig,
    canonical_root: PathBuf,
}

/// In-memory whitelist registry enforcing strict directory isolation.
#[derive(Debug, Default, Clone)]
pub struct ShareRegistry {
    shares: HashMap<Uuid, RegisteredShare>,
}

impl ShareRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_configs(configs: Vec<ShareConfig>) -> Result<Self, FileEngineError> {
        let mut reg = Self::new();
        for cfg in configs {
            if cfg.root_path.is_dir() {
                let _ = reg.add_share(cfg);
            }
        }
        Ok(reg)
    }

    pub fn add_share(&mut self, config: ShareConfig) -> Result<ShareSummary, FileEngineError> {
        if !config.root_path.is_dir() {
            return Err(FileEngineError::MissingRoot(config.root_path));
        }
        let canonical_root = std::fs::canonicalize(&config.root_path)?;
        let summary = ShareSummary {
            share_id: config.share_id,
            label: config.label.clone(),
            permissions: config.permissions,
        };
        self.shares.insert(
            config.share_id,
            RegisteredShare {
                config,
                canonical_root,
            },
        );
        Ok(summary)
    }

    pub fn remove_share(&mut self, share_id: Uuid) -> Option<ShareConfig> {
        self.shares.remove(&share_id).map(|s| s.config)
    }

    pub fn update_permissions(
        &mut self,
        share_id: Uuid,
        permissions: SharePermissions,
    ) -> Result<ShareSummary, FileEngineError> {
        let share = self
            .shares
            .get_mut(&share_id)
            .ok_or(FileEngineError::ShareNotFound(share_id))?;
        share.config.permissions = permissions;
        Ok(ShareSummary {
            share_id: share.config.share_id,
            label: share.config.label.clone(),
            permissions,
        })
    }

    pub fn list_summaries(&self) -> Vec<ShareSummary> {
        let mut items: Vec<_> = self
            .shares
            .values()
            .map(|s| ShareSummary {
                share_id: s.config.share_id,
                label: s.config.label.clone(),
                permissions: s.config.permissions,
            })
            .collect();
        items.sort_by(|a, b| a.label.cmp(&b.label));
        items
    }

    pub fn export_configs(&self) -> Vec<ShareConfig> {
        let mut items: Vec<_> = self.shares.values().map(|s| s.config.clone()).collect();
        items.sort_by(|a, b| a.label.cmp(&b.label));
        items
    }

    /// Normalize and validate a relative path so it can never escape the share root.
    pub fn sanitize_rel_path(rel_path: &str) -> Result<PathBuf, FileEngineError> {
        let normalized = rel_path.replace('\\', "/");
        if normalized.contains('\0') {
            return Err(FileEngineError::UnsafePath("null byte".into()));
        }
        if normalized.starts_with('/') {
            return Err(FileEngineError::UnsafePath(rel_path.to_string()));
        }
        let mut clean = PathBuf::new();
        for comp in Path::new(&normalized).components() {
            match comp {
                Component::Normal(part) => clean.push(part),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(FileEngineError::UnsafePath(rel_path.to_string()));
                }
            }
        }
        Ok(clean)
    }

    fn get_share(&self, share_id: Uuid) -> Result<&RegisteredShare, FileEngineError> {
        self.shares
            .get(&share_id)
            .ok_or(FileEngineError::ShareNotFound(share_id))
    }

    /// Resolve an existing file or directory strictly within a share root.
    pub fn resolve_existing(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<(PathBuf, SharePermissions), FileEngineError> {
        let share = self.get_share(share_id)?;
        let clean = Self::sanitize_rel_path(rel_path)?;
        let candidate = share.canonical_root.join(&clean);
        let canonical = std::fs::canonicalize(&candidate)?;
        if !canonical.starts_with(&share.canonical_root) {
            return Err(FileEngineError::UnsafePath(rel_path.to_string()));
        }
        Ok((canonical, share.config.permissions))
    }

    /// Resolve a target path for creating a new file or folder inside an existing parent.
    pub fn resolve_for_create(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<(PathBuf, SharePermissions), FileEngineError> {
        let share = self.get_share(share_id)?;
        let clean = Self::sanitize_rel_path(rel_path)?;
        let file_name = clean
            .file_name()
            .ok_or_else(|| FileEngineError::UnsafePath(rel_path.to_string()))?;
        let parent_rel = clean.parent().unwrap_or_else(|| Path::new(""));
        let parent_candidate = share.canonical_root.join(parent_rel);
        let parent_canonical = std::fs::canonicalize(&parent_candidate)?;
        if !parent_canonical.starts_with(&share.canonical_root) {
            return Err(FileEngineError::UnsafePath(rel_path.to_string()));
        }
        Ok((parent_canonical.join(file_name), share.config.permissions))
    }

    /// Resolve an existing file for download, enforcing `download` permission.
    pub fn resolve_for_download(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<(PathBuf, u64, Option<String>), FileEngineError> {
        let (canonical, perms) = self.resolve_existing(share_id, rel_path)?;
        if !perms.download {
            return Err(FileEngineError::PermissionDenied("download is disabled"));
        }
        let meta = std::fs::metadata(&canonical)?;
        if !meta.is_file() {
            return Err(FileEngineError::UnsafePath("target is not a regular file".into()));
        }
        let mime_hint = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(guess_mime_hint)
            .map(str::to_string);
        Ok((canonical, meta.len(), mime_hint))
    }

    /// Resolve an existing file for inline preview, enforcing `browse` permission.
    pub fn resolve_for_preview(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<(PathBuf, u64, Option<String>), FileEngineError> {
        let (canonical, perms) = self.resolve_existing(share_id, rel_path)?;
        if !perms.browse && !perms.download {
            return Err(FileEngineError::PermissionDenied("preview is disabled"));
        }
        let meta = std::fs::metadata(&canonical)?;
        if !meta.is_file() {
            return Err(FileEngineError::UnsafePath("target is not a regular file".into()));
        }
        let mime_hint = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(guess_mime_hint)
            .map(str::to_string);
        Ok((canonical, meta.len(), mime_hint))
    }

    /// Resolve a target file path for upload, enforcing `upload` permission.
    pub fn resolve_for_upload(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<PathBuf, FileEngineError> {
        let (target, perms) = self.resolve_for_create(share_id, rel_path)?;
        if !perms.upload {
            return Err(FileEngineError::PermissionDenied("upload is disabled"));
        }
        Ok(target)
    }

    /// Resolve a target file path for upload, automatically creating any missing parent
    /// subdirectories inside the whitelisted share root (used for recursive folder uploads).
    pub fn resolve_for_upload_with_parents(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<PathBuf, FileEngineError> {
        let share = self.get_share(share_id)?;
        if !share.config.permissions.upload {
            return Err(FileEngineError::PermissionDenied("upload is disabled"));
        }
        let clean = Self::sanitize_rel_path(rel_path)?;
        let file_name = clean
            .file_name()
            .ok_or_else(|| FileEngineError::UnsafePath(rel_path.to_string()))?;
        let parent_rel = clean.parent().unwrap_or_else(|| Path::new(""));
        let parent_candidate = share.canonical_root.join(parent_rel);
        std::fs::create_dir_all(&parent_candidate)?;
        let parent_canonical = std::fs::canonicalize(&parent_candidate)?;
        if !parent_canonical.starts_with(&share.canonical_root) {
            return Err(FileEngineError::UnsafePath(rel_path.to_string()));
        }
        Ok(parent_canonical.join(file_name))
    }

    /// Recursively collect all regular files under `rel_path` inside a whitelisted share.
    /// Returns `(rel_path_from_share, absolute_path, size)` tuples (capped at 20,000 files).
    pub fn collect_files_recursive(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<Vec<(String, PathBuf, u64)>, FileEngineError> {
        let (root_abs, perms) = self.resolve_existing(share_id, rel_path)?;
        if !perms.browse || !perms.download {
            return Err(FileEngineError::PermissionDenied(
                "browse and download permissions are required",
            ));
        }
        let share = self.get_share(share_id)?;
        let base_rel = Self::sanitize_rel_path(rel_path)?;
        let mut out = Vec::new();
        let mut stack = vec![(root_abs, base_rel)];

        while let Some((dir_abs, dir_rel)) = stack.pop() {
            let meta = std::fs::metadata(&dir_abs)?;
            if meta.is_file() {
                let rel_str = dir_rel
                    .components()
                    .filter_map(|c| match c {
                        Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel_str, dir_abs, meta.len()));
                continue;
            }
            for entry in std::fs::read_dir(&dir_abs)? {
                let entry = entry?;
                let path = entry.path();
                let canon = std::fs::canonicalize(&path)?;
                if !canon.starts_with(&share.canonical_root) {
                    continue;
                }
                let name = entry.file_name();
                let next_rel = dir_rel.join(&name);
                let emeta = entry.metadata()?;
                if emeta.is_dir() {
                    stack.push((canon, next_rel));
                } else if emeta.is_file() {
                    let rel_str = next_rel
                        .components()
                        .filter_map(|c| match c {
                            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("/");
                    out.push((rel_str, canon, emeta.len()));
                    if out.len() >= 20_000 {
                        return Ok(out);
                    }
                }
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// Recursively search files and folders inside a whitelisted share by case-insensitive name match.
    pub fn search_files(
        &self,
        share_id: Uuid,
        query: &str,
        max_results: usize,
    ) -> Result<Vec<FileEntry>, FileEngineError> {
        let share = self.get_share(share_id)?;
        if !share.config.permissions.browse {
            return Err(FileEngineError::PermissionDenied("browse is disabled"));
        }
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Vec::new());
        }
        let cap = max_results.clamp(1, 500);
        let mut results = Vec::new();
        let mut stack = vec![(share.canonical_root.clone(), PathBuf::new())];
        let mut visited = 0usize;

        while let Some((dir_abs, dir_rel)) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir_abs) else {
                continue;
            };
            for entry in rd.flatten() {
                visited += 1;
                if visited > 40_000 {
                    return Ok(results);
                }
                let path = entry.path();
                let Ok(canon) = std::fs::canonicalize(&path) else {
                    continue;
                };
                if !canon.starts_with(&share.canonical_root) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                let name = entry.file_name().to_string_lossy().into_owned();
                let next_rel = dir_rel.join(&name);
                let is_dir = meta.is_dir();

                if name.to_lowercase().contains(&needle) {
                    let rel_str = next_rel
                        .components()
                        .filter_map(|c| match c {
                            Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("/");
                    let modified_at = meta.modified().ok().map(DateTime::<Utc>::from);
                    let mime_hint = if is_dir {
                        None
                    } else {
                        guess_mime_hint(&name).map(str::to_string)
                    };
                    results.push(FileEntry {
                        name,
                        rel_path: rel_str,
                        is_dir,
                        size: if is_dir { 0 } else { meta.len() },
                        modified_at,
                        mime_hint,
                    });
                    if results.len() >= cap {
                        return Ok(results);
                    }
                }
                if is_dir {
                    stack.push((canon, next_rel));
                }
            }
        }
        results.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.rel_path.to_lowercase().cmp(&b.rel_path.to_lowercase()))
        });
        Ok(results)
    }

    /// List immediate children inside a whitelisted shared directory.
    pub async fn list_dir(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<Vec<FileEntry>, FileEngineError> {
        let (target, perms) = self.resolve_existing(share_id, rel_path)?;
        if !perms.browse {
            return Err(FileEngineError::PermissionDenied("browse is disabled"));
        }
        let share = self.get_share(share_id)?;
        let base_rel = Self::sanitize_rel_path(rel_path)?;

        let mut reader = tokio::fs::read_dir(&target).await?;
        let mut entries = Vec::new();
        while let Some(entry) = reader.next_entry().await? {
            let meta = entry.metadata().await?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let entry_rel = base_rel.join(&name);
            let rel_str = entry_rel
                .components()
                .filter_map(|c| match c {
                    Component::Normal(p) => Some(p.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            let modified_at = meta.modified().ok().map(DateTime::<Utc>::from);
            let is_dir = meta.is_dir();
            let mime_hint = if is_dir {
                None
            } else {
                guess_mime_hint(&name).map(str::to_string)
            };
            entries.push(FileEntry {
                name,
                rel_path: rel_str,
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                modified_at,
                mime_hint,
            });
        }
        // Keep folders first, then case-insensitive alphabetical sort.
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let _ = share;
        Ok(entries)
    }

    pub async fn create_dir(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<(), FileEngineError> {
        let (target, perms) = self.resolve_for_create(share_id, rel_path)?;
        if !perms.allow_manage {
            return Err(FileEngineError::PermissionDenied(
                "manage permission is required to create directories",
            ));
        }
        tokio::fs::create_dir_all(&target).await?;
        Ok(())
    }

    pub async fn rename_entry(
        &self,
        share_id: Uuid,
        from_rel_path: &str,
        to_rel_path: &str,
    ) -> Result<(), FileEngineError> {
        let (from_abs, perms) = self.resolve_existing(share_id, from_rel_path)?;
        if !perms.allow_manage {
            return Err(FileEngineError::PermissionDenied(
                "manage permission is required to rename entries",
            ));
        }
        let (to_abs, _) = self.resolve_for_create(share_id, to_rel_path)?;
        tokio::fs::rename(from_abs, to_abs).await?;
        Ok(())
    }

    pub async fn delete_entry(
        &self,
        share_id: Uuid,
        rel_path: &str,
    ) -> Result<(), FileEngineError> {
        let (target, perms) = self.resolve_existing(share_id, rel_path)?;
        if !perms.allow_manage {
            return Err(FileEngineError::PermissionDenied(
                "manage permission is required to delete entries",
            ));
        }
        let share = self.get_share(share_id)?;
        if target == share.canonical_root {
            return Err(FileEngineError::UnsafePath(
                "refusing to delete share root".into(),
            ));
        }
        let meta = tokio::fs::metadata(&target).await?;
        if meta.is_dir() {
            tokio::fs::remove_dir_all(target).await?;
        } else {
            tokio::fs::remove_file(target).await?;
        }
        Ok(())
    }
}

/// Lightweight extension-based MIME hint for zero-dependency WebView2 previews.
pub fn guess_mime_hint(file_name: &str) -> Option<&'static str> {
    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        "bmp" => Some("image/bmp"),
        "svg" => Some("image/svg+xml"),
        "mp4" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "mkv" => Some("video/x-matroska"),
        "mp3" => Some("audio/mpeg"),
        "wav" => Some("audio/wav"),
        "flac" => Some("audio/flac"),
        "pdf" => Some("application/pdf"),
        "doc" => Some("application/msword"),
        "docx" => Some("application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
        "ppt" => Some("application/vnd.ms-powerpoint"),
        "pptx" => Some("application/vnd.openxmlformats-officedocument.presentationml.presentation"),
        "xls" => Some("application/vnd.ms-excel"),
        "xlsx" => Some("application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
        "md" => Some("text/markdown"),
        "txt" | "log" | "csv" => Some("text/plain"),
        "json" => Some("application/json"),
        "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "toml" | "yaml" | "yml" | "css" | "html" => {
            Some("text/plain")
        }
        _ => None,
    }
}

/// Parse a single HTTP `Range: bytes=start-end` header against `total_size`.
/// Returns inclusive `(start, end)` byte positions.
pub fn parse_byte_range(header_value: &str, total_size: u64) -> Option<(u64, u64)> {
    if total_size == 0 {
        return None;
    }
    let spec = header_value.trim().strip_prefix("bytes=")?;
    // Support single-range requests only; multi-range falls back to full content.
    if spec.contains(',') {
        return None;
    }
    let (start_str, end_str) = spec.split_once('-')?;
    if start_str.is_empty() {
        let suffix: u64 = end_str.parse().ok()?;
        if suffix == 0 {
            return None;
        }
        let start = total_size.saturating_sub(suffix);
        return Some((start, total_size - 1));
    }
    let start: u64 = start_str.parse().ok()?;
    if start >= total_size {
        return None;
    }
    let end = if end_str.is_empty() {
        total_size - 1
    } else {
        end_str.parse::<u64>().ok()?.min(total_size - 1)
    };
    if end < start {
        return None;
    }
    Some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_byte_ranges() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some((0, 99)));
        assert_eq!(parse_byte_range("bytes=500-", 1000), Some((500, 999)));
        assert_eq!(parse_byte_range("bytes=-200", 1000), Some((800, 999)));
        assert_eq!(parse_byte_range("bytes=900-5000", 1000), Some((900, 999)));
        assert_eq!(parse_byte_range("bytes=1000-", 1000), None);
        assert_eq!(parse_byte_range("bytes=10-5", 1000), None);
    }

    #[test]
    fn rejects_path_traversal_and_absolute_paths() {
        assert!(ShareRegistry::sanitize_rel_path("../secret").is_err());
        assert!(ShareRegistry::sanitize_rel_path("a/../../b").is_err());
        assert!(ShareRegistry::sanitize_rel_path("/etc/passwd").is_err());
        assert!(ShareRegistry::sanitize_rel_path("C:\\Windows\\System32").is_err());
        assert_eq!(
            ShareRegistry::sanitize_rel_path("photos/2026/a.png").unwrap(),
            PathBuf::from("photos").join("2026").join("a.png")
        );
    }

    #[tokio::test]
    async fn enforces_manage_permission_for_delete() {
        let dir = std::env::temp_dir().join(format!("linkdesk-test-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello.txt");
        std::fs::write(&file, b"hi").unwrap();

        let mut reg = ShareRegistry::new();
        let share_id = Uuid::new_v4();
        reg.add_share(ShareConfig {
            share_id,
            label: "Temp".into(),
            root_path: dir.clone(),
            permissions: SharePermissions::default(),
        })
        .unwrap();

        let err = reg.delete_entry(share_id, "hello.txt").await.unwrap_err();
        assert!(matches!(err, FileEngineError::PermissionDenied(_)));
        assert!(file.exists());

        reg.update_permissions(
            share_id,
            SharePermissions {
                allow_manage: true,
                ..SharePermissions::default()
            },
        )
        .unwrap();
        reg.delete_entry(share_id, "hello.txt").await.unwrap();
        assert!(!file.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn collects_recursive_files_and_creates_upload_parents_safely() {
        let dir = std::env::temp_dir().join(format!("linkdesk-rec-{}", Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("docs/nested")).unwrap();
        std::fs::write(dir.join("docs/a.txt"), b"hello").unwrap();
        std::fs::write(dir.join("docs/nested/b.pptx"), b"slides").unwrap();

        let mut reg = ShareRegistry::new();
        let share_id = Uuid::new_v4();
        reg.add_share(ShareConfig {
            share_id,
            label: "Docs".into(),
            root_path: dir.clone(),
            permissions: SharePermissions::default(),
        })
        .unwrap();

        let files = reg.collect_files_recursive(share_id, "docs").unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].0, "docs/a.txt");
        assert_eq!(files[1].0, "docs/nested/b.pptx");

        let hits = reg.search_files(share_id, "PPTX", 50).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rel_path, "docs/nested/b.pptx");

        let dest = reg
            .resolve_for_upload_with_parents(share_id, "incoming/sub1/sub2/report.docx")
            .unwrap();
        assert!(dest.parent().unwrap().is_dir());
        assert!(reg
            .resolve_for_upload_with_parents(share_id, "../escape/evil.txt")
            .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
