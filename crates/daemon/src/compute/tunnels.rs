//! Encrypted TLS 1.3 localhost port tunneling with TX/RX counters.

use super::*;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveTunnelInfo {
    pub tunnel_id: Uuid,
    pub peer_id: Uuid,
    pub peer_name: String,
    pub label: String,
    pub local_port: u16,
    pub remote_port: u16,
    pub active_connections: usize,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub started_at: DateTime<Utc>,
}

pub(super) struct ManagedTunnel {
    tunnel_id: Uuid,
    peer_id: Uuid,
    peer_name: String,
    label: String,
    local_port: u16,
    remote_port: u16,
    active_connections: Arc<AtomicUsize>,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
    started_at: DateTime<Utc>,
    shutdown_tx: watch::Sender<bool>,
}

#[derive(Default)]
pub struct TunnelManager {
    tunnels: Arc<RwLock<HashMap<Uuid, ManagedTunnel>>>,
}

impl TunnelManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn list(&self) -> Vec<ActiveTunnelInfo> {
        let mut out: Vec<ActiveTunnelInfo> = self
            .tunnels
            .read()
            .await
            .values()
            .map(|t| ActiveTunnelInfo {
                tunnel_id: t.tunnel_id,
                peer_id: t.peer_id,
                peer_name: t.peer_name.clone(),
                label: t.label.clone(),
                local_port: t.local_port,
                remote_port: t.remote_port,
                active_connections: t.active_connections.load(Ordering::Relaxed),
                bytes_tx: t.bytes_tx.load(Ordering::Relaxed),
                bytes_rx: t.bytes_rx.load(Ordering::Relaxed),
                started_at: t.started_at,
            })
            .collect();
        out.sort_by_key(|t| (t.local_port, t.remote_port));
        out
    }

    pub async fn open_tunnel(
        &self,
        state: Arc<AppState>,
        peer_id: Uuid,
        local_port: u16,
        remote_port: u16,
        label: Option<String>,
    ) -> Result<ActiveTunnelInfo> {
        if local_port == 0 || remote_port == 0 {
            bail!("本地端口和远端端口必须大于 0");
        }
        // Prevent duplicate listener on the same local_port.
        if self
            .tunnels
            .read()
            .await
            .values()
            .any(|t| t.local_port == local_port)
        {
            bail!("本地端口 {local_port} 已被现有隧道占用");
        }

        let (_, _, _, _, _, peer_name) = state
            .resolve_peer_endpoint(peer_id)
            .await
            .context("目标电脑未配对或当前离线")?;

        let bind_addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, local_port);
        let listener = TcpListener::bind(bind_addr)
            .await
            .with_context(|| format!("无法绑定本地端口 127.0.0.1:{local_port}（可能已被其他程序占用）"))?;

        let tunnel_id = Uuid::new_v4();
        let label = label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| format!("Port {remote_port}"));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let bytes_tx = Arc::new(AtomicU64::new(0));
        let bytes_rx = Arc::new(AtomicU64::new(0));
        let started_at = Utc::now();
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let info = ActiveTunnelInfo {
            tunnel_id,
            peer_id,
            peer_name: peer_name.clone(),
            label: label.clone(),
            local_port,
            remote_port,
            active_connections: 0,
            bytes_tx: 0,
            bytes_rx: 0,
            started_at,
        };

        self.tunnels.write().await.insert(
            tunnel_id,
            ManagedTunnel {
                tunnel_id,
                peer_id,
                peer_name,
                label,
                local_port,
                remote_port,
                active_connections: active_connections.clone(),
                bytes_tx: bytes_tx.clone(),
                bytes_rx: bytes_rx.clone(),
                started_at,
                shutdown_tx,
            },
        );

        let tunnels_map = self.tunnels.clone();
        tokio::spawn(async move {
            info!(%tunnel_id, local_port, remote_port, "encrypted TLS port tunnel listening");
            loop {
                tokio::select! {
                    changed = shutdown_rx.changed() => {
                        if changed.is_err() || *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    accept_res = listener.accept() => {
                        let Ok((mut local_stream, _)) = accept_res else {
                            break;
                        };
                        let _ = local_stream.set_nodelay(true);
                        let st = state.clone();
                        let active_c = active_connections.clone();
                        let b_tx = bytes_tx.clone();
                        let b_rx = bytes_rx.clone();
                        tokio::spawn(async move {
                            active_c.fetch_add(1, Ordering::Relaxed);
                            let res = forward_single_tunnel_conn(
                                &st,
                                peer_id,
                                remote_port,
                                &mut local_stream,
                                &b_tx,
                                &b_rx,
                            )
                            .await;
                            if let Err(err) = res {
                                debug!(%err, remote_port, "tunnel connection closed with error");
                            }
                            active_c.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }
            }
            tunnels_map.write().await.remove(&tunnel_id);
            info!(%tunnel_id, local_port, remote_port, "encrypted TLS port tunnel stopped");
        });

        Ok(info)
    }

    pub async fn close_tunnel(&self, tunnel_id: Uuid) -> Result<()> {
        let removed = self.tunnels.write().await.remove(&tunnel_id);
        match removed {
            Some(t) => {
                let _ = t.shutdown_tx.send(true);
                Ok(())
            }
            None => bail!("未找到端口隧道 {tunnel_id}"),
        }
    }

    pub async fn close_all(&self) {
        let all: Vec<ManagedTunnel> = self
            .tunnels
            .write()
            .await
            .drain()
            .map(|(_, v)| v)
            .collect();
        for t in all {
            let _ = t.shutdown_tx.send(true);
        }
    }
}

/// Stream wrapper that increments atomic TX (read from local -> sent to peer) and
/// RX (received from peer -> written to local) byte counters in real time on every I/O chunk,
/// so long-lived connections and abruptly reset HTTP sockets still report accurate traffic.
pub(super) struct CountingStream<'a, S> {
    inner: &'a mut S,
    bytes_tx: Arc<AtomicU64>,
    bytes_rx: Arc<AtomicU64>,
}

impl<'a, S> CountingStream<'a, S> {
    pub(super) fn new(inner: &'a mut S, bytes_tx: Arc<AtomicU64>, bytes_rx: Arc<AtomicU64>) -> Self {
        Self {
            inner,
            bytes_tx,
            bytes_rx,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CountingStream<'_, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let res = Pin::new(&mut *self.inner).poll_read(cx, buf);
        if let Poll::Ready(Ok(())) = &res {
            let delta = buf.filled().len().saturating_sub(before) as u64;
            if delta > 0 {
                self.bytes_tx.fetch_add(delta, Ordering::Relaxed);
            }
        }
        res
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CountingStream<'_, S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut *self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &res {
            if *n > 0 {
                self.bytes_rx.fetch_add(*n as u64, Ordering::Relaxed);
            }
        }
        res
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}

pub(super) async fn forward_single_tunnel_conn(
    state: &AppState,
    peer_id: Uuid,
    remote_port: u16,
    local_stream: &mut tokio::net::TcpStream,
    bytes_tx: &Arc<AtomicU64>,
    bytes_rx: &Arc<AtomicU64>,
) -> Result<()> {
    let (ip, _, data_port, fp, secret, _) = state
        .resolve_peer_endpoint(peer_id)
        .await
        .context("peer offline")?;
    let mut tls = connect_tls(state, &ip, data_port, Some(fp)).await?;
    let _ = tls.get_ref().0.set_nodelay(true);
    let self_id = state.config.read().await.device_id.0;
    write_json_frame(
        &mut tls,
        &DataStreamHeader::TunnelOpen {
            sender_device_id: self_id,
            auth_token: secret,
            target_port: remote_port,
        },
    )
    .await?;
    match read_json_frame::<_, DataStreamResponse>(&mut tls).await? {
        DataStreamResponse::TunnelReady => {}
        DataStreamResponse::Error { message, .. } => {
            warn!(remote_port, %message, "host rejected port tunnel");
            let _ = local_stream.shutdown().await;
            bail!("{message}");
        }
        other => bail!("unexpected tunnel handshake response: {other:?}"),
    }

        let mut counted_local =
        CountingStream::new(local_stream, bytes_tx.clone(), bytes_rx.clone());
    let _ = tokio::io::copy_bidirectional(&mut counted_local, &mut tls).await?;
    Ok(())
}

// ---------- Long-Running Host Managed Compute Services (No Timeout, Health Probe, Kill Switch) ----------
