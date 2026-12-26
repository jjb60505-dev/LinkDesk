//! Interface ranking and UDP broadcast discovery for LinkDesk.
//! Prefers wired direct-link subnets (`192.168.137.x`, `169.254.x.x`) while still
//! supporting normal LAN interfaces and manual IP probing.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use chrono::{DateTime, Utc};
use if_addrs::IfAddr;
use linkdesk_proto::{DiscoveryBeacon, PeerSummary, DEFAULT_DISCOVERY_PORT};
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use thiserror::Error;
use tokio::net::UdpSocket;
use tracing::{debug, warn};

#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Ranking classification for local IPv4 interfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceTier {
    /// Highest preference: Windows ICS direct cable (`192.168.137.x`) or APIPA (`169.254.x.x`).
    DirectWired,
    /// Normal physical LAN (Ethernet / Wi-Fi private RFC1918 subnet).
    Lan,
    /// Virtual or host-only adapter (deprioritized / skipped by default).
    Virtual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalInterfaceInfo {
    pub name: String,
    pub ipv4: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub broadcast: Ipv4Addr,
    pub tier: InterfaceTier,
}

/// A discovered peer seen over the network.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub peer: PeerSummary,
    pub addr: SocketAddr,
    pub direct_link_hint: bool,
    pub last_seen: DateTime<Utc>,
}

fn is_virtual_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        "virtualbox",
        "vmware",
        "vmnet",
        "vethernet",
        "hyper-v",
        "vbox",
        "docker",
        "wsl",
        "loopback",
        "bluetooth",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}

fn compute_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    let ip_u = u32::from(ip);
    let mask_u = u32::from(mask);
    Ipv4Addr::from(ip_u | !mask_u)
}

fn classify_interface(name: &str, ip: Ipv4Addr) -> InterfaceTier {
    let octets = ip.octets();
    if is_virtual_name(name) {
        return InterfaceTier::Virtual;
    }
    // Windows ICS direct Ethernet subnet or link-local APIPA on a physical NIC.
    if (octets[0] == 192 && octets[1] == 168 && octets[2] == 137)
        || (octets[0] == 169 && octets[1] == 254)
    {
        return InterfaceTier::DirectWired;
    }
    InterfaceTier::Lan
}

/// Enumerate local IPv4 interfaces sorted by preference (direct wired first).
pub fn list_local_interfaces(include_virtual: bool) -> Result<Vec<LocalInterfaceInfo>, DiscoveryError> {
    let addrs = if_addrs::get_if_addrs()?;
    let mut result = Vec::new();
    for iface in addrs {
        if iface.is_loopback() {
            continue;
        }
        if let IfAddr::V4(v4) = iface.addr {
            let tier = classify_interface(&iface.name, v4.ip);
            if tier == InterfaceTier::Virtual && !include_virtual {
                continue;
            }
            let broadcast = v4
                .broadcast
                .unwrap_or_else(|| compute_broadcast(v4.ip, v4.netmask));
            result.push(LocalInterfaceInfo {
                name: iface.name,
                ipv4: v4.ip,
                netmask: v4.netmask,
                broadcast,
                tier,
            });
        }
    }
    result.sort_by_key(|i| i.tier);
    Ok(result)
}

/// Bind a reusable UDP socket configured for broadcast discovery.
pub fn bind_discovery_socket(port: u16) -> Result<UdpSocket, DiscoveryError> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    socket.set_broadcast(true)?;
    socket.set_nonblocking(true)?;
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    socket.bind(&addr.into())?;
    let std_sock: std::net::UdpSocket = socket.into();
    Ok(UdpSocket::from_std(std_sock)?)
}

/// Send a single discovery beacon to all preferred local broadcast addresses.
pub async fn send_beacons(
    socket: &UdpSocket,
    local_peer: &PeerSummary,
    port: u16,
) -> Result<(), DiscoveryError> {
    let interfaces = list_local_interfaces(false)?;
    for iface in interfaces {
        let direct_hint = iface.tier == InterfaceTier::DirectWired;
        let beacon = DiscoveryBeacon::new(local_peer.clone(), direct_hint);
        let payload = serde_json::to_vec(&beacon)?;
        let target = SocketAddrV4::new(iface.broadcast, port);
        if let Err(err) = socket.send_to(&payload, target).await {
            debug!(%target, %err, iface = %iface.name, "failed to send discovery beacon");
        }
    }
    Ok(())
}

/// Send a unicast beacon directly to a manually entered peer IP.
pub async fn probe_manual_peer(
    local_peer: &PeerSummary,
    target_ip: IpAddr,
    port: u16,
) -> Result<(), DiscoveryError> {
    let socket = UdpSocket::bind("0.0.0.0:0").await?;
    let beacon = DiscoveryBeacon::new(local_peer.clone(), true);
    let payload = serde_json::to_vec(&beacon)?;
    let target = SocketAddr::new(target_ip, port);
    socket.send_to(&payload, target).await?;
    Ok(())
}

/// Run the periodic beacon broadcaster loop until cancelled.
pub async fn run_beacon_loop(
    socket: std::sync::Arc<UdpSocket>,
    local_peer: PeerSummary,
    port: u16,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval(interval);
    loop {
        ticker.tick().await;
        if let Err(err) = send_beacons(&socket, &local_peer, port).await {
            warn!(%err, "discovery beacon tick failed");
        }
    }
}

/// Parse a raw UDP datagram into a `DiscoveredPeer`, ignoring self and invalid payloads.
pub fn parse_beacon_packet(
    bytes: &[u8],
    from: SocketAddr,
    self_device_id: &linkdesk_proto::DeviceId,
) -> Option<DiscoveredPeer> {
    let beacon: DiscoveryBeacon = serde_json::from_slice(bytes).ok()?;
    if beacon.magic != DiscoveryBeacon::MAGIC {
        return None;
    }
    if &beacon.peer.device_id == self_device_id {
        return None;
    }
    Some(DiscoveredPeer {
        peer: beacon.peer,
        addr: from,
        direct_link_hint: beacon.direct_link_hint,
        last_seen: Utc::now(),
    })
}

pub fn default_discovery_port() -> u16 {
    DEFAULT_DISCOVERY_PORT
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_direct_wired_above_lan_and_virtual() {
        assert_eq!(
            classify_interface("以太网", Ipv4Addr::new(192, 168, 137, 1)),
            InterfaceTier::DirectWired
        );
        assert_eq!(
            classify_interface("Ethernet", Ipv4Addr::new(169, 254, 10, 2)),
            InterfaceTier::DirectWired
        );
        assert_eq!(
            classify_interface("WLAN", Ipv4Addr::new(10, 241, 218, 44)),
            InterfaceTier::Lan
        );
        assert_eq!(
            classify_interface("VirtualBox Host-Only Network", Ipv4Addr::new(169, 254, 5, 6)),
            InterfaceTier::Virtual
        );
    }

    #[test]
    fn computes_subnet_broadcast() {
        assert_eq!(
            compute_broadcast(
                Ipv4Addr::new(192, 168, 137, 1),
                Ipv4Addr::new(255, 255, 255, 0)
            ),
            Ipv4Addr::new(192, 168, 137, 255)
        );
    }
}
