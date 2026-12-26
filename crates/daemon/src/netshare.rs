//! Windows Internet Connection Sharing (ICS) control & peer one-click gateway join/restore.
//!
//! Safety principles:
//! - `linkdesk-daemon` remains non-elevated at all times.
//! - Read-only adapter/ICS/proxy probing runs without elevation and caches cleanly.
//! - Privileged mutations (ICS enable/disable/reactivate, peer gateway join/restore)
//!   trigger a single native Windows UAC prompt (`Start-Process -Verb RunAs`), passing
//!   all adapter names via UTF-8 JSON files (never interpolated into shell strings) so
//!   Chinese adapter names (e.g. "以太网") work cleanly with zero command-injection risk.

use std::path::Path;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetAdapterCandidate {
    pub name: String,
    pub description: String,
    pub status: String,
    pub link_speed: String,
    pub ipv4: Option<String>,
    pub prefix_length: Option<u8>,
    pub default_gateway: Option<String>,
    pub dns_servers: Vec<String>,
    pub dhcp_enabled: bool,
    pub forwarding_enabled: bool,
    pub is_virtual: bool,
    pub is_wifi: bool,
    pub is_direct_link_candidate: bool,
    pub has_internet_route: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SystemProxyHint {
    pub enabled: bool,
    pub server: Option<String>,
}

/// Snapshot of the peer's direct-link Ethernet IPv4 route/DNS state taken before one-click join,
/// persisted in `config.json` so one-click restore survives daemon restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdapterBackup {
    pub adapter_name: String,
    pub dhcp_enabled: bool,
    pub ipv4: Option<String>,
    pub prefix_length: Option<u8>,
    pub default_gateway: Option<String>,
    pub dns_servers: Vec<String>,
    pub saved_at: DateTime<Utc>,
}

/// Persisted user preferences & restore backup for LinkDesk network sharing.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetShareConfig {
    pub preferred_public_adapter: Option<String>,
    pub preferred_private_adapter: Option<String>,
    pub client_backup: Option<AdapterBackup>,
}

/// Network-sharing offer advertised by a paired peer over TLS 1.3.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerNetShareOffer {
    pub peer_id: Uuid,
    pub peer_name: String,
    pub active: bool,
    pub gateway_ip: String,
    pub uplink_name: Option<String>,
    pub updated_at: DateTime<Utc>,
}

/// Lightweight summary included inside `/api/snapshot` (fast in-memory read).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NetShareSummary {
    pub ics_active: bool,
    pub public_adapter: Option<String>,
    pub private_adapter: Option<String>,
    pub gateway_ip: String,
    pub joined_via_linkdesk: bool,
    pub peer_offers: Vec<PeerNetShareOffer>,
}

/// Full network-sharing diagnostic & control view returned by `/api/netshare/status`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetShareStatus {
    pub supported: bool,
    pub ics_service_running: bool,
    pub ics_service_start_type: String,
    pub ics_active: bool,
    pub public_adapter: Option<String>,
    pub private_adapter: Option<String>,
    pub gateway_ip: String,
    pub suggested_public_adapter: Option<String>,
    pub suggested_private_adapter: Option<String>,
    pub adapters: Vec<NetAdapterCandidate>,
    pub proxy_hint: SystemProxyHint,
    pub joined_via_linkdesk: bool,
    pub has_client_backup: bool,
    pub backup_summary: Option<String>,
    pub peer_offers: Vec<PeerNetShareOffer>,
    pub last_error: Option<String>,
}

impl Default for NetShareStatus {
    fn default() -> Self {
        Self {
            supported: cfg!(windows),
            ics_service_running: false,
            ics_service_start_type: "Unknown".into(),
            ics_active: false,
            public_adapter: None,
            private_adapter: None,
            gateway_ip: "192.168.137.1".into(),
            suggested_public_adapter: None,
            suggested_private_adapter: None,
            adapters: Vec::new(),
            proxy_hint: SystemProxyHint::default(),
            joined_via_linkdesk: false,
            has_client_backup: false,
            backup_summary: None,
            peer_offers: Vec::new(),
            last_error: None,
        }
    }
}

impl NetShareStatus {
    pub fn to_summary(&self) -> NetShareSummary {
        NetShareSummary {
            ics_active: self.ics_active,
            public_adapter: self.public_adapter.clone(),
            private_adapter: self.private_adapter.clone(),
            gateway_ip: self.gateway_ip.clone(),
            joined_via_linkdesk: self.joined_via_linkdesk,
            peer_offers: self.peer_offers.clone(),
        }
    }
}

/// Classify whether an adapter name/description represents a virtual/non-physical NIC
/// that should never be auto-selected for ICS uplink or wired direct-link downlink.
pub fn is_virtual_adapter(name: &str, description: &str) -> bool {
    let hay = format!("{} {}", name.to_ascii_lowercase(), description.to_ascii_lowercase());
    let markers = [
        "vmware",
        "vmnet",
        "virtualbox",
        "vbox",
        "hyper-v",
        "vethernet",
        "loopback",
        "bluetooth",
        "蓝牙",
        "tailscale",
        "wireguard",
        "zerotier",
        "wintun",
        "tap-windows",
        "openvpn",
        "mihomo",
        "clash",
        "sing-box",
        "teredo",
        "isatap",
        "npcap",
        "miniport",
        "virtual",
    ];
    markers.iter().any(|m| hay.contains(m))
}

pub fn is_wifi_adapter(name: &str, description: &str) -> bool {
    let hay = format!("{} {}", name.to_ascii_lowercase(), description.to_ascii_lowercase());
    hay.contains("wi-fi")
        || hay.contains("wifi")
        || hay.contains("wlan")
        || hay.contains("wireless")
        || hay.contains("802.11")
        || hay.contains("无线")
}

pub fn is_direct_link_ip(ipv4: Option<&str>) -> bool {
    match ipv4 {
        Some(ip) => ip.starts_with("192.168.137.") || ip.starts_with("169.254."),
        None => false,
    }
}

/// Choose the safest default `(public_uplink, private_downlink)` pair for ICS.
pub fn suggest_ics_adapters(
    adapters: &[NetAdapterCandidate],
    preferred_public: Option<&str>,
    preferred_private: Option<&str>,
    scope_ip: &str,
) -> (Option<String>, Option<String>) {
    let up_physical: Vec<&NetAdapterCandidate> = adapters
        .iter()
        .filter(|a| !a.is_virtual && a.status.eq_ignore_ascii_case("Up"))
        .collect();

    // 1. Pick public (internet uplink) adapter.
    let public = preferred_public
        .and_then(|pref| {
            up_physical
                .iter()
                .find(|a| a.name == pref && a.has_internet_route)
                .map(|a| a.name.clone())
        })
        .or_else(|| {
            // Prefer physical adapter with an internet default gateway (not pointing to ICS scope).
            up_physical
                .iter()
                .find(|a| a.has_internet_route && a.ipv4.as_deref() != Some(scope_ip))
                .map(|a| a.name.clone())
        })
        .or_else(|| {
            up_physical
                .iter()
                .find(|a| a.is_wifi && a.ipv4.is_some())
                .map(|a| a.name.clone())
        });

    // 2. Pick private (wired direct-link downlink) adapter distinct from public.
    let private = preferred_private
        .and_then(|pref| {
            up_physical
                .iter()
                .find(|a| a.name == pref && public.as_deref() != Some(a.name.as_str()))
                .map(|a| a.name.clone())
        })
        .or_else(|| {
            // Prefer adapter already carrying the ICS scope IP (192.168.137.1).
            up_physical
                .iter()
                .find(|a| {
                    public.as_deref() != Some(a.name.as_str())
                        && a.ipv4.as_deref() == Some(scope_ip)
                })
                .map(|a| a.name.clone())
        })
        .or_else(|| {
            // Next prefer wired direct-link candidates (192.168.137.x / 169.254.x.x / physical Ethernet).
            up_physical
                .iter()
                .find(|a| {
                    public.as_deref() != Some(a.name.as_str()) && a.is_direct_link_candidate
                })
                .map(|a| a.name.clone())
        })
        .or_else(|| {
            up_physical
                .iter()
                .find(|a| public.as_deref() != Some(a.name.as_str()) && !a.is_wifi)
                .map(|a| a.name.clone())
        });

    (public, private)
}

/// Choose the local wired direct-link adapter on the peer side for one-click join.
pub fn suggest_peer_join_adapter(
    adapters: &[NetAdapterCandidate],
    preferred_private: Option<&str>,
    gateway_ip: &str,
) -> Option<String> {
    let prefix = gateway_ip
        .rsplit_once('.')
        .map(|(p, _)| format!("{p}."))
        .unwrap_or_else(|| "192.168.137.".into());

    let up_physical: Vec<&NetAdapterCandidate> = adapters
        .iter()
        .filter(|a| !a.is_virtual && a.status.eq_ignore_ascii_case("Up"))
        .collect();

    if let Some(pref) = preferred_private {
        if let Some(found) = up_physical.iter().find(|a| a.name == pref) {
            return Some(found.name.clone());
        }
    }
    if let Some(found) = up_physical.iter().find(|a| {
        a.ipv4
            .as_deref()
            .map(|ip| ip.starts_with(&prefix) && ip != gateway_ip)
            .unwrap_or(false)
    }) {
        return Some(found.name.clone());
    }
    if let Some(found) = up_physical.iter().find(|a| a.is_direct_link_candidate) {
        return Some(found.name.clone());
    }
    up_physical
        .iter()
        .find(|a| !a.is_wifi)
        .map(|a| a.name.clone())
}

pub fn format_backup_summary(backup: &AdapterBackup) -> String {
    let ip = backup.ipv4.as_deref().unwrap_or("DHCP");
    let gw = backup.default_gateway.as_deref().unwrap_or("无默认网关");
    let dns = if backup.dns_servers.is_empty() {
        "自动/无 DNS".to_string()
    } else {
        backup.dns_servers.join(", ")
    };
    format!("{} ({ip} · 网关: {gw} · DNS: {dns})", backup.adapter_name)
}

fn deserialize_string_or_vec<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::String(s) if !s.trim().is_empty() => Ok(vec![s]),
        serde_json::Value::Array(items) => Ok(items
            .into_iter()
            .filter_map(|v| v.as_str().map(String::from))
            .filter(|s| !s.trim().is_empty())
            .collect()),
        // PowerShell 5.1 ConvertTo-Json serializes empty @() inside PSCustomObject as `{}`.
        _ => Ok(Vec::new()),
    }
}

fn deserialize_adapters_or_one<'de, D>(
    deserializer: D,
) -> std::result::Result<Vec<RawAdapterRow>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(Box<RawAdapterRow>),
        Many(Vec<RawAdapterRow>),
    }
    match Option::<OneOrMany>::deserialize(deserializer)? {
        None => Ok(Vec::new()),
        Some(OneOrMany::One(row)) => Ok(vec![*row]),
        Some(OneOrMany::Many(rows)) => Ok(rows),
    }
}

#[derive(Debug, Deserialize)]
struct RawProbePayload {
    service_running: bool,
    service_start_type: String,
    scope_address: Option<String>,
    ics_public_name: Option<String>,
    ics_private_name: Option<String>,
    proxy_enabled: bool,
    proxy_server: Option<String>,
    #[serde(default, deserialize_with = "deserialize_adapters_or_one")]
    adapters: Vec<RawAdapterRow>,
}

#[derive(Debug, Deserialize)]
struct RawAdapterRow {
    name: String,
    description: String,
    status: String,
    link_speed: String,
    ipv4: Option<String>,
    prefix_length: Option<u8>,
    default_gateway: Option<String>,
    #[serde(default, deserialize_with = "deserialize_string_or_vec")]
    dns_servers: Vec<String>,
    dhcp_enabled: bool,
    forwarding_enabled: bool,
}

fn build_status_from_probe(
    raw: RawProbePayload,
    cfg: &NetShareConfig,
    peer_offers: Vec<PeerNetShareOffer>,
) -> NetShareStatus {
    let scope_ip = raw
        .scope_address
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "192.168.137.1".into());

    let mut adapters: Vec<NetAdapterCandidate> = raw
        .adapters
        .into_iter()
        .map(|r| {
            let virtual_nic = is_virtual_adapter(&r.name, &r.description);
            let wifi = is_wifi_adapter(&r.name, &r.description);
            let has_internet_route = r
                .default_gateway
                .as_deref()
                .map(|gw| !gw.is_empty() && gw != "0.0.0.0" && gw != scope_ip)
                .unwrap_or(false);
            let direct_candidate = !virtual_nic
                && !wifi
                && (is_direct_link_ip(r.ipv4.as_deref()) || !has_internet_route);
            NetAdapterCandidate {
                name: r.name,
                description: r.description,
                status: r.status,
                link_speed: r.link_speed,
                ipv4: r.ipv4,
                prefix_length: r.prefix_length,
                default_gateway: r.default_gateway,
                dns_servers: r.dns_servers,
                dhcp_enabled: r.dhcp_enabled,
                forwarding_enabled: r.forwarding_enabled,
                is_virtual: virtual_nic,
                is_wifi: wifi,
                is_direct_link_candidate: direct_candidate,
                has_internet_route,
            }
        })
        .collect();

    // Sort physical Up adapters first, then virtual/disconnected adapters.
    adapters.sort_by_key(|a| {
        (
            a.is_virtual,
            !a.status.eq_ignore_ascii_case("Up"),
            !a.has_internet_route,
            !a.is_direct_link_candidate,
            a.name.clone(),
        )
    });

    let (suggested_public, suggested_private) = suggest_ics_adapters(
        &adapters,
        cfg.preferred_public_adapter.as_deref(),
        cfg.preferred_private_adapter.as_deref(),
        &scope_ip,
    );

    // Determine live ICS state:
    // 1. If COM query succeeded (elevated), trust exact COM public/private names.
    // 2. Otherwise (non-elevated), infer reliably from SharedAccess=Running +
    //    both a forwarding uplink with internet route and a forwarding downlink holding ScopeAddress.
    let (ics_active, public_adapter, private_adapter) =
        if raw.ics_public_name.is_some() && raw.ics_private_name.is_some() {
            (true, raw.ics_public_name, raw.ics_private_name)
        } else if raw.service_running {
            let fwd_private = adapters.iter().find(|a| {
                !a.is_virtual
                    && a.status.eq_ignore_ascii_case("Up")
                    && a.forwarding_enabled
                    && a.ipv4.as_deref() == Some(scope_ip.as_str())
            });
            let fwd_public = adapters.iter().find(|a| {
                !a.is_virtual
                    && a.status.eq_ignore_ascii_case("Up")
                    && a.forwarding_enabled
                    && a.has_internet_route
                    && fwd_private.map(|p| p.name != a.name).unwrap_or(true)
            });
            match (fwd_public, fwd_private) {
                (Some(pub_nic), Some(priv_nic)) => (
                    true,
                    Some(pub_nic.name.clone()),
                    Some(priv_nic.name.clone()),
                ),
                _ => (false, suggested_public.clone(), suggested_private.clone()),
            }
        } else {
            (false, suggested_public.clone(), suggested_private.clone())
        };

    // Detect whether this machine is currently joined as a peer using a shared gateway.
    let active_offer_gws: Vec<&str> = peer_offers
        .iter()
        .filter(|o| o.active)
        .map(|o| o.gateway_ip.as_str())
        .collect();
    let joined_via_linkdesk = !ics_active
        && adapters.iter().any(|a| {
            !a.is_virtual
                && a.status.eq_ignore_ascii_case("Up")
                && a.default_gateway.as_deref().map(|gw| {
                    gw == scope_ip || active_offer_gws.contains(&gw)
                }).unwrap_or(false)
        });

    let backup_summary = cfg.client_backup.as_ref().map(format_backup_summary);

    NetShareStatus {
        supported: cfg!(windows),
        ics_service_running: raw.service_running,
        ics_service_start_type: raw.service_start_type,
        ics_active,
        public_adapter,
        private_adapter,
        gateway_ip: scope_ip,
        suggested_public_adapter: suggested_public,
        suggested_private_adapter: suggested_private,
        adapters,
        proxy_hint: SystemProxyHint {
            enabled: raw.proxy_enabled,
            server: raw.proxy_server.filter(|s| !s.trim().is_empty()),
        },
        joined_via_linkdesk,
        has_client_backup: cfg.client_backup.is_some(),
        backup_summary,
        peer_offers,
        last_error: None,
    }
}

/// Fast, non-elevated Windows network & ICS probe.
#[cfg(windows)]
pub fn probe_local_netshare(
    cfg: &NetShareConfig,
    peer_offers: Vec<PeerNetShareOffer>,
) -> NetShareStatus {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // Pure-ASCII PowerShell 5.1 probe with explicit UTF-8 stdout encoding so Chinese
    // adapter names (like "以太网") serialize losslessly to JSON.
    let script = r#"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$ErrorActionPreference = 'SilentlyContinue'

$svc = Get-Service -Name SharedAccess
$svcRunning = ($svc -and $svc.Status -eq 'Running')
$svcStart = if ($svc) { $svc.StartType.ToString() } else { 'Missing' }

$scopeReg = Get-ItemProperty 'HKLM:\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters'
$scopeAddr = if ($scopeReg -and $scopeReg.ScopeAddress) { [string]$scopeReg.ScopeAddress } else { '192.168.137.1' }

$icsPub = $null
$icsPriv = $null
try {
  $m = New-Object -ComObject HNetCfg.HNetShare
  foreach ($c in $m.EnumEveryConnection) {
    $p = $m.NetConnectionProps.Invoke($c)
    $sc = $m.INetSharingConfigurationForINetConnection.Invoke($c)
    if ($sc -and $sc.SharingEnabled) {
      if ($sc.SharingConnectionType -eq 0) { $icsPub = [string]$p.Name }
      elseif ($sc.SharingConnectionType -eq 1) { $icsPriv = [string]$p.Name }
    }
  }
} catch {}

$inet = Get-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
$proxyEnabled = ($inet -and $inet.ProxyEnable -eq 1)
$proxyServer = if ($proxyEnabled -and $inet.ProxyServer) { [string]$inet.ProxyServer } else { $null }

$ipMap = @{}
foreach ($ip in (Get-NetIPAddress -AddressFamily IPv4)) {
  if (-not $ipMap.ContainsKey($ip.InterfaceIndex)) { $ipMap[$ip.InterfaceIndex] = $ip }
}
$gwMap = @{}
foreach ($rt in (Get-NetRoute -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' | Sort-Object RouteMetric)) {
  if (-not $gwMap.ContainsKey($rt.InterfaceIndex) -and $rt.NextHop -and $rt.NextHop -ne '0.0.0.0') {
    $gwMap[$rt.InterfaceIndex] = [string]$rt.NextHop
  }
}
$dnsMap = @{}
foreach ($d in (Get-DnsClientServerAddress -AddressFamily IPv4)) {
  $dnsMap[$d.InterfaceIndex] = @($d.ServerAddresses | Where-Object { $_ })
}
$ifaceMap = @{}
foreach ($ni in (Get-NetIPInterface -AddressFamily IPv4)) {
  $ifaceMap[$ni.InterfaceIndex] = $ni
}

$rows = @()
foreach ($a in (Get-NetAdapter)) {
  $idx = $a.ifIndex
  $ipObj = $ipMap[$idx]
  $niObj = $ifaceMap[$idx]
  $dnsArr = if ($dnsMap.ContainsKey($idx)) { @($dnsMap[$idx]) } else { @() }
  $rows += [PSCustomObject]@{
    name = [string]$a.Name
    description = [string]$a.InterfaceDescription
    status = [string]$a.Status
    link_speed = [string]$a.LinkSpeed
    ipv4 = if ($ipObj) { [string]$ipObj.IPAddress } else { $null }
    prefix_length = if ($ipObj) { [int]$ipObj.PrefixLength } else { $null }
    default_gateway = if ($gwMap.ContainsKey($idx)) { [string]$gwMap[$idx] } else { $null }
    dns_servers = $dnsArr
    dhcp_enabled = if ($niObj) { ($niObj.Dhcp -eq 'Enabled') } else { $false }
    forwarding_enabled = if ($niObj) { ($niObj.Forwarding -eq 'Enabled') } else { $false }
  }
}

$payload = [PSCustomObject]@{
  service_running = $svcRunning
  service_start_type = $svcStart
  scope_address = $scopeAddr
  ics_public_name = $icsPub
  ics_private_name = $icsPriv
  proxy_enabled = $proxyEnabled
  proxy_server = $proxyServer
  adapters = $rows
}
$payload | ConvertTo-Json -Depth 5 -Compress
"#;

    let out = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    match out {
        Ok(output) if output.status.success() => {
            let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
            match serde_json::from_str::<RawProbePayload>(&text) {
                Ok(raw) => build_status_from_probe(raw, cfg, peer_offers),
                Err(err) => NetShareStatus {
                    peer_offers,
                    has_client_backup: cfg.client_backup.is_some(),
                    backup_summary: cfg.client_backup.as_ref().map(format_backup_summary),
                    last_error: Some(format!("解析网卡状态失败: {err}")),
                    ..Default::default()
                },
            }
        }
        Ok(output) => NetShareStatus {
            peer_offers,
            has_client_backup: cfg.client_backup.is_some(),
            backup_summary: cfg.client_backup.as_ref().map(format_backup_summary),
            last_error: Some(format!(
                "检测网络共享状态失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )),
            ..Default::default()
        },
        Err(err) => NetShareStatus {
            peer_offers,
            has_client_backup: cfg.client_backup.is_some(),
            backup_summary: cfg.client_backup.as_ref().map(format_backup_summary),
            last_error: Some(format!("调用 PowerShell 检测失败: {err}")),
            ..Default::default()
        },
    }
}

#[cfg(not(windows))]
pub fn probe_local_netshare(
    cfg: &NetShareConfig,
    peer_offers: Vec<PeerNetShareOffer>,
) -> NetShareStatus {
    NetShareStatus {
        supported: false,
        peer_offers,
        has_client_backup: cfg.client_backup.is_some(),
        backup_summary: cfg.client_backup.as_ref().map(format_backup_summary),
        last_error: Some("Windows ICS 一键网络共享仅支持 Windows 平台".into()),
        ..Default::default()
    }
}

#[derive(Debug, Serialize)]
struct HelperRequest {
    action: String,
    public_adapter: Option<String>,
    private_adapter: Option<String>,
    gateway_ip: Option<String>,
    dns_servers: Vec<String>,
    backup: Option<AdapterBackup>,
}

#[derive(Debug, Deserialize)]
struct HelperResponse {
    ok: bool,
    message: String,
}

/// Pure-ASCII elevated helper script that reads a UTF-8 JSON request file and writes
/// a UTF-8 JSON result file. Zero user strings are ever interpolated into script code.
#[cfg(windows)]
const NETSHARE_HELPER_PS1: &str = r#"param(
    [Parameter(Mandatory = $true)][string]$ReqPath,
    [Parameter(Mandatory = $true)][string]$ResPath
)

$ErrorActionPreference = 'Stop'

function Write-Result([bool]$ok, [string]$msg) {
    $obj = [PSCustomObject]@{ ok = $ok; message = $msg }
    $json = $obj | ConvertTo-Json -Compress
    [System.IO.File]::WriteAllText($ResPath, $json, [System.Text.UTF8Encoding]::new($false))
}

function Disable-AllIcs($mgr) {
    foreach ($c in $mgr.EnumEveryConnection) {
        $cfg = $mgr.INetSharingConfigurationForINetConnection.Invoke($c)
        if ($cfg -and $cfg.SharingEnabled) {
            $cfg.DisableSharing()
        }
    }
}

function Find-IcsConn($mgr, [string]$name) {
    foreach ($c in $mgr.EnumEveryConnection) {
        $p = $mgr.NetConnectionProps.Invoke($c)
        if ($p -and $p.Name -eq $name) {
            return $c
        }
    }
    return $null
}

function Ensure-IcsServiceRunning() {
    $svc = Get-Service -Name SharedAccess -ErrorAction Stop
    if ($svc.StartType -eq 'Disabled') {
        & sc.exe config SharedAccess start= auto | Out-Null
    }
    if ($svc.Status -ne 'Running') {
        Start-Service -Name SharedAccess -ErrorAction Stop
        Start-Sleep -Milliseconds 500
    }
}

try {
    $raw = [System.IO.File]::ReadAllText($ReqPath, [System.Text.Encoding]::UTF8)
    $req = $raw | ConvertFrom-Json

    switch ($req.action) {
        'enable' {
            if (-not $req.public_adapter -or -not $req.private_adapter) {
                throw 'Missing public_adapter or private_adapter.'
            }
            if ($req.public_adapter -eq $req.private_adapter) {
                throw 'Public and private adapters must be different.'
            }
            Ensure-IcsServiceRunning
            $mgr = New-Object -ComObject HNetCfg.HNetShare
            $pubConn = Find-IcsConn $mgr $req.public_adapter
            $privConn = Find-IcsConn $mgr $req.private_adapter
            if (-not $pubConn) { throw "Public adapter not found in ICS: $($req.public_adapter)" }
            if (-not $privConn) { throw "Private adapter not found in ICS: $($req.private_adapter)" }

            Disable-AllIcs $mgr
            Start-Sleep -Milliseconds 300

            $pubCfg = $mgr.INetSharingConfigurationForINetConnection.Invoke($pubConn)
            $privCfg = $mgr.INetSharingConfigurationForINetConnection.Invoke($privConn)
            $pubCfg.EnableSharing(0)
            $privCfg.EnableSharing(1)
            Start-Sleep -Milliseconds 500
            Ensure-IcsServiceRunning
            Write-Result $true "ICS enabled: $($req.public_adapter) -> $($req.private_adapter)"
        }
        'disable' {
            $mgr = New-Object -ComObject HNetCfg.HNetShare
            Disable-AllIcs $mgr
            Start-Sleep -Milliseconds 300
            Write-Result $true 'ICS disabled.'
        }
        'reactivate' {
            if (-not $req.public_adapter -or -not $req.private_adapter) {
                throw 'Missing public_adapter or private_adapter.'
            }
            if ($req.public_adapter -eq $req.private_adapter) {
                throw 'Public and private adapters must be different.'
            }
            $mgr = New-Object -ComObject HNetCfg.HNetShare
            Disable-AllIcs $mgr
            Stop-Service -Name SharedAccess -Force -ErrorAction SilentlyContinue
            Start-Sleep -Milliseconds 700
            Ensure-IcsServiceRunning
            Start-Sleep -Milliseconds 400

            $mgr2 = New-Object -ComObject HNetCfg.HNetShare
            $pubConn = Find-IcsConn $mgr2 $req.public_adapter
            $privConn = Find-IcsConn $mgr2 $req.private_adapter
            if (-not $pubConn) { throw "Public adapter not found in ICS: $($req.public_adapter)" }
            if (-not $privConn) { throw "Private adapter not found in ICS: $($req.private_adapter)" }

            $pubCfg = $mgr2.INetSharingConfigurationForINetConnection.Invoke($pubConn)
            $privCfg = $mgr2.INetSharingConfigurationForINetConnection.Invoke($privConn)
            $pubCfg.EnableSharing(0)
            $privCfg.EnableSharing(1)
            Start-Sleep -Milliseconds 500
            Write-Result $true "ICS reactivated: $($req.public_adapter) -> $($req.private_adapter)"
        }
        'join' {
            $adapter = [string]$req.private_adapter
            $gw = [string]$req.gateway_ip
            if (-not $adapter -or -not $gw) {
                throw 'Missing adapter or gateway_ip.'
            }
            $nic = Get-NetAdapter -Name $adapter -ErrorAction Stop
            $idx = $nic.ifIndex

            Get-NetRoute -InterfaceIndex $idx -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue |
                Remove-NetRoute -Confirm:$false -ErrorAction SilentlyContinue

            New-NetRoute -InterfaceIndex $idx -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' -NextHop $gw -RouteMetric 10 -ErrorAction Stop | Out-Null
            Set-NetIPInterface -InterfaceIndex $idx -AddressFamily IPv4 -InterfaceMetric 15 -ErrorAction SilentlyContinue

            $dnsList = @($req.dns_servers | Where-Object { $_ })
            if ($dnsList.Count -eq 0) { $dnsList = @($gw, '223.5.5.5') }
            Set-DnsClientServerAddress -InterfaceIndex $idx -ServerAddresses $dnsList -ErrorAction Stop

            Write-Result $true "Joined shared network via $adapter (gateway=$gw)"
        }
        'restore' {
            if (-not $req.backup) {
                throw 'Missing backup payload.'
            }
            $bk = $req.backup
            $adapter = [string]$bk.adapter_name
            $nic = Get-NetAdapter -Name $adapter -ErrorAction Stop
            $idx = $nic.ifIndex

            Get-NetRoute -InterfaceIndex $idx -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue |
                Remove-NetRoute -Confirm:$false -ErrorAction SilentlyContinue

            if ($bk.default_gateway -and $bk.default_gateway -ne '0.0.0.0') {
                New-NetRoute -InterfaceIndex $idx -AddressFamily IPv4 -DestinationPrefix '0.0.0.0/0' -NextHop ([string]$bk.default_gateway) -ErrorAction SilentlyContinue | Out-Null
            }

            Set-NetIPInterface -InterfaceIndex $idx -AddressFamily IPv4 -AutomaticMetric Enabled -ErrorAction SilentlyContinue

            $dnsList = @($bk.dns_servers | Where-Object { $_ })
            if ($dnsList.Count -gt 0) {
                Set-DnsClientServerAddress -InterfaceIndex $idx -ServerAddresses $dnsList -ErrorAction SilentlyContinue
            } else {
                Set-DnsClientServerAddress -InterfaceIndex $idx -ResetServerAddresses -ErrorAction SilentlyContinue
            }

            Write-Result $true "Restored network configuration on $adapter"
        }
        default {
            throw "Unknown netshare action: $($req.action)"
        }
    }
} catch {
    Write-Result $false $_.Exception.Message
    exit 1
}
"#;

#[cfg(windows)]
fn run_elevated_helper(state_dir: &Path, req: &HelperRequest) -> Result<String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    std::fs::create_dir_all(state_dir)?;
    let helper_path = state_dir.join("netshare-helper.ps1");
    std::fs::write(&helper_path, NETSHARE_HELPER_PS1)
        .with_context(|| format!("failed to write {}", helper_path.display()))?;

    let job_id = Uuid::new_v4();
    let req_path = state_dir.join(format!("netshare-req-{job_id}.json"));
    let res_path = state_dir.join(format!("netshare-res-{job_id}.json"));
    std::fs::write(&req_path, serde_json::to_vec(req)?)?;

    // Guard to always clean up temporary request/response JSON files.
    struct Cleanup(std::path::PathBuf, std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(&self.1);
        }
    }
    let _cleanup = Cleanup(req_path.clone(), res_path.clone());

    let helper_str = helper_path.to_string_lossy().replace('\'', "''");
    let req_str = req_path.to_string_lossy().replace('\'', "''");
    let res_str = res_path.to_string_lossy().replace('\'', "''");

    let launcher = format!(
        "$isAdmin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator); \
         if ($isAdmin) {{ \
           & '{helper_str}' -ReqPath '{req_str}' -ResPath '{res_str}'; \
         }} else {{ \
           $argList = @('-NoProfile','-ExecutionPolicy','Bypass','-File','\"{helper_str}\"','-ReqPath','\"{req_str}\"','-ResPath','\"{res_str}\"'); \
           $p = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -PassThru -Wait -ArgumentList $argList; \
           if ($p.ExitCode -ne 0) {{ exit $p.ExitCode }} \
         }}"
    );

    let status = Command::new("powershell")
        .args(["-NoProfile", "-Command", &launcher])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .context("failed to launch elevated netshare helper")?;

    if res_path.exists() {
        let raw = std::fs::read_to_string(&res_path)?;
        let resp: HelperResponse = serde_json::from_str(raw.trim())
            .with_context(|| format!("failed to parse helper response: {raw}"))?;
        if resp.ok {
            return Ok(resp.message);
        }
        bail!("{}", resp.message);
    }

    if !status.success() {
        bail!("网络共享操作未完成（可能取消了 Windows 管理员 UAC 授权弹窗）");
    }
    Ok("操作已完成".into())
}

#[cfg(not(windows))]
fn run_elevated_helper(_state_dir: &Path, _req: &HelperRequest) -> Result<String> {
    bail!("Windows ICS 一键网络共享仅支持 Windows 平台")
}

pub fn enable_ics(state_dir: &Path, public_adapter: &str, private_adapter: &str) -> Result<String> {
    if public_adapter.trim().is_empty() || private_adapter.trim().is_empty() {
        bail!("请先选择上网出口网卡和直连共享网卡");
    }
    if public_adapter == private_adapter {
        bail!("上网出口网卡与直连共享网卡不能相同");
    }
    run_elevated_helper(
        state_dir,
        &HelperRequest {
            action: "enable".into(),
            public_adapter: Some(public_adapter.to_string()),
            private_adapter: Some(private_adapter.to_string()),
            gateway_ip: None,
            dns_servers: Vec::new(),
            backup: None,
        },
    )
}

pub fn disable_ics(state_dir: &Path) -> Result<String> {
    run_elevated_helper(
        state_dir,
        &HelperRequest {
            action: "disable".into(),
            public_adapter: None,
            private_adapter: None,
            gateway_ip: None,
            dns_servers: Vec::new(),
            backup: None,
        },
    )
}

pub fn reactivate_ics(
    state_dir: &Path,
    public_adapter: &str,
    private_adapter: &str,
) -> Result<String> {
    if public_adapter.trim().is_empty() || private_adapter.trim().is_empty() {
        bail!("请先选择上网出口网卡和直连共享网卡");
    }
    if public_adapter == private_adapter {
        bail!("上网出口网卡与直连共享网卡不能相同");
    }
    run_elevated_helper(
        state_dir,
        &HelperRequest {
            action: "reactivate".into(),
            public_adapter: Some(public_adapter.to_string()),
            private_adapter: Some(private_adapter.to_string()),
            gateway_ip: None,
            dns_servers: Vec::new(),
            backup: None,
        },
    )
}

pub fn join_peer_network(
    state_dir: &Path,
    adapter_name: &str,
    gateway_ip: &str,
    dns_servers: Vec<String>,
) -> Result<String> {
    if adapter_name.trim().is_empty() {
        bail!("未指定用于接入共享网络的直连网卡");
    }
    let parsed: std::net::Ipv4Addr = gateway_ip
        .trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("非法的网关 IPv4 地址: {gateway_ip}"))?;
    let mut clean_dns: Vec<String> = dns_servers
        .into_iter()
        .filter(|s| s.trim().parse::<std::net::Ipv4Addr>().is_ok())
        .collect();
    if clean_dns.is_empty() {
        clean_dns = vec![parsed.to_string(), "223.5.5.5".into()];
    }

    run_elevated_helper(
        state_dir,
        &HelperRequest {
            action: "join".into(),
            public_adapter: None,
            private_adapter: Some(adapter_name.to_string()),
            gateway_ip: Some(parsed.to_string()),
            dns_servers: clean_dns,
            backup: None,
        },
    )
}

pub fn restore_peer_network(state_dir: &Path, backup: &AdapterBackup) -> Result<String> {
    run_elevated_helper(
        state_dir,
        &HelperRequest {
            action: "restore".into(),
            public_adapter: None,
            private_adapter: None,
            gateway_ip: None,
            dns_servers: Vec::new(),
            backup: Some(backup.clone()),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_adapter(
        name: &str,
        desc: &str,
        ipv4: Option<&str>,
        gw: Option<&str>,
        fwd: bool,
    ) -> NetAdapterCandidate {
        let is_virtual = is_virtual_adapter(name, desc);
        let is_wifi = is_wifi_adapter(name, desc);
        let has_internet_route = gw
            .map(|g| !g.is_empty() && g != "0.0.0.0" && g != "192.168.137.1")
            .unwrap_or(false);
        let is_direct_link_candidate =
            !is_virtual && !is_wifi && (is_direct_link_ip(ipv4) || !has_internet_route);
        NetAdapterCandidate {
            name: name.into(),
            description: desc.into(),
            status: "Up".into(),
            link_speed: "1 Gbps".into(),
            ipv4: ipv4.map(String::from),
            prefix_length: ipv4.map(|_| 24),
            default_gateway: gw.map(String::from),
            dns_servers: Vec::new(),
            dhcp_enabled: false,
            forwarding_enabled: fwd,
            is_virtual,
            is_wifi,
            is_direct_link_candidate,
            has_internet_route,
        }
    }

    #[test]
    fn filters_virtual_adapters_and_suggests_wifi_to_ethernet() {
        let adapters = vec![
            mk_adapter(
                "VMware Network Adapter VMnet8",
                "VMware Virtual Ethernet Adapter",
                Some("169.254.217.115"),
                None,
                false,
            ),
            mk_adapter(
                "VirtualBox Host-Only Network",
                "VirtualBox Host-Only Ethernet Adapter",
                Some("169.254.58.160"),
                None,
                false,
            ),
            mk_adapter(
                "WLAN",
                "Intel(R) Wi-Fi 6 AX203",
                Some("198.51.100.44"),
                Some("198.51.100.61"),
                true,
            ),
            mk_adapter(
                "以太网",
                "Realtek USB GbE Family Controller",
                Some("192.168.137.1"),
                None,
                true,
            ),
        ];

        assert!(adapters[0].is_virtual);
        assert!(adapters[1].is_virtual);
        assert!(!adapters[2].is_virtual && adapters[2].is_wifi);
        assert!(!adapters[3].is_virtual && adapters[3].is_direct_link_candidate);

        let (pub_nic, priv_nic) = suggest_ics_adapters(&adapters, None, None, "192.168.137.1");
        assert_eq!(pub_nic.as_deref(), Some("WLAN"));
        assert_eq!(priv_nic.as_deref(), Some("以太网"));
    }

    #[test]
    fn infers_ics_active_without_admin_com_access() {
        let raw = RawProbePayload {
            service_running: true,
            service_start_type: "Automatic".into(),
            scope_address: Some("192.168.137.1".into()),
            ics_public_name: None,
            ics_private_name: None,
            proxy_enabled: true,
            proxy_server: Some("127.0.0.1:7897".into()),
            adapters: vec![
                RawAdapterRow {
                    name: "WLAN".into(),
                    description: "Intel(R) Wi-Fi 6 AX203".into(),
                    status: "Up".into(),
                    link_speed: "1.2 Gbps".into(),
                    ipv4: Some("198.51.100.44".into()),
                    prefix_length: Some(24),
                    default_gateway: Some("198.51.100.61".into()),
                    dns_servers: vec!["198.51.100.61".into()],
                    dhcp_enabled: true,
                    forwarding_enabled: true,
                },
                RawAdapterRow {
                    name: "以太网".into(),
                    description: "Realtek USB GbE Family Controller".into(),
                    status: "Up".into(),
                    link_speed: "1 Gbps".into(),
                    ipv4: Some("192.168.137.1".into()),
                    prefix_length: Some(24),
                    default_gateway: None,
                    dns_servers: Vec::new(),
                    dhcp_enabled: false,
                    forwarding_enabled: true,
                },
            ],
        };

        let status = build_status_from_probe(raw, &NetShareConfig::default(), Vec::new());
        assert!(status.ics_active);
        assert_eq!(status.public_adapter.as_deref(), Some("WLAN"));
        assert_eq!(status.private_adapter.as_deref(), Some("以太网"));
        assert!(status.proxy_hint.enabled);
        assert_eq!(status.proxy_hint.server.as_deref(), Some("127.0.0.1:7897"));
        assert!(!status.joined_via_linkdesk);
    }

    #[test]
    fn suggests_peer_join_adapter_matching_subnet() {
        let adapters = vec![
            mk_adapter(
                "WLAN",
                "Intel Wi-Fi 6",
                Some("192.168.1.50"),
                Some("192.168.1.1"),
                false,
            ),
            mk_adapter(
                "以太网",
                "Realtek PCIe GbE Family Controller",
                Some("192.168.137.2"),
                None,
                false,
            ),
        ];

        let pick = suggest_peer_join_adapter(&adapters, None, "192.168.137.1");
        assert_eq!(pick.as_deref(), Some("以太网"));
    }

    #[test]
    fn parses_ps51_unwrapped_single_string_dns_and_single_adapter() {
        let json = r#"{
            "service_running": true,
            "service_start_type": "Automatic",
            "scope_address": "192.168.137.1",
            "ics_public_name": null,
            "ics_private_name": null,
            "proxy_enabled": false,
            "proxy_server": null,
            "adapters": [
                {
                    "name": "WLAN",
                    "description": "Intel Wi-Fi 6",
                    "status": "Up",
                    "link_speed": "1.2 Gbps",
                    "ipv4": "198.51.100.44",
                    "prefix_length": 24,
                    "default_gateway": "198.51.100.61",
                    "dns_servers": "198.51.100.61",
                    "dhcp_enabled": true,
                    "forwarding_enabled": true
                },
                {
                    "name": "以太网",
                    "description": "Realtek USB GbE Family Controller",
                    "status": "Up",
                    "link_speed": "1 Gbps",
                    "ipv4": "192.168.137.1",
                    "prefix_length": 24,
                    "default_gateway": null,
                    "dns_servers": {},
                    "dhcp_enabled": false,
                    "forwarding_enabled": true
                }
            ]
        }"#;
        let parsed: RawProbePayload = serde_json::from_str(json).expect("should parse PS5.1 JSON");
        assert_eq!(parsed.adapters.len(), 2);
        assert_eq!(parsed.adapters[0].dns_servers, vec!["198.51.100.61"]);
        assert!(parsed.adapters[1].dns_servers.is_empty());
    }
}
