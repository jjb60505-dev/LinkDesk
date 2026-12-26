//! Dual-channel TLS 1.3 TCP listeners (control signaling + authenticated bulk file streams).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use chrono::Utc;
use linkdesk_audio_engine::{
    enumerate_inventory as enumerate_audio_inventory, pcm_i16_peak, set_endpoint_state,
    set_session_state, spawn_capture_stream, spawn_render_stream, AudioChunk, CaptureMode,
    RenderLiveParams,
};
use linkdesk_display_engine::{list_displays, DisplayRole, DisplaySessionStatus};
use linkdesk_kvm_engine::{
    apply_remote_frame, release_capture_at, spawn_clipboard_watcher, ClientEdgeTracker,
    ClipboardGuard,
};
use linkdesk_proto::{
    decode_audio_frame, derive_pairing_code, encode_audio_frame, read_binary_frame,
    read_json_frame, write_binary_frame, write_json_frame, AudioSourceKind, ChannelKind,
    ControlMessage, DataStreamHeader, DataStreamResponse, DisplayInputEvent, KvmFrame, PeerSummary,
    AUDIO_CANONICAL_CHANNELS, AUDIO_CANONICAL_SAMPLE_RATE,
};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::config::TrustedPeer;
use crate::state::{AppState, PendingPairingEntry, PendingPairingView};
use crate::updater::{
    spawn_detached_self_updater, validate_executable_header, MAX_UPDATE_BINARY_BYTES,
};

mod control;
mod kvm_display;
mod data;

use control::*;
use kvm_display::*;
use data::*;

pub(super) const STREAM_BUF_SIZE: usize = 256 * 1024;

pub(super) fn generate_data_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub async fn run_control_server(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: Arc<AppState>,
) -> Result<()> {
    let bind_addr = listener.local_addr()?;
    info!(%bind_addr, "control TLS server listening");

    loop {
        let (tcp, peer_addr) = listener.accept().await?;
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_control_conn(tcp, peer_addr, acceptor, state).await {
                debug!(%peer_addr, %err, "control connection closed");
            }
        });
    }
}

pub async fn run_data_server(
    listener: TcpListener,
    acceptor: TlsAcceptor,
    state: Arc<AppState>,
) -> Result<()> {
    let bind_addr = listener.local_addr()?;
    info!(%bind_addr, "bulk data TLS server listening");

    loop {
        let (tcp, peer_addr) = listener.accept().await?;
        let acceptor = acceptor.clone();
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_data_conn(tcp, peer_addr, acceptor, state).await {
                debug!(%peer_addr, %err, "data connection closed");
            }
        });
    }
}

pub(super) async fn verify_data_auth(state: &AppState, sender_device_id: Uuid, auth_token: &str) -> bool {
    if auth_token.is_empty() {
        return false;
    }
    let cfg = state.config.read().await;
    cfg.trusted_peers
        .get(&sender_device_id)
        .map(|p| !p.data_secret.is_empty() && p.data_secret == auth_token)
        .unwrap_or(false)
}
