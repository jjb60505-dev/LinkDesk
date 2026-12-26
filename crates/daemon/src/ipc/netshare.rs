//! Windows ICS network sharing and link QoS IPC handlers.

use super::*;

#[derive(Debug, Deserialize)]
pub(super) struct NetShareStatusQuery {
    #[serde(default)]
    refresh: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct NetShareEnableRequest {
    public_adapter: Option<String>,
    private_adapter: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(super) struct NetShareJoinRequest {
    adapter_name: Option<String>,
    gateway_ip: Option<String>,
    #[serde(default)]
    dns_servers: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct NetShareActionResponse {
    message: String,
    status: NetShareStatus,
}

pub(super) async fn get_netshare_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<NetShareStatusQuery>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    if q.refresh || state.peer_netshare_offers.read().await.is_empty() {
        client::sync_peer_network_share_offers(&state).await;
    }
    let status = state.probe_netshare(q.refresh).await;
    Json(status).into_response()
}

pub(super) async fn post_netshare_enable(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NetShareEnableRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let current = state.probe_netshare(true).await;
    let public = req
        .public_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.suggested_public_adapter)
        .or(current.public_adapter);
    let private = req
        .private_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.suggested_private_adapter)
        .or(current.private_adapter);

    let (Some(pub_name), Some(priv_name)) = (public, private) else {
        return bad_request("未检测到可用的上网出口网卡或直连有线网卡，请先确认 Wi-Fi 和直连网线已连接");
    };

    let state_dir = state.state_dir.clone();
    let pub_clone = pub_name.clone();
    let priv_clone = priv_name.clone();
    let res = tokio::task::spawn_blocking(move || {
        netshare::enable_ics(&state_dir, &pub_clone, &priv_clone)
    })
    .await;

    match res {
        Ok(Ok(message)) => {
            {
                let mut cfg = state.config.write().await;
                cfg.netshare.preferred_public_adapter = Some(pub_name.clone());
                cfg.netshare.preferred_private_adapter = Some(priv_name.clone());
            }
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            client::broadcast_network_share_notice(
                &state,
                status.ics_active,
                if status.ics_active {
                    Some(status.gateway_ip.clone())
                } else {
                    None
                },
                status.public_adapter.clone(),
            )
            .await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_netshare_disable(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let state_dir = state.state_dir.clone();
    let res = tokio::task::spawn_blocking(move || netshare::disable_ics(&state_dir)).await;
    match res {
        Ok(Ok(message)) => {
            let status = state.probe_netshare(true).await;
            client::broadcast_network_share_notice(&state, false, None, None).await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_netshare_reactivate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NetShareEnableRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let current = state.probe_netshare(true).await;
    let public = req
        .public_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.public_adapter)
        .or(current.suggested_public_adapter);
    let private = req
        .private_adapter
        .filter(|s| !s.trim().is_empty())
        .or(current.private_adapter)
        .or(current.suggested_private_adapter);

    let (Some(pub_name), Some(priv_name)) = (public, private) else {
        return bad_request("未检测到可用于重新激活的上网出口网卡或直连网卡");
    };

    let state_dir = state.state_dir.clone();
    let pub_clone = pub_name.clone();
    let priv_clone = priv_name.clone();
    let res = tokio::task::spawn_blocking(move || {
        netshare::reactivate_ics(&state_dir, &pub_clone, &priv_clone)
    })
    .await;

    match res {
        Ok(Ok(message)) => {
            {
                let mut cfg = state.config.write().await;
                cfg.netshare.preferred_public_adapter = Some(pub_name);
                cfg.netshare.preferred_private_adapter = Some(priv_name);
            }
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            client::broadcast_network_share_notice(
                &state,
                status.ics_active,
                if status.ics_active {
                    Some(status.gateway_ip.clone())
                } else {
                    None
                },
                status.public_adapter.clone(),
            )
            .await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_netshare_join(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<NetShareJoinRequest>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let current = state.probe_netshare(true).await;
    let gateway_ip = req
        .gateway_ip
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            current
                .peer_offers
                .first()
                .map(|o| o.gateway_ip.clone())
        })
        .unwrap_or_else(|| "192.168.137.1".into());

    let preferred_priv = state
        .config
        .read()
        .await
        .netshare
        .preferred_private_adapter
        .clone();
    let adapter_name = req
        .adapter_name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            netshare::suggest_peer_join_adapter(
                &current.adapters,
                preferred_priv.as_deref(),
                &gateway_ip,
            )
        });

    let Some(adapter_name) = adapter_name else {
        return bad_request("未找到可用的有线直连网卡，请先插好网线或手动选择网卡");
    };

    // Save pre-join backup if we don't already have one so repeated joins never overwrite the original state.
    let need_backup = state.config.read().await.netshare.client_backup.is_none();
    if need_backup {
        if let Some(nic) = current.adapters.iter().find(|a| a.name == adapter_name) {
            let backup = AdapterBackup {
                adapter_name: nic.name.clone(),
                dhcp_enabled: nic.dhcp_enabled,
                ipv4: nic.ipv4.clone(),
                prefix_length: nic.prefix_length,
                default_gateway: nic.default_gateway.clone(),
                dns_servers: nic.dns_servers.clone(),
                saved_at: Utc::now(),
            };
            state.config.write().await.netshare.client_backup = Some(backup);
            let _ = state.persist_config().await;
        }
    }

    let state_dir = state.state_dir.clone();
    let adapter_clone = adapter_name.clone();
    let gw_clone = gateway_ip.clone();
    let dns = req.dns_servers;
    let res = tokio::task::spawn_blocking(move || {
        netshare::join_peer_network(&state_dir, &adapter_clone, &gw_clone, dns)
    })
    .await;

    match res {
        Ok(Ok(message)) => {
            state.config.write().await.netshare.preferred_private_adapter = Some(adapter_name);
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn post_netshare_restore(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    let backup = state.config.read().await.netshare.client_backup.clone();
    let Some(backup) = backup else {
        return bad_request("当前没有可还原的网卡备份快照");
    };

    let state_dir = state.state_dir.clone();
    let res =
        tokio::task::spawn_blocking(move || netshare::restore_peer_network(&state_dir, &backup))
            .await;

    match res {
        Ok(Ok(message)) => {
            state.config.write().await.netshare.client_backup = None;
            let _ = state.persist_config().await;
            let status = state.probe_netshare(true).await;
            Json(NetShareActionResponse { message, status }).into_response()
        }
        Ok(Err(err)) => bad_request(err.to_string()),
        Err(err) => bad_request(err.to_string()),
    }
}

pub(super) async fn get_qos_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    Json(state.qos_status().await).into_response()
}

pub(super) async fn post_qos_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut req): Json<QosConfig>,
) -> Response {
    if !check_auth(&headers, &state.ipc_token) {
        return unauthorized();
    }
    req.realtime_limit_mbps = req.realtime_limit_mbps.clamp(5, 200);
    req.manual_limit_mbps = req.manual_limit_mbps.min(200);
    state.config.write().await.qos = req;
    if let Err(err) = state.persist_config().await {
        return bad_request(err.to_string());
    }
    Json(state.qos_status().await).into_response()
}
