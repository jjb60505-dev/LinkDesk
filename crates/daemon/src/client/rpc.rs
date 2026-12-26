//! Control-plane RPC helpers for files, audio, screen control, compute, and net-share.

use super::*;

pub async fn remote_list_shares(state: &AppState, peer_id: Uuid) -> Result<Vec<ShareSummary>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    write_json_frame(&mut tls, &ControlMessage::ListShares).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::SharesList { shares } => Ok(shares),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

pub async fn remote_list_dir(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
) -> Result<Vec<FileEntry>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    let request_id = Uuid::new_v4();
    write_json_frame(
        &mut tls,
        &ControlMessage::ListDir {
            request_id,
            share_id,
            rel_path,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::DirListing { entries, .. } => Ok(entries),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

pub async fn remote_search_files(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    query: String,
    max_results: u32,
) -> Result<Vec<FileEntry>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    let request_id = Uuid::new_v4();
    write_json_frame(
        &mut tls,
        &ControlMessage::SearchFiles {
            request_id,
            share_id,
            query,
            max_results,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::SearchResults { entries, .. } => Ok(entries),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

pub async fn remote_action(
    state: &AppState,
    peer_id: Uuid,
    msg: ControlMessage,
) -> Result<()> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer not paired or address unknown")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("remote peer does not recognize this device as trusted; please re-pair");
    }
    write_json_frame(&mut tls, &msg).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ActionOk { .. } => Ok(()),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected response: {other:?}"),
    }
}

/// Push a text snippet directly to a paired peer's clipboard over TLS 1.3 (works even when KVM is idle).
pub async fn push_clipboard_text(state: &AppState, peer_id: Uuid, text: String) -> Result<()> {
    let (_, _, _, _, _, peer_name) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    remote_action(
        state,
        peer_id,
        ControlMessage::PushClipboard { text: text.clone() },
    )
    .await?;
    state.record_clipboard_text(&text, "sent", &peer_name).await;
    Ok(())
}

/// Best-effort broadcast of our local ICS network sharing state to all paired peers over TLS 1.3.
pub async fn broadcast_network_share_notice(
    state: &Arc<AppState>,
    active: bool,
    gateway_ip: Option<String>,
    uplink_name: Option<String>,
) {
    let peer_ids: Vec<Uuid> = state
        .config
        .read()
        .await
        .trusted_peers
        .keys()
        .copied()
        .collect();
    for peer_id in peer_ids {
        let st = state.clone();
        let gw = gateway_ip.clone();
        let up = uplink_name.clone();
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                std::time::Duration::from_millis(2500),
                remote_action(
                    &st,
                    peer_id,
                    ControlMessage::NetworkShareNotice {
                        active,
                        gateway_ip: gw,
                        uplink_name: up,
                    },
                ),
            )
            .await;
        });
    }
}

/// Best-effort pull of paired peers' live Windows ICS network sharing state over TLS 1.3.
pub async fn sync_peer_network_share_offers(state: &Arc<AppState>) {
    let peer_ids: Vec<Uuid> = {
        let cfg = state.config.read().await;
        let discovered = state.discovered_peers.read().await;
        cfg.trusted_peers
            .keys()
            .copied()
            .filter(|id| {
                discovered.contains_key(id)
                    || cfg
                        .trusted_peers
                        .get(id)
                        .and_then(|p| p.last_known_ip.as_ref())
                        .is_some()
            })
            .collect()
    };

    let mut handles = Vec::new();
    for peer_id in peer_ids {
        let st = state.clone();
        handles.push(tokio::spawn(async move {
            let Some((ip, control_port, _, fp, _, peer_name)) =
                st.resolve_peer_endpoint(peer_id).await
            else {
                return;
            };
            let res = tokio::time::timeout(std::time::Duration::from_millis(2200), async {
                let (mut tls, _, trusted) =
                    open_control_session(&st, &ip, control_port, &fp).await?;
                if !trusted {
                    return Ok::<_, anyhow::Error>(None);
                }
                write_json_frame(&mut tls, &ControlMessage::QueryNetworkShare).await?;
                match read_json_frame(&mut tls).await? {
                    ControlMessage::NetworkShareNotice {
                        active,
                        gateway_ip,
                        uplink_name,
                    } => Ok(Some((active, gateway_ip, uplink_name))),
                    _ => Ok(None),
                }
            })
            .await;

            if let Ok(Ok(Some((active, gateway_ip, uplink_name)))) = res {
                if active {
                    let gw = gateway_ip.unwrap_or(ip);
                    st.peer_netshare_offers.write().await.insert(
                        peer_id,
                        crate::netshare::PeerNetShareOffer {
                            peer_id,
                            peer_name,
                            active: true,
                            gateway_ip: gw,
                            uplink_name,
                            updated_at: Utc::now(),
                        },
                    );
                } else {
                    st.peer_netshare_offers.write().await.remove(&peer_id);
                }
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }
}

pub async fn remote_hardware_stats(
    state: &AppState,
    peer_id: Uuid,
) -> Result<linkdesk_proto::HostHardwareStats> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(&mut tls, &ControlMessage::QueryHardwareStats).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::HardwareStats { stats } => Ok(stats),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected hardware stats response: {other:?}"),
    }
}

pub async fn remote_read_file_text(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
    max_bytes: u32,
) -> Result<(String, u64, bool)> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::ReadShareFileText {
            request_id: Uuid::new_v4(),
            share_id,
            rel_path,
            max_bytes: max_bytes.clamp(1024, 512 * 1024),
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ShareFileText {
            content,
            total_bytes,
            truncated,
            ..
        } => Ok((content, total_bytes, truncated)),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected read file response: {other:?}"),
    }
}

pub async fn remote_write_file_text(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_path: String,
    content: String,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::WriteShareFileText {
            request_id: Uuid::new_v4(),
            share_id,
            rel_path,
            content,
        },
    )
    .await
}

pub async fn remote_start_command(
    state: &AppState,
    peer_id: Uuid,
    share_id: Uuid,
    rel_cwd: String,
    command: String,
    timeout_secs: u32,
) -> Result<linkdesk_proto::AgentTaskSummary> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::StartRemoteCommand {
            request_id: Uuid::new_v4(),
            share_id,
            rel_cwd,
            command,
            timeout_secs,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::RemoteCommandStarted { task, .. } => Ok(task),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected start command response: {other:?}"),
    }
}

pub async fn remote_list_tasks(
    state: &AppState,
    peer_id: Uuid,
) -> Result<Vec<linkdesk_proto::AgentTaskSummary>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(&mut tls, &ControlMessage::QueryRemoteTasks).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::RemoteTasksList { tasks } => Ok(tasks),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected list tasks response: {other:?}"),
    }
}

pub async fn remote_get_task_logs(
    state: &AppState,
    peer_id: Uuid,
    task_id: Uuid,
    tail_bytes: u32,
) -> Result<linkdesk_proto::AgentTaskLogsResponse> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::GetRemoteTaskLogs {
            request_id: Uuid::new_v4(),
            task_id,
            tail_bytes,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::RemoteTaskLogs { logs, .. } => Ok(logs),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected task logs response: {other:?}"),
    }
}

pub async fn remote_kill_task(state: &AppState, peer_id: Uuid, task_id: Uuid) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::KillRemoteTask {
            request_id: Uuid::new_v4(),
            task_id,
        },
    )
    .await
}

pub async fn remote_list_managed_services(
    state: &AppState,
    peer_id: Uuid,
) -> Result<Vec<linkdesk_proto::ManagedServiceView>> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(&mut tls, &ControlMessage::QueryManagedServices).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServicesList { services } => Ok(services),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected list managed services response: {other:?}"),
    }
}

pub async fn remote_start_managed_service(
    state: &AppState,
    peer_id: Uuid,
    service_id: Uuid,
) -> Result<linkdesk_proto::ManagedServiceView> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::StartManagedService {
            request_id: Uuid::new_v4(),
            service_id,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServiceActionResult { service, .. } => Ok(service),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected start managed service response: {other:?}"),
    }
}

pub async fn remote_stop_managed_service(
    state: &AppState,
    peer_id: Uuid,
    service_id: Uuid,
) -> Result<linkdesk_proto::ManagedServiceView> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::StopManagedService {
            request_id: Uuid::new_v4(),
            service_id,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServiceActionResult { service, .. } => Ok(service),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected stop managed service response: {other:?}"),
    }
}

pub async fn remote_get_managed_service_logs(
    state: &AppState,
    peer_id: Uuid,
    service_id: Uuid,
    tail_bytes: u32,
) -> Result<linkdesk_proto::ManagedServiceLogsResponse> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::GetManagedServiceLogs {
            request_id: Uuid::new_v4(),
            service_id,
            tail_bytes,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ManagedServiceLogs { logs, .. } => Ok(logs),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected managed service logs response: {other:?}"),
    }
}

pub async fn remote_capture_screen(
    state: &AppState,
    peer_id: Uuid,
    monitor_index: Option<u32>,
    max_width: u32,
) -> Result<linkdesk_proto::PeerScreenshotResponse> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端未配对或当前离线")?;
    let (mut tls, _, trusted) = open_control_session(state, &ip, control_port, &fp).await?;
    if !trusted {
        bail!("对端尚未信任本机，请重新配对");
    }
    write_json_frame(
        &mut tls,
        &ControlMessage::CapturePeerScreen {
            request_id: Uuid::new_v4(),
            monitor_index,
            max_width,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::PeerScreenCaptured { screenshot, .. } => Ok(screenshot),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected capture screen response: {other:?}"),
    }
}

pub async fn remote_gui_action(
    state: &AppState,
    peer_id: Uuid,
    action: linkdesk_proto::PeerGuiAction,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::ExecutePeerGuiAction {
            request_id: Uuid::new_v4(),
            action,
        },
    )
    .await
}

pub async fn remote_audio_inventory(
    state: &AppState,
    peer_id: Uuid,
) -> Result<AudioInventorySnapshot> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端离线或未配对")?;
    let (mut tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    write_json_frame(&mut tls, &ControlMessage::QueryAudioInventory).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::AudioInventory { inventory } => Ok(inventory),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected audio inventory response: {other:?}"),
    }
}

pub async fn remote_set_audio_endpoint_state(
    state: &AppState,
    peer_id: Uuid,
    device_id: String,
    volume: Option<f32>,
    muted: Option<bool>,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::SetAudioEndpointState {
            request_id: Uuid::new_v4(),
            device_id,
            volume,
            muted,
        },
    )
    .await
}

pub async fn remote_set_audio_session_state(
    state: &AppState,
    peer_id: Uuid,
    pid: u32,
    volume: Option<f32>,
    muted: Option<bool>,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::SetAudioSessionState {
            request_id: Uuid::new_v4(),
            pid,
            volume,
            muted,
        },
    )
    .await
}

pub async fn remote_screen_control_state(
    state: &AppState,
    peer_id: Uuid,
) -> Result<ScreenControlState> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端离线或未配对")?;
    let (mut tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    write_json_frame(&mut tls, &ControlMessage::QueryScreenControl).await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ScreenControlStatus { state } => Ok(state),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected screen control response: {other:?}"),
    }
}

pub async fn remote_apply_screen_control(
    state: &AppState,
    peer_id: Uuid,
    patch: ScreenControlPatch,
) -> Result<ScreenControlState> {
    let (ip, control_port, _, fp, _, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("对端离线或未配对")?;
    let (mut tls, _, _) = open_control_session(state, &ip, control_port, &fp).await?;
    let request_id = Uuid::new_v4();
    write_json_frame(
        &mut tls,
        &ControlMessage::ApplyScreenControl { request_id, patch },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::ScreenControlStatus { state } => Ok(state),
        ControlMessage::Error { message, .. } => bail!(message),
        other => bail!("unexpected screen control apply response: {other:?}"),
    }
}

pub async fn remote_execute_quick_screen_action(
    state: &AppState,
    peer_id: Uuid,
    action: QuickScreenAction,
) -> Result<()> {
    remote_action(
        state,
        peer_id,
        ControlMessage::ExecuteQuickScreenAction {
            request_id: Uuid::new_v4(),
            action,
        },
    )
    .await
}
