//! Outbound TLS 1.3 client for pairing, remote directory RPCs, streaming transfers,
//! and Range-aware remote previews.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{bail, Context, Result};
use chrono::Utc;
use linkdesk_display_engine::{
    find_best_matching_mode, inject_display_input, list_display_modes, list_displays,
    set_monitor_resolution, DisplayInfo, DisplayRole, DisplaySessionStatus, EncodedPacket,
    MonitorCapturer, TileEncoder,
};
use linkdesk_kvm_engine::{
    spawn_clipboard_watcher, start_capture, stop_capture, ClipboardGuard,
};
use linkdesk_proto::{
    derive_pairing_code, read_json_frame, sha256_hex, write_binary_frame, write_json_frame,
    AudioInventorySnapshot, ChannelKind, ControlMessage, DataStreamHeader, DataStreamResponse,
    DisplayInputEvent, FileEntry, KvmFrame, PeerSummary, QuickScreenAction, ScreenControlPatch,
    ScreenControlState, ShareSummary,
};
use rustls::pki_types::ServerName;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_rustls::client::TlsStream;
use tokio_rustls::TlsConnector;
use tracing::{debug, info};
use uuid::Uuid;

use crate::config::TrustedPeer;
use crate::state::{AppState, PairAttemptStatus, TransferDirection, TransferRecord, TransferStatus};
use crate::updater::{inspect_local_build, PeerUpdatePushResult};

mod rpc;
mod transfers;
mod kvm;
mod display_update;

pub use rpc::*;
pub use transfers::*;
pub use kvm::*;
pub use display_update::*;

pub(super) const STREAM_BUF_SIZE: usize = 256 * 1024;

pub async fn connect_tls(
    state: &AppState,
    ip: &str,
    port: u16,
    expected_fp: Option<String>,
) -> Result<TlsStream<TcpStream>> {
    let addr = format!("{ip}:{port}");
    let tcp = TcpStream::connect(&addr)
        .await
        .with_context(|| format!("failed to connect to {addr}"))?;
    let _ = tcp.set_nodelay(true);
    let client_cfg = state.identity.build_client_config(expected_fp);
    let connector = TlsConnector::from(client_cfg);
    let server_name = ServerName::try_from("linkdesk.local".to_string())?;
    let tls = connector
        .connect(server_name, tcp)
        .await
        .with_context(|| format!("TLS handshake failed with {addr}"))?;
    Ok(tls)
}

pub(super) async fn open_control_session(
    state: &AppState,
    ip: &str,
    control_port: u16,
    expected_fp: &str,
) -> Result<(TlsStream<TcpStream>, PeerSummary, bool)> {
    let mut tls = connect_tls(state, ip, control_port, Some(expected_fp.to_string())).await?;
    let local_peer = state.local_peer_summary().await;
    write_json_frame(
        &mut tls,
        &ControlMessage::Hello {
            channel: ChannelKind::Control,
            peer: local_peer,
        },
    )
    .await?;
    match read_json_frame(&mut tls).await? {
        ControlMessage::HelloAck { peer, trusted } => Ok((tls, peer, trusted)),
        other => bail!("unexpected handshake reply: {other:?}"),
    }
}

/// Start an outbound 6-digit pairing handshake in the background, returning the code immediately.
pub async fn start_pairing(
    state: Arc<AppState>,
    device_id: Uuid,
    display_name: String,
    ip: String,
    control_port: u16,
    expected_fingerprint: String,
) -> Result<String> {
    let code = derive_pairing_code(&state.cert_fingerprint, &expected_fingerprint);
    state.pair_attempts.write().await.insert(
        device_id,
        PairAttemptStatus {
            device_id,
            display_name: display_name.clone(),
            pairing_code: code.clone(),
            status: "connecting".into(),
            message: None,
            updated_at: Utc::now(),
        },
    );

    let code_ret = code.clone();
    tokio::spawn(async move {
        let result: Result<()> = async {
            let (mut tls, remote_peer, already_trusted) =
                open_control_session(&state, &ip, control_port, &expected_fingerprint).await?;

            if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                entry.status = "waiting_approval".into();
                entry.message = Some("等待对端确认 6 位配对码…".into());
                entry.updated_at = Utc::now();
            }

            let _ = already_trusted;
            write_json_frame(
                &mut tls,
                &ControlMessage::PairRequest {
                    pairing_code: code.clone(),
                },
            )
            .await?;

            match read_json_frame(&mut tls).await? {
                ControlMessage::PairResponse {
                    accepted: true,
                    data_secret,
                    ..
                } => {
                    let secret = data_secret.unwrap_or_default();
                    {
                        let mut cfg = state.config.write().await;
                        cfg.trusted_peers.insert(
                            remote_peer.device_id.0,
                            TrustedPeer {
                                device_id: remote_peer.device_id.clone(),
                                display_name: remote_peer.display_name.clone(),
                                cert_fingerprint: remote_peer.cert_fingerprint.clone(),
                                last_known_ip: Some(ip.clone()),
                                control_port: remote_peer.control_port,
                                data_port: remote_peer.data_port,
                                data_secret: secret,
                                paired_at: Utc::now(),
                            },
                        );
                    }
                    let _ = state.persist_config().await;
                    if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                        entry.status = "accepted".into();
                        entry.message = Some("配对成功，已建立 TOFU 信任".into());
                        entry.updated_at = Utc::now();
                    }
                    info!(device = %remote_peer.display_name, "outbound pairing accepted");
                }
                ControlMessage::PairResponse {
                    accepted: false,
                    reason,
                    ..
                } => {
                    if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                        entry.status = "rejected".into();
                        entry.message = reason;
                        entry.updated_at = Utc::now();
                    }
                }
                other => bail!("unexpected pairing response: {other:?}"),
            }
            Ok(())
        }
        .await;

        if let Err(err) = result {
            if let Some(entry) = state.pair_attempts.write().await.get_mut(&device_id) {
                entry.status = "failed".into();
                entry.message = Some(err.to_string());
                entry.updated_at = Utc::now();
            }
        }
    });

    Ok(code_ret)
}
