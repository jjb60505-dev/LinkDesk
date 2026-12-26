//! Folder Diff & Incremental Sync engine for dual-PC Ethernet workstations.
//! Compares a local whitelisted folder and a paired peer's shared folder recursively
//! and dispatches only missing or newer files through LinkDesk's SHA-256 verified transfer queue.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration as StdDuration, Instant, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{watch, RwLock};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::client::{remote_list_dir, spawn_download_transfer, spawn_upload_transfer};
use crate::state::AppState;

/// Tolerance window in seconds to ignore minor clock skew between two Windows PCs.
const MTIME_TOLERANCE_SECS: i64 = 2;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileSnapshotMeta {
    /// Relative path from the compared folder root using forward slashes (`/`).
    pub rel_path: String,
    pub size: u64,
    pub modified_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffItem {
    pub rel_path: String,
    pub local_size: Option<u64>,
    pub remote_size: Option<u64>,
    pub local_modified: Option<DateTime<Utc>>,
    pub remote_modified: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderDiffReport {
    pub only_local: Vec<DiffItem>,
    pub only_remote: Vec<DiffItem>,
    pub newer_local: Vec<DiffItem>,
    pub newer_remote: Vec<DiffItem>,
    pub same_count: usize,
    pub total_local_files: usize,
    pub total_remote_files: usize,
    pub total_local_bytes: u64,
    pub total_remote_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncDirection {
    /// Push `only_local` + `newer_local` to remote peer.
    PushLocal,
    /// Pull `only_remote` + `newer_remote` to local PC.
    PullRemote,
    /// Sync both ways keeping the newer copy of any modified file.
    BidirectionalNewest,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncExecuteSummary {
    pub uploaded_count: usize,
    pub downloaded_count: usize,
    pub skipped_same: usize,
}

/// Pure deterministic diff comparison between local and remote relative file lists.
pub fn compute_folder_diff(
    local_files: &[FileSnapshotMeta],
    remote_files: &[FileSnapshotMeta],
) -> FolderDiffReport {
    let mut local_map: BTreeMap<&str, &FileSnapshotMeta> = BTreeMap::new();
    let mut remote_map: BTreeMap<&str, &FileSnapshotMeta> = BTreeMap::new();
    let mut all_keys: BTreeSet<&str> = BTreeSet::new();

    let mut total_local_bytes = 0u64;
    for f in local_files {
        total_local_bytes = total_local_bytes.saturating_add(f.size);
        local_map.insert(f.rel_path.as_str(), f);
        all_keys.insert(f.rel_path.as_str());
    }
    let mut total_remote_bytes = 0u64;
    for f in remote_files {
        total_remote_bytes = total_remote_bytes.saturating_add(f.size);
        remote_map.insert(f.rel_path.as_str(), f);
        all_keys.insert(f.rel_path.as_str());
    }

    let mut only_local = Vec::new();
    let mut only_remote = Vec::new();
    let mut newer_local = Vec::new();
    let mut newer_remote = Vec::new();
    let mut same_count = 0usize;

    for key in all_keys {
        match (local_map.get(key), remote_map.get(key)) {
            (Some(l), None) => only_local.push(DiffItem {
                rel_path: key.to_string(),
                local_size: Some(l.size),
                remote_size: None,
                local_modified: l.modified_at,
                remote_modified: None,
            }),
            (None, Some(r)) => only_remote.push(DiffItem {
                rel_path: key.to_string(),
                local_size: None,
                remote_size: Some(r.size),
                local_modified: None,
                remote_modified: r.modified_at,
            }),
            (Some(l), Some(r)) => {
                let time_diff = match (l.modified_at, r.modified_at) {
                    (Some(lt), Some(rt)) => (lt - rt).num_seconds(),
                    _ => 0,
                };
                if l.size == r.size && time_diff.abs() <= MTIME_TOLERANCE_SECS {
                    same_count += 1;
                } else if time_diff > MTIME_TOLERANCE_SECS {
                    newer_local.push(DiffItem {
                        rel_path: key.to_string(),
                        local_size: Some(l.size),
                        remote_size: Some(r.size),
                        local_modified: l.modified_at,
                        remote_modified: r.modified_at,
                    });
                } else if time_diff < -MTIME_TOLERANCE_SECS {
                    newer_remote.push(DiffItem {
                        rel_path: key.to_string(),
                        local_size: Some(l.size),
                        remote_size: Some(r.size),
                        local_modified: l.modified_at,
                        remote_modified: r.modified_at,
                    });
                } else {
                    // Sizes differ with timestamps within tolerance: treat local as modified candidate.
                    newer_local.push(DiffItem {
                        rel_path: key.to_string(),
                        local_size: Some(l.size),
                        remote_size: Some(r.size),
                        local_modified: l.modified_at,
                        remote_modified: r.modified_at,
                    });
                }
            }
            (None, None) => {}
        }
    }

    FolderDiffReport {
        only_local,
        only_remote,
        newer_local,
        newer_remote,
        same_count,
        total_local_files: local_files.len(),
        total_remote_files: remote_files.len(),
        total_local_bytes,
        total_remote_bytes,
    }
}

fn strip_folder_prefix(full_rel: &str, folder_rel: &str) -> String {
    let norm_base = folder_rel.trim_matches('/');
    if norm_base.is_empty() {
        full_rel.trim_start_matches('/').to_string()
    } else {
        full_rel
            .strip_prefix(norm_base)
            .unwrap_or(full_rel)
            .trim_start_matches('/')
            .to_string()
    }
}

fn join_rel(base: &str, child: &str) -> String {
    let b = base.trim_matches('/');
    let c = child.trim_matches('/');
    if b.is_empty() {
        c.to_string()
    } else if c.is_empty() {
        b.to_string()
    } else {
        format!("{b}/{c}")
    }
}

async fn collect_remote_snapshot(
    state: &AppState,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel: &str,
) -> Result<Vec<FileSnapshotMeta>> {
    let mut files = Vec::new();
    let mut stack = vec![remote_rel.trim_matches('/').to_string()];

    while let Some(dir) = stack.pop() {
        let entries = remote_list_dir(state, peer_id, remote_share_id, dir).await?;
        for e in entries {
            if e.is_dir {
                stack.push(e.rel_path);
            } else {
                let rel = strip_folder_prefix(&e.rel_path, remote_rel);
                if !rel.is_empty() {
                    files.push(FileSnapshotMeta {
                        rel_path: rel,
                        size: e.size,
                        modified_at: e.modified_at,
                    });
                }
                if files.len() >= 10_000 {
                    return Ok(files);
                }
            }
        }
    }
    Ok(files)
}

async fn collect_local_snapshot(
    state: &AppState,
    local_share_id: Uuid,
    local_rel: &str,
) -> Result<Vec<FileSnapshotMeta>> {
    let collected = state
        .shares
        .read()
        .await
        .collect_files_recursive(local_share_id, local_rel)?;
    let mut out = Vec::with_capacity(collected.len());
    for (full_rel, abs_path, size) in collected {
        let modified_at = std::fs::metadata(&abs_path)
            .ok()
            .and_then(|m| m.modified().ok())
            .map(DateTime::<Utc>::from);
        let rel = strip_folder_prefix(&full_rel, local_rel);
        if !rel.is_empty() {
            out.push(FileSnapshotMeta {
                rel_path: rel,
                size,
                modified_at,
            });
        }
    }
    Ok(out)
}

/// Compare a local share directory against a remote peer's share directory.
pub async fn diff_folders(
    state: &AppState,
    peer_id: Uuid,
    local_share_id: Uuid,
    local_rel: &str,
    remote_share_id: Uuid,
    remote_rel: &str,
) -> Result<FolderDiffReport> {
    let (local_files, remote_files) = tokio::try_join!(
        collect_local_snapshot(state, local_share_id, local_rel),
        collect_remote_snapshot(state, peer_id, remote_share_id, remote_rel),
    )?;
    Ok(compute_folder_diff(&local_files, &remote_files))
}

/// Execute an incremental folder sync transferring only changed/missing files.
pub async fn execute_folder_sync(
    state: Arc<AppState>,
    peer_id: Uuid,
    local_share_id: Uuid,
    local_rel: String,
    remote_share_id: Uuid,
    remote_rel: String,
    direction: SyncDirection,
) -> Result<SyncExecuteSummary> {
    let diff = diff_folders(
        &state,
        peer_id,
        local_share_id,
        &local_rel,
        remote_share_id,
        &remote_rel,
    )
    .await?;

    let mut uploads: Vec<String> = Vec::new();
    let mut downloads: Vec<String> = Vec::new();

    match direction {
        SyncDirection::PushLocal => {
            uploads.extend(diff.only_local.iter().map(|i| i.rel_path.clone()));
            uploads.extend(diff.newer_local.iter().map(|i| i.rel_path.clone()));
        }
        SyncDirection::PullRemote => {
            downloads.extend(diff.only_remote.iter().map(|i| i.rel_path.clone()));
            downloads.extend(diff.newer_remote.iter().map(|i| i.rel_path.clone()));
        }
        SyncDirection::BidirectionalNewest => {
            uploads.extend(diff.only_local.iter().map(|i| i.rel_path.clone()));
            uploads.extend(diff.newer_local.iter().map(|i| i.rel_path.clone()));
            downloads.extend(diff.only_remote.iter().map(|i| i.rel_path.clone()));
            downloads.extend(diff.newer_remote.iter().map(|i| i.rel_path.clone()));
        }
    }

    let uploaded_count = uploads.len();
    let downloaded_count = downloads.len();
    let skipped_same = diff.same_count;

    let sem = Arc::new(tokio::sync::Semaphore::new(3));
    let st_bg = state.clone();
    tokio::spawn(async move {
        for rel in uploads {
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let local_full_rel = join_rel(&local_rel, &rel);
            let remote_full_rel = join_rel(&remote_rel, &rel);
            let local_abs = match st_bg
                .shares
                .read()
                .await
                .resolve_for_download(local_share_id, &local_full_rel)
            {
                Ok((p, _, _)) => p,
                Err(_) => {
                    drop(permit);
                    continue;
                }
            };
            let st = st_bg.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = spawn_upload_transfer(
                    st,
                    peer_id,
                    remote_share_id,
                    remote_full_rel,
                    local_abs,
                    false,
                )
                .await;
            });
        }

        for rel in downloads {
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let local_full_rel = join_rel(&local_rel, &rel);
            let remote_full_rel = join_rel(&remote_rel, &rel);
            let dest_abs = match st_bg
                .shares
                .read()
                .await
                .resolve_for_upload_with_parents(local_share_id, &local_full_rel)
            {
                Ok(p) => p,
                Err(_) => {
                    drop(permit);
                    continue;
                }
            };
            let st = st_bg.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = spawn_download_transfer(
                    st,
                    peer_id,
                    remote_share_id,
                    remote_full_rel,
                    dest_abs,
                )
                .await;
            });
        }
        let _ = Path::new("");
    });

    Ok(SyncExecuteSummary {
        uploaded_count,
        downloaded_count,
        skipped_same,
    })
}

// ---------- Workspace Real-Time Auto-Sync (Watch Mode with Ignore Rules & Debounce) ----------

pub fn default_watch_ignore_patterns() -> Vec<String> {
    vec![
        ".git".into(),
        "node_modules".into(),
        "target".into(),
        "__pycache__".into(),
        ".venv".into(),
        "venv".into(),
        ".mypy_cache".into(),
        ".pytest_cache".into(),
        "dist".into(),
        "build".into(),
        ".next".into(),
        ".linkdesk-resume-".into(),
    ]
}

/// Checks if a relative path (using `/` separators) matches any ignore pattern or temp artifact.
pub fn should_ignore_rel_path(rel: &str, patterns: &[String]) -> bool {
    let norm = rel.replace('\\', "/");
    for seg in norm.split('/').filter(|s| !s.is_empty()) {
        if seg.starts_with(".linkdesk-resume-")
            || seg.ends_with(".tmp")
            || seg.ends_with(".part")
            || seg.ends_with(".swp")
            || seg.ends_with(".pyc")
        {
            return true;
        }
        for pat in patterns {
            let p = pat.trim().trim_matches('/');
            if p.is_empty() {
                continue;
            }
            if let Some(suffix) = p.strip_prefix('*') {
                if !suffix.is_empty() && seg.ends_with(suffix) {
                    return true;
                }
            } else if seg.eq_ignore_ascii_case(p)
                || (p.ends_with('-') && seg.starts_with(p))
            {
                return true;
            }
        }
    }
    false
}

/// Fast filtered directory snapshot skipping ignored folders before descending into them.
pub fn scan_local_dir_filtered(
    root: &Path,
    ignore_patterns: &[String],
) -> HashMap<String, (u64, u128)> {
    let mut map = HashMap::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if should_ignore_rel_path(&rel, ignore_patterns) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push((entry.path(), rel));
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    let mtime_ms = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    map.insert(rel, (meta.len(), mtime_ms));
                }
            }
            if map.len() >= 25_000 {
                return map;
            }
        }
    }
    map
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchRuleStatus {
    pub watch_id: Uuid,
    pub peer_id: Uuid,
    pub peer_name: String,
    pub local_share_id: Uuid,
    pub local_share_label: String,
    pub local_rel_path: String,
    pub remote_share_id: Uuid,
    pub remote_rel_path: String,
    pub ignore_patterns: Vec<String>,
    pub debounce_ms: u64,
    /// One of: "watching", "syncing", "error"
    pub status: String,
    pub watched_file_count: usize,
    pub synced_files_total: u64,
    pub last_synced_at: Option<DateTime<Utc>>,
    pub last_synced_file: Option<String>,
    pub last_error: Option<String>,
    pub started_at: DateTime<Utc>,
}

struct ManagedWatch {
    status: WatchRuleStatus,
    shutdown_tx: watch::Sender<bool>,
}

#[derive(Default)]
pub struct WatchSyncManager {
    watches: Arc<RwLock<HashMap<Uuid, ManagedWatch>>>,
}

impl WatchSyncManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list(&self) -> Vec<WatchRuleStatus> {
        let mut out: Vec<WatchRuleStatus> = self
            .watches
            .read()
            .await
            .values()
            .map(|w| w.status.clone())
            .collect();
        out.sort_by_key(|w| std::cmp::Reverse(w.started_at));
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_watch(
        &self,
        state: Arc<AppState>,
        peer_id: Uuid,
        local_share_id: Uuid,
        local_rel_path: String,
        remote_share_id: Uuid,
        remote_rel_path: String,
        ignore_patterns: Option<Vec<String>>,
        debounce_ms: Option<u64>,
        sync_on_start: bool,
    ) -> Result<WatchRuleStatus> {
        let (_, _, _, _, _, peer_name) = state
            .resolve_peer_endpoint(peer_id)
            .await
            .context("目标电脑未配对或当前离线")?;

        let (local_share_label, watch_root) = {
            let shares = state.shares.read().await;
            let label = shares
                .list_summaries()
                .into_iter()
                .find(|s| s.share_id == local_share_id)
                .map(|s| s.label)
                .ok_or_else(|| anyhow::anyhow!("未找到本机共享目录 {local_share_id}"))?;
            let (abs, _) = shares.resolve_existing(local_share_id, &local_rel_path)?;
            if !abs.is_dir() {
                bail!("监听目标必须是目录: {}", abs.display());
            }
            (label, abs)
        };

        let norm_local_rel = local_rel_path.trim_matches('/').to_string();
        let norm_remote_rel = remote_rel_path.trim_matches('/').to_string();

        // Prevent duplicate watch on the exact same local -> remote pair.
        if self.watches.read().await.values().any(|w| {
            w.status.peer_id == peer_id
                && w.status.local_share_id == local_share_id
                && w.status.local_rel_path == norm_local_rel
                && w.status.remote_share_id == remote_share_id
                && w.status.remote_rel_path == norm_remote_rel
        }) {
            bail!("该目录映射已在实时监听中");
        }

        let patterns = ignore_patterns
            .filter(|v| !v.is_empty())
            .unwrap_or_else(default_watch_ignore_patterns);
        let debounce = debounce_ms.unwrap_or(800).clamp(200, 10_000);

        let watch_id = Uuid::new_v4();
        let initial_root = watch_root.clone();
        let initial_pats = patterns.clone();
        let initial_snap = tokio::task::spawn_blocking(move || {
            scan_local_dir_filtered(&initial_root, &initial_pats)
        })
        .await
        .unwrap_or_default();

        let status = WatchRuleStatus {
            watch_id,
            peer_id,
            peer_name,
            local_share_id,
            local_share_label,
            local_rel_path: norm_local_rel.clone(),
            remote_share_id,
            remote_rel_path: norm_remote_rel.clone(),
            ignore_patterns: patterns.clone(),
            debounce_ms: debounce,
            status: "watching".into(),
            watched_file_count: initial_snap.len(),
            synced_files_total: 0,
            last_synced_at: None,
            last_synced_file: None,
            last_error: None,
            started_at: Utc::now(),
        };

        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
        self.watches.write().await.insert(
            watch_id,
            ManagedWatch {
                status: status.clone(),
                shutdown_tx,
            },
        );

        let watches_map = self.watches.clone();
        tokio::spawn(async move {
            info!(%watch_id, local = %watch_root.display(), "workspace Watch Mode started");
            let mut baseline = initial_snap;
            let mut dirty: HashMap<String, Instant> = HashMap::new();

            if sync_on_start {
                if let Err(err) = execute_folder_sync(
                    state.clone(),
                    peer_id,
                    local_share_id,
                    norm_local_rel.clone(),
                    remote_share_id,
                    norm_remote_rel.clone(),
                    SyncDirection::PushLocal,
                )
                .await
                {
                    warn!(%watch_id, %err, "initial sync_on_start failed");
                    if let Some(w) = watches_map.write().await.get_mut(&watch_id) {
                        w.status.last_error = Some(err.to_string());
                    }
                }
            }

            let poll_interval = StdDuration::from_millis(400);
            let debounce_dur = StdDuration::from_millis(debounce);

            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep(poll_interval) => {
                        let scan_root = watch_root.clone();
                        let scan_pats = patterns.clone();
                        let curr = match tokio::task::spawn_blocking(move || {
                            scan_local_dir_filtered(&scan_root, &scan_pats)
                        }).await {
                            Ok(m) => m,
                            Err(_) => continue,
                        };

                        let now = Instant::now();
                        for (rel, meta) in &curr {
                            if baseline.get(rel) != Some(meta) {
                                dirty.insert(rel.clone(), now);
                            }
                        }
                        baseline = curr;

                        if let Some(w) = watches_map.write().await.get_mut(&watch_id) {
                            w.status.watched_file_count = baseline.len();
                        }

                        let ready_files: Vec<String> = dirty
                            .iter()
                            .filter(|(_, ts)| now.duration_since(**ts) >= debounce_dur)
                            .map(|(k, _)| k.clone())
                            .collect();

                        if ready_files.is_empty() {
                            continue;
                        }

                        if let Some(w) = watches_map.write().await.get_mut(&watch_id) {
                            w.status.status = "syncing".into();
                        }

                        for rel in ready_files {
                            dirty.remove(&rel);
                            let abs_file = watch_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                            if !abs_file.is_file() {
                                continue;
                            }
                            let remote_full_rel = join_rel(&norm_remote_rel, &rel);
                            match spawn_upload_transfer(
                                state.clone(),
                                peer_id,
                                remote_share_id,
                                remote_full_rel,
                                abs_file,
                                false,
                            )
                            .await
                            {
                                Ok(_) => {
                                    debug!(%watch_id, %rel, "watch auto-synced modified file");
                                    if let Some(w) = watches_map.write().await.get_mut(&watch_id) {
                                        w.status.synced_files_total += 1;
                                        w.status.last_synced_at = Some(Utc::now());
                                        w.status.last_synced_file = Some(rel);
                                        w.status.last_error = None;
                                    }
                                }
                                Err(err) => {
                                    warn!(%watch_id, %rel, %err, "watch auto-sync upload failed");
                                    if let Some(w) = watches_map.write().await.get_mut(&watch_id) {
                                        w.status.last_error = Some(err.to_string());
                                        w.status.status = "error".into();
                                    }
                                }
                            }
                        }

                        if let Some(w) = watches_map.write().await.get_mut(&watch_id) {
                            if w.status.status == "syncing" {
                                w.status.status = "watching".into();
                            }
                        }
                    }
                }
            }
            watches_map.write().await.remove(&watch_id);
            info!(%watch_id, "workspace Watch Mode stopped");
        });

        Ok(status)
    }

    pub async fn stop_watch(&self, watch_id: Uuid) -> Result<()> {
        let removed = self.watches.write().await.remove(&watch_id);
        match removed {
            Some(w) => {
                let _ = w.shutdown_tx.send(true);
                Ok(())
            }
            None => bail!("未找到实时监听规则 {watch_id}"),
        }
    }

    pub async fn stop_all(&self) {
        let all: Vec<ManagedWatch> = self
            .watches
            .write()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for w in all {
            let _ = w.shutdown_tx.send(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn computes_accurate_folder_diff_with_mtime_tolerance() {
        let t0 = Utc::now();
        let local = vec![
            FileSnapshotMeta {
                rel_path: "same.docx".into(),
                size: 1024,
                modified_at: Some(t0),
            },
            FileSnapshotMeta {
                rel_path: "only_local.pptx".into(),
                size: 2048,
                modified_at: Some(t0),
            },
            FileSnapshotMeta {
                rel_path: "edited_local.md".into(),
                size: 500,
                modified_at: Some(t0 + Duration::seconds(30)),
            },
            FileSnapshotMeta {
                rel_path: "edited_remote.md".into(),
                size: 500,
                modified_at: Some(t0),
            },
        ];
        let remote = vec![
            FileSnapshotMeta {
                rel_path: "same.docx".into(),
                size: 1024,
                modified_at: Some(t0 + Duration::seconds(1)), // within 2s tolerance
            },
            FileSnapshotMeta {
                rel_path: "only_remote.pdf".into(),
                size: 4096,
                modified_at: Some(t0),
            },
            FileSnapshotMeta {
                rel_path: "edited_local.md".into(),
                size: 480,
                modified_at: Some(t0),
            },
            FileSnapshotMeta {
                rel_path: "edited_remote.md".into(),
                size: 620,
                modified_at: Some(t0 + Duration::seconds(45)),
            },
        ];

        let diff = compute_folder_diff(&local, &remote);
        assert_eq!(diff.same_count, 1);
        assert_eq!(diff.only_local.len(), 1);
        assert_eq!(diff.only_local[0].rel_path, "only_local.pptx");
        assert_eq!(diff.only_remote.len(), 1);
        assert_eq!(diff.only_remote[0].rel_path, "only_remote.pdf");
        assert_eq!(diff.newer_local.len(), 1);
        assert_eq!(diff.newer_local[0].rel_path, "edited_local.md");
        assert_eq!(diff.newer_remote.len(), 1);
        assert_eq!(diff.newer_remote[0].rel_path, "edited_remote.md");
    }

    #[test]
    fn watch_ignore_filter_skips_vcs_build_and_temp_artifacts() {
        let pats = default_watch_ignore_patterns();
        assert!(should_ignore_rel_path(".git/HEAD", &pats));
        assert!(should_ignore_rel_path("frontend/node_modules/react/index.js", &pats));
        assert!(should_ignore_rel_path("target/release/linkdesk.exe", &pats));
        assert!(should_ignore_rel_path("pkg/__pycache__/main.cpython-313.pyc", &pats));
        assert!(should_ignore_rel_path(".linkdesk-resume-abcdef12.part", &pats));
        assert!(should_ignore_rel_path("draft.tmp", &pats));
        assert!(!should_ignore_rel_path("src/main.rs", &pats));
        assert!(!should_ignore_rel_path("workflows/krea2_test.json", &pats));
    }
}
