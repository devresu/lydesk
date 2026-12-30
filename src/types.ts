export interface RecentConnection {
  target: string;
  label: string;
  code: string | null;
  last_connected_ms: number;
}

export type StreamPreset = "low_latency" | "balanced" | "ultra" | "bandwidth";
export type CaptureMode = "auto" | "gdi";
export type PreferredCodec = "auto" | "lyd1";
export type TargetFps = 0 | 30 | 60 | 90 | 120 | 144 | 240;

export interface PublicConfig {
  device_name: string;
  host_port: number;
  auto_start_host: boolean;
  require_approval: boolean;
  default_allow_control: boolean;
  default_allow_clipboard: boolean;
  default_allow_files: boolean;
  has_passcode: boolean;
  relay_server: string;
  relay_key: string;
  enable_upnp: boolean;
  theme: "dark" | "light";
  reduced_motion: boolean;
  default_preset: StreamPreset;
  default_fps: TargetFps;
  resolution_cap: 0 | 1920 | 1600 | 1280 | 960;
  capture_mode: CaptureMode;
  preferred_codec: PreferredCodec;
  low_ram_mode: boolean;
  adaptive_quality: boolean;
  show_remote_cursor: boolean;
  auto_check_updates: boolean;
  recent_connections: RecentConnection[];
}

export interface MemoryStats {
  rust_ws_mb: number;
  rust_private_mb: number;
  webview_ws_mb: number;
  webview_private_mb: number;
  total_ws_mb: number;
  total_private_mb: number;
  process_count: number;
  budget_mb: number;
}

export interface ActiveHostSession {
  client_name: string;
  remote_addr: string;
  allow_control: boolean;
  allow_clipboard: boolean;
  allow_files: boolean;
  started_at_ms: number;
  backend: string;
  privacy_curtain: boolean;
}

export interface IncomingRequest {
  request_id: number;
  client_name: string;
  remote_addr: string;
  requested_view_only: boolean;
  expires_in_secs: number;
}

export interface HostStatus {
  running: boolean;
  code: string;
  port: number;
  local_addrs: string[];
  stun_public_ip: string | null;
  upnp_external_ip: string | null;
  upnp_status: string | null;
  relay_status: string;
  p2p_status: string;
  dir_status: string;
  elevated: boolean;
  error: string | null;
  active_session: ActiveHostSession | null;
  pending_request: IncomingRequest | null;
}

export interface DiscoveredPeer {
  code: string;
  name: string;
  addr: string;
  port: number;
  requires_approval: boolean;
  requires_passcode: boolean;
}

export interface MonitorInfo {
  index: number;
  name: string;
  width: number;
  height: number;
  x: number;
  y: number;
  primary: boolean;
}

export interface ViewerSession {
  state:
    | "idle"
    | "discovering"
    | "handshaking"
    | "awaiting_approval"
    | "connected"
    | "error";
  target: string;
  host_name: string;
  transport_mode: string;
  codec_name: string;
  monitors: MonitorInfo[];
  active_monitor: number;
  allow_control: boolean;
  allow_clipboard: boolean;
  allow_files: boolean;
  elevated_warning: boolean;
  privacy_curtain: boolean;
  curtain_error: string | null;
  error: string | null;
  notice: string | null;
}

export interface ViewerStats {
  fps: number;
  rtt_ms: number;
  bitrate_kbps: number;
  capture_ms: number;
  encode_ms: number;
  decode_ms: number;
  width: number;
  height: number;
  src_width: number;
  src_height: number;
  dropped_frames: number;
  transport_mode: string;
  codec_name: string;
}

export interface FileTransferProgress {
  id: number;
  name: string;
  sent: number;
  total: number;
  status: "sending" | "verifying" | "done" | "error";
  message: string | null;
}

export interface BootstrapDto {
  config: PublicConfig;
  host_status: HostStatus;
  stream_port: number;
  stream_token: string;
  nearby_peers: DiscoveredPeer[];
}

export interface RelayTestResult {
  ok: boolean;
  rtt_ms: number | null;
  error: string | null;
}

export interface UpdateInfo {
  current_version: string;
  latest_version: string;
  tag_name: string;
  update_available: boolean;
  release_url: string;
  release_notes: string;
  published_at: string | null;
  asset_name: string | null;
  asset_size: number;
  download_url: string | null;
  expected_sha256: string | null;
  install_mode: "portable" | "installer" | "manual";
}

export interface UpdateProgress {
  status: "downloading" | "verifying" | "installing" | "done" | "error";
  downloaded: number;
  total: number;
  percent: number;
  message: string | null;
}

export interface SettingsPatch {
  device_name?: string;
  require_approval?: boolean;
  default_allow_control?: boolean;
  default_allow_clipboard?: boolean;
  default_allow_files?: boolean;
  relay_server?: string;
  relay_key?: string;
  enable_upnp?: boolean;
  theme?: "dark" | "light";
  reduced_motion?: boolean;
  default_preset?: StreamPreset;
  default_fps?: TargetFps;
  resolution_cap?: 0 | 1920 | 1600 | 1280 | 960;
  capture_mode?: CaptureMode;
  preferred_codec?: PreferredCodec;
  low_ram_mode?: boolean;
  adaptive_quality?: boolean;
  show_remote_cursor?: boolean;
  auto_check_updates?: boolean;
  passcode?: string;
}
