export type InterfaceTier = "direct_wired" | "lan" | "virtual";

export interface LocalInterfaceInfo {
  name: string;
  ipv4: string;
  netmask: string;
  broadcast: string;
  tier: InterfaceTier;
}

export interface PeerSummary {
  device_id: string;
  display_name: string;
  os: string;
  protocol_version: number;
  control_port: number;
  data_port: number;
  cert_fingerprint: string;
  app_version?: string;
  build_fingerprint?: string;
}

export interface DiscoveredPeer {
  peer: PeerSummary;
  addr: string;
  direct_link_hint: boolean;
  last_seen: string;
}

export interface TrustedPeerView {
  device_id: string;
  display_name: string;
  cert_fingerprint: string;
  last_known_ip: string | null;
  control_port: number;
  data_port: number;
  paired_at: string;
  online: boolean;
  app_version?: string | null;
  build_fingerprint?: string | null;
}

export interface AutostartStatus {
  enabled: boolean;
  silent_to_tray: boolean;
  registered_command: string | null;
  current_exe: string;
  path_matches: boolean;
}

export interface LocalBuildView {
  app_version: string;
  build_fingerprint: string;
  daemon_path: string;
  daemon_sha256: string;
  daemon_size: number;
  desktop_path: string | null;
  desktop_sha256: string | null;
  desktop_size: number | null;
  can_push_update: boolean;
  pid: number;
  allow_peer_updates: boolean;
}

export interface PeerUpdatePushResult {
  peer_id: string;
  peer_name: string;
  app_version: string;
  build_fingerprint: string;
  bytes_transferred: number;
  daemon_sha256: string;
  desktop_sha256: string;
  staging_only: boolean;
  message: string;
}

export interface PendingPairingView {
  device_id: string;
  display_name: string;
  remote_ip: string;
  cert_fingerprint: string;
  pairing_code: string;
  requested_at: string;
}

export interface PairAttemptStatus {
  device_id: string;
  display_name: string;
  pairing_code: string;
  status: "connecting" | "waiting_approval" | "accepted" | "rejected" | "failed" | string;
  message: string | null;
  updated_at: string;
}

export interface SharePermissions {
  browse: boolean;
  download: boolean;
  upload: boolean;
  allow_manage: boolean;
}

export interface ShareSummary {
  share_id: string;
  label: string;
  permissions: SharePermissions;
}

export interface LocalShareDetail extends ShareSummary {
  root_path: string;
}

export interface FileEntry {
  name: string;
  rel_path: string;
  is_dir: boolean;
  size: number;
  modified_at: string | null;
  mime_hint: string | null;
}

export interface TransferRecord {
  transfer_id: string;
  direction: "upload" | "download";
  peer_id: string;
  peer_name: string;
  file_name: string;
  rel_path: string;
  bytes_done: number;
  total_bytes: number;
  speed_bps: number;
  status: "running" | "completed" | "failed" | "cancelled";
  sha256: string | null;
  error: string | null;
  started_at: string;
  finished_at: string | null;
}

export type ScreenEdge = "left" | "right" | "top" | "bottom";

export interface KvmConfig {
  enabled: boolean;
  peer_edge: ScreenEdge;
  target_peer_id: string | null;
  release_modifiers_on_disconnect: boolean;
  sync_clipboard_text: boolean;
  sync_clipboard_images: boolean;
  corner_deadzone_px: number;
  switch_delay_ms: number;
  auto_reconnect: boolean;
}

export interface ConflictingApp {
  display_name: string;
  process_names: string[];
  pids: number[];
  reason: string;
}

export interface ClipboardHistoryItem {
  id: string;
  kind: "text" | "image" | string;
  preview: string;
  text?: string;
  width: number | null;
  height: number | null;
  direction: "sent" | "received" | string;
  peer_name: string;
  created_at: string;
}

export interface KvmStatus {
  available: boolean;
  active: boolean;
  capturing_remote: boolean;
  cursor_locked: boolean;
  connected_peer_id: string | null;
  active_target: string | null;
  escape_hotkey: string;
  last_error: string | null;
  phase_note: string;
}

export interface KvmInfoResponse {
  config: KvmConfig;
  status: KvmStatus;
  conflicts: ConflictingApp[];
}

export interface DiagnosticsResponse {
  device_name: string;
  discovery_port: number;
  control_port: number;
  data_port: number;
  interfaces: LocalInterfaceInfo[];
  has_direct_wired: boolean;
  conflicts: ConflictingApp[];
  virtual_driver: VirtualDriverStatus;
  monitors: DisplayInfo[];
  trusted_peer_count: number;
  online_peer_count: number;
  open_cache_bytes: number;
}

export interface SpeedtestResult {
  peer_id: string;
  peer_name: string;
  peer_ip: string;
  rtt_min_ms: number;
  rtt_avg_ms: number;
  rtt_max_ms: number;
  bytes_transferred: number;
  duration_ms: number;
  throughput_mbps: number;
  throughput_mbytes_per_sec: number;
}

export type MonitorSide = "left" | "right" | "top" | "bottom";

export interface DisplayMode {
  width: number;
  height: number;
  refresh_hz: number;
}

export interface DisplayInfo {
  id: string;
  friendly_name: string;
  adapter_name: string;
  x: number;
  y: number;
  width: number;
  height: number;
  is_primary: boolean;
  is_virtual: boolean;
}

export interface VirtualDriverStatus {
  installed: boolean;
  enabled: boolean;
  instance_id: string | null;
  driver_name: string | null;
  status_text: string;
}

export type DisplayStreamMode = "auto" | "lossless_text" | "smooth_video";

export interface DisplayConfig {
  target_peer_id: string | null;
  monitor_id: string | null;
  fps: number;
  stream_mode?: DisplayStreamMode;
  video_quality?: number;
  side: MonitorSide;
  auto_open_viewer: boolean;
  auto_match_resolution: boolean;
  allow_reverse_input: boolean;
  auto_reconnect: boolean;
}

export type DisplayRole = "idle" | "host" | "viewer";

export interface DisplaySessionStatus {
  active: boolean;
  role: DisplayRole;
  peer_id: string | null;
  peer_name: string | null;
  monitor_id: string | null;
  width: number;
  height: number;
  target_fps: number;
  actual_fps: number;
  bandwidth_bps: number;
  raw_bandwidth_bps: number;
  dirty_tiles_per_sec: number;
  frames_skipped_idle: number;
  receiver_width: number | null;
  receiver_height: number | null;
  allow_reverse_input: boolean;
  resolution_matched: boolean;
  active_codec?: string;
  last_error: string | null;
}

export interface DisplayInfoResponse {
  config: DisplayConfig;
  status: DisplaySessionStatus;
  monitors: DisplayInfo[];
  virtual_driver: VirtualDriverStatus;
}

export interface DaemonStatus {
  peer: PeerSummary;
  interfaces: LocalInterfaceInfo[];
  trusted_peer_count: number;
  discovered_peer_count: number;
  share_count: number;
  pending_pairing_count: number;
  kvm: KvmStatus;
  display: DisplaySessionStatus;
}

export interface DaemonConnection {
  ipc_addr: string;
  ipc_token: string;
}

export interface PreviewTarget {
  title: string;
  url: string;
  mime: string | null;
  sourceLabel: string;
  size: number;
}

export interface DiffItem {
  rel_path: string;
  local_size: number | null;
  remote_size: number | null;
  local_modified: string | null;
  remote_modified: string | null;
}

export interface FolderDiffReport {
  only_local: DiffItem[];
  only_remote: DiffItem[];
  newer_local: DiffItem[];
  newer_remote: DiffItem[];
  same_count: number;
  total_local_files: number;
  total_remote_files: number;
  total_local_bytes: number;
  total_remote_bytes: number;
}

export type SyncDirection = "push_local" | "pull_remote" | "bidirectional_newest";

export interface SyncExecuteSummary {
  uploaded_count: number;
  downloaded_count: number;
  skipped_same: number;
}

export interface NetAdapterCandidate {
  name: string;
  description: string;
  status: string;
  link_speed: string;
  ipv4: string | null;
  prefix_length: number | null;
  default_gateway: string | null;
  dns_servers: string[];
  dhcp_enabled: boolean;
  forwarding_enabled: boolean;
  is_virtual: boolean;
  is_wifi: boolean;
  is_direct_link_candidate: boolean;
  has_internet_route: boolean;
}

export interface SystemProxyHint {
  enabled: boolean;
  server: string | null;
}

export interface PeerNetShareOffer {
  peer_id: string;
  peer_name: string;
  active: boolean;
  gateway_ip: string;
  uplink_name: string | null;
  updated_at: string;
}

export interface NetShareSummary {
  ics_active: boolean;
  public_adapter: string | null;
  private_adapter: string | null;
  gateway_ip: string;
  joined_via_linkdesk: boolean;
  peer_offers: PeerNetShareOffer[];
}

export interface NetShareStatus {
  supported: boolean;
  ics_service_running: boolean;
  ics_service_start_type: string;
  ics_active: boolean;
  public_adapter: string | null;
  private_adapter: string | null;
  gateway_ip: string;
  suggested_public_adapter: string | null;
  suggested_private_adapter: string | null;
  adapters: NetAdapterCandidate[];
  proxy_hint: SystemProxyHint;
  joined_via_linkdesk: boolean;
  has_client_backup: boolean;
  backup_summary: string | null;
  peer_offers: PeerNetShareOffer[];
  last_error: string | null;
}

export interface NetShareActionResponse {
  message: string;
  status: NetShareStatus;
}

export interface GpuStat {
  name: string;
  utilization_percent: number | null;
  memory_used_mb: number | null;
  memory_total_mb: number | null;
  temperature_c: number | null;
}

export interface HostHardwareStats {
  hostname: string;
  os: string;
  cpu_usage_percent: number;
  cpu_cores: number;
  memory_used_bytes: number;
  memory_total_bytes: number;
  gpus: GpuStat[];
  agent_bridge_enabled: boolean;
  allow_commands: boolean;
  allow_file_write: boolean;
  allow_port_tunnels: boolean;
  allow_gui_control?: boolean;
  running_task_count: number;
  allowed_tunnel_ports: number[];
  sampled_at: string;
}

export interface ManagedServiceConfig {
  service_id: string;
  name: string;
  kind: string;
  work_dir: string;
  command: string;
  port: number;
  health_path: string;
  notes: string;
  exclusive_gpu?: boolean;
  idle_auto_stop_mins?: number;
}

export type ManagedServiceStatus = "stopped" | "starting" | "running" | "stopping" | "failed";

export interface ManagedServiceView {
  service_id: string;
  name: string;
  kind: string;
  port: number;
  health_path: string;
  notes: string;
  status: ManagedServiceStatus;
  ready: boolean;
  external_running: boolean;
  pid: number | null;
  started_at: string | null;
  stopped_at: string | null;
  exit_code: number | null;
  last_error: string | null;
  output_bytes: number;
  exclusive_gpu?: boolean;
  idle_auto_stop_mins?: number;
  idle_seconds?: number;
}

export interface LocalManagedServiceItem {
  config: ManagedServiceConfig;
  runtime: ManagedServiceView;
}

export interface ManagedServiceLogsResponse {
  service: ManagedServiceView;
  output: string;
  truncated: boolean;
}

export interface AgentComputeConfig {
  enabled: boolean;
  allow_commands: boolean;
  allow_file_write: boolean;
  allow_port_tunnels: boolean;
  allow_gui_control: boolean;
  allowed_share_ids: string[];
  allowed_tunnel_ports: number[];
  allow_any_localhost_port: boolean;
  max_concurrent_tasks: number;
  default_timeout_secs: number;
  queue_excess_tasks?: boolean;
  require_approval_for_high_risk?: boolean;
  approval_timeout_secs?: number;
  lease_expires_at?: string | null;
  lease_includes_gui?: boolean;
  services?: ManagedServiceConfig[];
}

export interface PendingApprovalView {
  approval_id: string;
  requester_name: string;
  kind: string;
  summary: string;
  reason: string;
  created_at: string;
  expires_at: string;
}

export type ApprovalDecision =
  | { action: "allow_once" }
  | { action: "allow_with_lease"; minutes: number; include_gui?: boolean }
  | { action: "deny" };

export interface McpSkillInfo {
  skill_name: string;
  default_install_path: string;
  installed: boolean;
  markdown: string;
}

export interface WatchRuleStatus {
  watch_id: string;
  peer_id: string;
  peer_name: string;
  local_share_id: string;
  local_share_label: string;
  local_rel_path: string;
  remote_share_id: string;
  remote_rel_path: string;
  ignore_patterns: string[];
  debounce_ms: number;
  status: string;
  watched_file_count: number;
  synced_files_total: number;
  last_synced_at: string | null;
  last_synced_file: string | null;
  last_error: string | null;
  started_at: string;
}

export interface QosConfig {
  enabled: boolean;
  auto_throttle_on_realtime: boolean;
  realtime_limit_mbps: number;
  manual_limit_mbps: number;
}

export interface QosStatus {
  config: QosConfig;
  throttling_active: boolean;
  effective_limit_mbps: number;
  reason: string;
  paced_bytes_total: number;
}

export type AgentTaskStatus =
  | "queued"
  | "running"
  | "completed"
  | "failed"
  | "cancelled"
  | "timed_out";

export interface AgentTaskSummary {
  task_id: string;
  requester_name: string;
  share_id: string;
  share_label: string;
  rel_cwd: string;
  command: string;
  status: AgentTaskStatus;
  exit_code: number | null;
  started_at: string;
  finished_at: string | null;
  output_bytes: number;
}

export interface AgentTaskLogsResponse {
  task: AgentTaskSummary;
  output: string;
  truncated: boolean;
}

export interface ActiveTunnelInfo {
  tunnel_id: string;
  peer_id: string;
  peer_name: string;
  label: string;
  local_port: number;
  remote_port: number;
  active_connections: number;
  bytes_tx: number;
  bytes_rx: number;
  started_at: string;
}

export interface McpInfoResponse {
  http_url: string;
  mcp_token: string;
  daemon_exe_path: string;
  stdio_config_json: string;
  http_config_json: string;
}

export interface ComputeSummary {
  agent_bridge_enabled: boolean;
  running_host_tasks: number;
  queued_host_tasks?: number;
  running_managed_services?: number;
  active_tunnel_count: number;
  active_watch_count?: number;
  pending_approval_count?: number;
  lease_expires_at?: string | null;
  lease_includes_gui?: boolean;
}

export type AudioFlow = "render" | "capture";

export type AudioFormFactor =
  | "speakers"
  | "headphones"
  | "headset"
  | "microphone"
  | "hdmi_display"
  | "line_level"
  | "virtual_cable"
  | "unknown";

export type AudioSourceKind = "system_device" | "app_process" | "microphone";

export interface AudioEndpointInfo {
  id: string;
  name: string;
  flow: AudioFlow;
  form_factor: AudioFormFactor;
  is_default: boolean;
  is_default_comm?: boolean;
  volume: number;
  muted: boolean;
  peak_level: number;
  is_virtual_cable?: boolean;
  is_hdmi_display?: boolean;
}

export interface AudioAppSessionInfo {
  pid: number;
  process_name: string;
  display_name: string;
  endpoint_id: string;
  endpoint_name: string;
  active: boolean;
  volume: number;
  muted: boolean;
  peak_level: number;
}

export interface AudioInventorySnapshot {
  hostname: string;
  captured_at: string;
  process_loopback_supported: boolean;
  render_devices: AudioEndpointInfo[];
  capture_devices: AudioEndpointInfo[];
  app_sessions: AudioAppSessionInfo[];
}

export interface AudioConfig {
  allow_peer_audio: boolean;
  allow_peer_mic_capture: boolean;
  auto_restore_routes?: boolean;
}

export interface AudioRouteTargetSpec {
  target_id?: string;
  target_host: string;
  device_id?: string | null;
  device_name: string;
  gain: number;
  muted: boolean;
  delay_ms: number;
}

export interface AudioRouteSpec {
  id?: string;
  name: string;
  source_host: string;
  source_kind: AudioSourceKind;
  source_device_id?: string | null;
  source_device_name: string;
  target_pid?: number | null;
  target_process_name?: string | null;
  exclude_pid: boolean;
  mute_source_endpoint: boolean;
  targets: AudioRouteTargetSpec[];
}

export interface AudioTargetLiveStatus {
  target_id: string;
  target_host: string;
  device_id?: string | null;
  device_name: string;
  gain: number;
  muted: boolean;
  delay_ms: number;
  peak_level: number;
  connected: boolean;
  error?: string | null;
}

export interface AudioRouteStatus {
  spec: AudioRouteSpec & { id: string };
  active: boolean;
  source_peak: number;
  frames_streamed: number;
  bytes_per_sec: number;
  started_at: string;
  last_error?: string | null;
  targets: AudioTargetLiveStatus[];
}

export interface InboundAudioStreamView {
  stream_id: string;
  peer_name: string;
  direction: "push_render" | "pull_capture" | string;
  device_name: string;
  is_microphone: boolean;
  started_at: string;
}

export interface AudioHubSummary {
  active_route_count: number;
  active_inbound_count: number;
  mic_active: boolean;
}

export interface AudioMatrixStateResponse {
  config: AudioConfig;
  local_inventory: AudioInventorySnapshot;
  remote_inventory: AudioInventorySnapshot | null;
  remote_error: string | null;
  routes: AudioRouteStatus[];
  inbound: InboundAudioStreamView[];
}

export interface ScreenControlState {
  brightness: number;
  brightness_mode: "hardware_wmi" | "hardware_ddc" | "gamma" | string;
  eye_care_enabled: boolean;
  eye_care_strength: number;
  color_temp_kelvin: number;
  volume: number;
  muted: boolean;
}

export interface ScreenControlPatch {
  brightness?: number;
  eye_care_enabled?: boolean;
  eye_care_strength?: number;
  volume?: number;
  muted?: boolean;
}

export type QuickScreenAction = "screen_off" | "lock_screen" | "reset_display";

export interface ScreenControlBothResponse {
  local: ScreenControlState;
  remote: ScreenControlState | null;
  remote_error: string | null;
}

export interface DaemonSnapshot {
  status: DaemonStatus;
  peers: DiscoveredPeer[];
  trusted_peers: TrustedPeerView[];
  shares: ShareSummary[];
  local_shares: LocalShareDetail[];
  pending_pairings: PendingPairingView[];
  pair_attempts: PairAttemptStatus[];
  transfers: TransferRecord[];
  kvm: KvmInfoResponse;
  display: DisplayInfoResponse;
  clipboard_history: ClipboardHistoryItem[];
  netshare: NetShareSummary;
  compute: ComputeSummary;
  pending_approvals?: PendingApprovalView[];
  qos?: QosStatus;
  audio?: AudioHubSummary;
  build_info?: LocalBuildView;
}
