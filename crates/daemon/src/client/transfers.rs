//! Streaming file/folder transfers, range previews, open cache, and speedtest.

use super::*;

/// Open a live TLS download stream for Range-aware inline previewing without writing temp files.
pub async fn open_remote_range_stream(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
    offset: u64,
    max_bytes: Option<u64>,
) -> Result<(TlsStream<TcpStream>, u64, u64, Option<String>)> {
    let (ip, _, data_port, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let local_id = state.config.read().await.device_id.0;
    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::Download {
            transfer_id: Uuid::new_v4(),
            sender_device_id: local_id,
            auth_token: secret,
            share_id,
            rel_path,
            offset,
            max_bytes,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        DataStreamResponse::DownloadReady {
            total_size,
            stream_len,
            mime_hint,
            ..
        } => Ok((tls, total_size, stream_len, mime_hint)),
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("unexpected data response: {other:?}"),
    }
}

/// Cancel an active upload or download transfer by ID.
pub async fn cancel_transfer(state: &AppState, transfer_id: Uuid) -> bool {
    if let Some(flag) = state.transfer_cancels.read().await.get(&transfer_id) {
        flag.store(true, Ordering::Relaxed);
        return true;
    }
    false
}

/// Download a file from a paired peer into a local whitelisted destination path with progress.
pub async fn spawn_download_transfer(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
    local_dest_path: std::path::PathBuf,
) -> Result<Uuid> {
    let (ip, _, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let local_id = state.config.read().await.device_id.0;
    let transfer_id = Uuid::new_v4();
    let file_name = local_dest_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| remote_rel_path.clone());

    let cancel_flag = Arc::new(AtomicBool::new(false));
    state
        .transfer_cancels
        .write()
        .await
        .insert(transfer_id, cancel_flag.clone());

    state.transfers.write().await.insert(
        transfer_id,
        TransferRecord {
            transfer_id,
            direction: TransferDirection::Download,
            peer_id,
            peer_name,
            file_name,
            rel_path: remote_rel_path.clone(),
            bytes_done: 0,
            total_bytes: 0,
            speed_bps: 0,
            status: TransferStatus::Running,
            sha256: None,
            error: None,
            started_at: Utc::now(),
            finished_at: None,
        },
    );

    tokio::spawn(async move {
        let res: Result<(u64, String)> = async {
            if let Some(parent) = local_dest_path.parent() {
                let _ = tokio::fs::create_dir_all(parent).await;
            }
            let resume_key = sha256_hex(
                format!("{peer_id}:{remote_share_id}:{remote_rel_path}").as_bytes(),
            );
            let part_name = format!(".linkdesk-resume-{}.part", &resume_key[..16]);
            let part_path = local_dest_path
                .parent()
                .map(|p| p.join(&part_name))
                .unwrap_or_else(|| local_dest_path.with_extension("part"));

            let existing_len = tokio::fs::metadata(&part_path)
                .await
                .map(|m| if m.is_file() { m.len() } else { 0 })
                .unwrap_or(0);

            let open_download = |offset: u64| {
                let state = state.clone();
                let ip = ip.clone();
                let fp = fp.clone();
                let secret = secret.clone();
                let rel = remote_rel_path.clone();
                async move {
                    let mut tls = connect_tls(&state, &ip, data_port, Some(fp)).await?;
                    write_json_frame(
                        &mut tls,
                        &DataStreamHeader::Download {
                            transfer_id,
                            sender_device_id: local_id,
                            auth_token: secret,
                            share_id: remote_share_id,
                            rel_path: rel,
                            offset,
                            max_bytes: None,
                        },
                    )
                    .await?;
                    let resp: DataStreamResponse = read_json_frame(&mut tls).await?;
                    Ok::<_, anyhow::Error>((tls, resp))
                }
            };

            let (mut tls, total_size, resume_offset) = match open_download(existing_len).await? {
                (tls, DataStreamResponse::DownloadReady { total_size, offset, .. }) => {
                    (tls, total_size, offset)
                }
                (_, DataStreamResponse::Error { code, .. })
                    if code == "invalid_offset" && existing_len > 0 =>
                {
                    // Remote file shrank since last attempt; restart cleanly from 0.
                    let _ = tokio::fs::remove_file(&part_path).await;
                    match open_download(0).await? {
                        (tls, DataStreamResponse::DownloadReady { total_size, offset, .. }) => {
                            (tls, total_size, offset)
                        }
                        (_, DataStreamResponse::Error { message, .. }) => bail!(message),
                        (_, other) => bail!("unexpected download response: {other:?}"),
                    }
                }
                (_, DataStreamResponse::Error { message, .. }) => bail!(message),
                (_, other) => bail!("unexpected download response: {other:?}"),
            };

            if let Some(t) = state.transfers.write().await.get_mut(&transfer_id) {
                t.total_bytes = total_size;
                t.bytes_done = resume_offset;
            }

            let mut file = if resume_offset > 0 {
                let mut f = tokio::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&part_path)
                    .await?;
                f.seek(SeekFrom::Start(resume_offset)).await?;
                f
            } else {
                tokio::fs::File::create(&part_path).await?
            };

            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let mut done: u64 = resume_offset;
            let started = Instant::now();
            let mut last_update = Instant::now();

            while done < total_size {
                if cancel_flag.load(Ordering::Relaxed) {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part_path).await;
                    bail!("__CANCELLED__");
                }
                let to_read = ((total_size - done) as usize).min(buf.len());
                let n = tls.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    // Preserve `.part` file on unexpected EOF so next retry resumes cleanly!
                    let _ = file.flush().await;
                    bail!("unexpected EOF during download ({done}/{total_size})");
                }
                if resume_offset == 0 {
                    hasher.update(&buf[..n]);
                }
                file.write_all(&buf[..n]).await?;
                done += n as u64;
                state.pace_bulk_transfer(n as u64).await;

                if last_update.elapsed().as_millis() >= 150 || done == total_size {
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    let delta = done.saturating_sub(resume_offset);
                    if let Some(t) = state.transfers.write().await.get_mut(&transfer_id) {
                        t.bytes_done = done;
                        t.speed_bps = (delta as f64 / elapsed) as u64;
                    }
                    last_update = Instant::now();
                }
            }
            file.flush().await?;
            drop(file);

            let final_sha = if resume_offset > 0 {
                // Compute full SHA-256 across the complete resumed file.
                let mut f = tokio::fs::File::open(&part_path).await?;
                let mut full_hasher = Sha256::new();
                loop {
                    let n = f.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    full_hasher.update(&buf[..n]);
                }
                hex::encode(full_hasher.finalize())
            } else {
                hex::encode(hasher.finalize())
            };

            if local_dest_path.exists() {
                let _ = tokio::fs::remove_file(&local_dest_path).await;
            }
            tokio::fs::rename(&part_path, &local_dest_path).await?;
            Ok((done, final_sha))
        }
        .await;

        state.transfer_cancels.write().await.remove(&transfer_id);
        let mut map = state.transfers.write().await;
        if let Some(t) = map.get_mut(&transfer_id) {
            t.finished_at = Some(Utc::now());
            match res {
                Ok((bytes, sha)) => {
                    t.bytes_done = bytes;
                    t.total_bytes = bytes;
                    t.sha256 = Some(sha);
                    t.status = TransferStatus::Completed;
                }
                Err(err) if err.to_string() == "__CANCELLED__" => {
                    t.status = TransferStatus::Cancelled;
                    t.error = Some("已取消".into());
                }
                Err(err) => {
                    t.status = TransferStatus::Failed;
                    t.error = Some(err.to_string());
                }
            }
        }
    });

    Ok(transfer_id)
}

/// Upload a local file to a paired peer's whitelisted share with progress & SHA-256 verification.
pub async fn spawn_upload_transfer(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_rel_path: String,
    local_src_path: std::path::PathBuf,
    delete_src_after: bool,
) -> Result<Uuid> {
    let (ip, _, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let meta = tokio::fs::metadata(&local_src_path)
        .await
        .with_context(|| format!("local file not found: {}", local_src_path.display()))?;
    if !meta.is_file() {
        bail!("source path is not a regular file");
    }
    let total_size = meta.len();
    let local_id = state.config.read().await.device_id.0;
    let transfer_id = Uuid::new_v4();
    let file_name = Path::new(&remote_rel_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| remote_rel_path.clone());

    let cancel_flag = Arc::new(AtomicBool::new(false));
    state
        .transfer_cancels
        .write()
        .await
        .insert(transfer_id, cancel_flag.clone());

    state.transfers.write().await.insert(
        transfer_id,
        TransferRecord {
            transfer_id,
            direction: TransferDirection::Upload,
            peer_id,
            peer_name,
            file_name,
            rel_path: remote_rel_path.clone(),
            bytes_done: 0,
            total_bytes: total_size,
            speed_bps: 0,
            status: TransferStatus::Running,
            sha256: None,
            error: None,
            started_at: Utc::now(),
            finished_at: None,
        },
    );

    tokio::spawn(async move {
        let res: Result<(u64, String)> = async {
            let mut tls = connect_tls(&state, &ip, data_port, Some(fp)).await?;
            write_json_frame(
                &mut tls,
                &DataStreamHeader::Upload {
                    transfer_id,
                    sender_device_id: local_id,
                    auth_token: secret,
                    share_id: remote_share_id,
                    rel_path: remote_rel_path,
                    total_size,
                    overwrite: true,
                },
            )
            .await?;

            match read_json_frame(&mut tls).await? {
                DataStreamResponse::UploadReady => {}
                DataStreamResponse::Error { message, .. } => bail!(message),
                other => bail!("unexpected upload ready response: {other:?}"),
            }

            let mut file = tokio::fs::File::open(&local_src_path).await?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; STREAM_BUF_SIZE];
            let mut sent: u64 = 0;
            let started = Instant::now();
            let mut last_update = Instant::now();

            while sent < total_size {
                if cancel_flag.load(Ordering::Relaxed) {
                    if delete_src_after {
                        let _ = tokio::fs::remove_file(&local_src_path).await;
                    }
                    bail!("__CANCELLED__");
                }
                let to_read = ((total_size - sent) as usize).min(buf.len());
                let n = file.read(&mut buf[..to_read]).await?;
                if n == 0 {
                    bail!("unexpected EOF reading local file ({sent}/{total_size})");
                }
                hasher.update(&buf[..n]);
                tls.write_all(&buf[..n]).await?;
                sent += n as u64;
                state.pace_bulk_transfer(n as u64).await;

                if last_update.elapsed().as_millis() >= 150 || sent == total_size {
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    if let Some(t) = state.transfers.write().await.get_mut(&transfer_id) {
                        t.bytes_done = sent;
                        t.speed_bps = (sent as f64 / elapsed) as u64;
                    }
                    last_update = Instant::now();
                }
            }
            tls.flush().await?;
            drop(file);
            let local_sha = hex::encode(hasher.finalize());

            match read_json_frame(&mut tls).await? {
                DataStreamResponse::Completed {
                    bytes_transferred,
                    sha256,
                } => {
                    if sha256 != local_sha {
                        bail!("SHA-256 mismatch after upload: local={local_sha}, remote={sha256}");
                    }
                    if delete_src_after {
                        let _ = tokio::fs::remove_file(&local_src_path).await;
                    }
                    Ok((bytes_transferred, sha256))
                }
                DataStreamResponse::Error { message, .. } => bail!(message),
                other => bail!("unexpected upload completion response: {other:?}"),
            }
        }
        .await;

        state.transfer_cancels.write().await.remove(&transfer_id);
        let mut map = state.transfers.write().await;
        if let Some(t) = map.get_mut(&transfer_id) {
            t.finished_at = Some(Utc::now());
            match res {
                Ok((bytes, sha)) => {
                    t.bytes_done = bytes;
                    t.sha256 = Some(sha);
                    t.status = TransferStatus::Completed;
                }
                Err(err) if err.to_string() == "__CANCELLED__" => {
                    t.status = TransferStatus::Cancelled;
                    t.error = Some("已取消".into());
                }
                Err(err) => {
                    t.status = TransferStatus::Failed;
                    t.error = Some(err.to_string());
                }
            }
        }
    });

    Ok(transfer_id)
}

/// Recursively download an entire folder from a paired peer into a local share.
pub async fn spawn_download_folder(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_folder_rel: String,
    dest_share_id: Uuid,
    dest_base_rel: String,
) -> Result<usize> {
    let mut file_queue: Vec<(String, String)> = Vec::new();
    let mut dirs_to_walk: Vec<String> = vec![remote_folder_rel.clone()];
    let folder_name = Path::new(&remote_folder_rel)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    let norm_prefix = remote_folder_rel.trim_matches('/');

    while let Some(dir) = dirs_to_walk.pop() {
        let entries = remote_list_dir(&state, peer_id, remote_share_id, dir).await?;
        for entry in entries {
            if entry.is_dir {
                dirs_to_walk.push(entry.rel_path);
            } else {
                let suffix = entry
                    .rel_path
                    .strip_prefix(norm_prefix)
                    .unwrap_or(&entry.rel_path)
                    .trim_start_matches('/');
                let rel_under_folder = if suffix.is_empty() {
                    entry.name.clone()
                } else {
                    format!("{folder_name}/{suffix}")
                };
                let target_rel = if dest_base_rel.trim().is_empty() {
                    rel_under_folder
                } else {
                    format!("{}/{}", dest_base_rel.trim_matches('/'), rel_under_folder)
                };
                file_queue.push((entry.rel_path, target_rel));
                if file_queue.len() >= 10_000 {
                    break;
                }
            }
        }
    }

    let count = file_queue.len();
    if count == 0 {
        return Ok(0);
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(3));
    tokio::spawn(async move {
        for (remote_rel, local_rel) in file_queue {
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let dest_path = match state
                .shares
                .read()
                .await
                .resolve_for_upload_with_parents(dest_share_id, &local_rel)
            {
                Ok(p) => p,
                Err(_) => {
                    drop(permit);
                    continue;
                }
            };
            let st = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(tid) = spawn_download_transfer(
                    st.clone(),
                    peer_id,
                    remote_share_id,
                    remote_rel,
                    dest_path,
                )
                .await
                {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let done = st
                            .transfers
                            .read()
                            .await
                            .get(&tid)
                            .map(|t| t.status != TransferStatus::Running)
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                }
            });
        }
    });

    Ok(count)
}

/// Recursively upload a local whitelisted folder to a paired peer's share.
pub async fn spawn_upload_folder(
    state: Arc<AppState>,
    peer_id: Uuid,
    remote_share_id: Uuid,
    remote_base_rel: String,
    local_share_id: Uuid,
    local_folder_rel: String,
) -> Result<usize> {
    let collected = state
        .shares
        .read()
        .await
        .collect_files_recursive(local_share_id, &local_folder_rel)?;
    let count = collected.len();
    if count == 0 {
        return Ok(0);
    }

    let folder_name = Path::new(&local_folder_rel)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "folder".into());
    let norm_prefix = local_folder_rel.trim_matches('/');

    let mut plan: Vec<(std::path::PathBuf, String)> = Vec::with_capacity(count);
    for (rel, abs_path, _) in collected {
        let suffix = rel
            .strip_prefix(norm_prefix)
            .unwrap_or(&rel)
            .trim_start_matches('/');
        let rel_under_folder = if suffix.is_empty() {
            folder_name.clone()
        } else {
            format!("{folder_name}/{suffix}")
        };
        let target_remote = if remote_base_rel.trim().is_empty() {
            rel_under_folder
        } else {
            format!("{}/{}", remote_base_rel.trim_matches('/'), rel_under_folder)
        };
        plan.push((abs_path, target_remote));
    }

    let sem = Arc::new(tokio::sync::Semaphore::new(3));
    tokio::spawn(async move {
        for (abs_path, remote_rel) in plan {
            let permit = match sem.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };
            let st = state.clone();
            tokio::spawn(async move {
                let _permit = permit;
                if let Ok(tid) = spawn_upload_transfer(
                    st.clone(),
                    peer_id,
                    remote_share_id,
                    remote_rel,
                    abs_path,
                    false,
                )
                .await
                {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
                        let done = st
                            .transfers
                            .read()
                            .await
                            .get(&tid)
                            .map(|t| t.status != TransferStatus::Running)
                            .unwrap_or(true);
                        if done {
                            break;
                        }
                    }
                }
            });
        }
    });

    Ok(count)
}

/// Download a remote file synchronously into `<state_dir>/open-cache/<peer_id>/`
/// so the user can open a remote Word/PPT/PDF directly with their native Windows app.
pub async fn download_remote_to_open_cache(
    state: &AppState,
    peer_id: Uuid,
    remote_share_id: Uuid,
    rel_path: String,
) -> Result<std::path::PathBuf> {
    let (ip, _, data_port, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let local_id = state.config.read().await.device_id.0;
    let file_name = Path::new(&rel_path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty() && !n.contains(".."))
        .unwrap_or_else(|| "remote-file.bin".into());

    let cache_dir = state.state_dir.join("open-cache").join(peer_id.to_string());
    tokio::fs::create_dir_all(&cache_dir).await?;
    let dest = cache_dir.join(&file_name);

    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::Download {
            transfer_id: Uuid::new_v4(),
            sender_device_id: local_id,
            auth_token: secret,
            share_id: remote_share_id,
            rel_path,
            offset: 0,
            max_bytes: None,
        },
    )
    .await?;

    let total_size = match read_json_frame(&mut tls).await? {
        DataStreamResponse::DownloadReady { total_size, .. } => total_size,
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("unexpected download response: {other:?}"),
    };

    let part = cache_dir.join(format!(".open-{}.part", Uuid::new_v4()));
    let mut file = tokio::fs::File::create(&part).await?;
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut done: u64 = 0;
    while done < total_size {
        let to_read = ((total_size - done) as usize).min(buf.len());
        let n = tls.read(&mut buf[..to_read]).await?;
        if n == 0 {
            let _ = tokio::fs::remove_file(&part).await;
            bail!("下载中断 ({done}/{total_size})");
        }
        file.write_all(&buf[..n]).await?;
        done += n as u64;
    }
    file.flush().await?;
    drop(file);
    if dest.exists() {
        let _ = tokio::fs::remove_file(&dest).await;
    }
    tokio::fs::rename(&part, &dest).await?;
    Ok(dest)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SpeedtestResult {
    pub peer_id: Uuid,
    pub peer_name: String,
    pub peer_ip: String,
    pub rtt_min_ms: f64,
    pub rtt_avg_ms: f64,
    pub rtt_max_ms: f64,
    pub bytes_transferred: u64,
    pub duration_ms: u64,
    pub throughput_mbps: f64,
    pub throughput_mbytes_per_sec: f64,
}

/// Measure real TLS 1.3 control RTT (5 Ping/Pong rounds) + bulk Data channel throughput.
pub async fn run_peer_speedtest(
    state: &AppState,
    peer_id: Uuid,
    megabytes: u64,
) -> Result<SpeedtestResult> {
    let (ip, control_port, data_port, fp, secret, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;

    // 1. Measure 5 RTT Ping/Pong samples over TLS 1.3 Control channel
    let (mut ctrl_tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    let mut rtts = Vec::with_capacity(5);
    for seq in 1..=5u64 {
        let t0 = Instant::now();
        write_json_frame(&mut ctrl_tls, &ControlMessage::Ping { seq }).await?;
        match read_json_frame(&mut ctrl_tls).await? {
            ControlMessage::Pong { seq: s } if s == seq => {
                rtts.push(t0.elapsed().as_secs_f64() * 1000.0);
            }
            other => bail!("unexpected ping reply: {other:?}"),
        }
    }
    let rtt_min_ms = rtts.iter().copied().fold(f64::INFINITY, f64::min);
    let rtt_max_ms = rtts.iter().copied().fold(0.0_f64, f64::max);
    let rtt_avg_ms = rtts.iter().sum::<f64>() / rtts.len().max(1) as f64;

    // 2. Measure Gigabit TLS 1.3 synthetic data channel throughput (no disk bottleneck)
    let target_bytes = (megabytes.clamp(4, 64)) * 1024 * 1024;
    let local_id = state.config.read().await.device_id.0;
    let mut data_tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    write_json_frame(
        &mut data_tls,
        &DataStreamHeader::Benchmark {
            sender_device_id: local_id,
            auth_token: secret,
            bytes: target_bytes,
        },
    )
    .await?;

    let stream_bytes = match read_json_frame(&mut data_tls).await? {
        DataStreamResponse::BenchmarkReady { bytes } => bytes,
        DataStreamResponse::Error { message, .. } => bail!(message),
        other => bail!("unexpected benchmark response: {other:?}"),
    };

    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let started = Instant::now();
    let mut received: u64 = 0;
    while received < stream_bytes {
        let to_read = ((stream_bytes - received) as usize).min(buf.len());
        let n = data_tls.read(&mut buf[..to_read]).await?;
        if n == 0 {
            bail!("speedtest stream ended early ({received}/{stream_bytes})");
        }
        received += n as u64;
    }
    let elapsed_secs = started.elapsed().as_secs_f64().max(0.0001);
    let duration_ms = started.elapsed().as_millis() as u64;
    let mbytes_per_sec = (received as f64 / (1024.0 * 1024.0)) / elapsed_secs;
    let mbps = (received as f64 * 8.0 / 1_000_000.0) / elapsed_secs;

    Ok(SpeedtestResult {
        peer_id,
        peer_name,
        peer_ip: ip,
        rtt_min_ms,
        rtt_avg_ms,
        rtt_max_ms,
        bytes_transferred: received,
        duration_ms,
        throughput_mbps: mbps,
        throughput_mbytes_per_sec: mbytes_per_sec,
    })
}

pub(super) async fn stream_file_exact<W>(writer: &mut W, path: &Path, expected_size: u64) -> Result<()>
where
    W: AsyncWriteExt + Unpin,
{
    let mut file = tokio::fs::File::open(path)
        .await
        .with_context(|| format!("failed to open {}", path.display()))?;
    let mut buf = vec![0u8; STREAM_BUF_SIZE];
    let mut sent: u64 = 0;
    while sent < expected_size {
        let to_read = ((expected_size - sent) as usize).min(buf.len());
        let n = file.read(&mut buf[..to_read]).await?;
        if n == 0 {
            bail!(
                "local binary {} truncated during stream ({sent}/{expected_size})",
                path.display()
            );
        }
        writer.write_all(&buf[..n]).await?;
        sent += n as u64;
    }
    Ok(())
}
