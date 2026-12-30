use crate::capture::{
    boost_capture_thread_priority, enumerate_monitors, is_process_elevated, DxgiGpuFrame,
    HighResTimerGuard, ScreenCapturer,
};
use crate::clipboard;
use crate::config::{received_files_dir, AppConfig};
use crate::curtain::PrivacyCurtain;
use crate::input::InputInjector;
use crate::memory::trim_tree_working_set;
use crate::nostr_dir::{self, DirectoryRecord, DEFAULT_NOSTR_RELAYS};
use crate::p2p::{self, PeerStream};
use crate::upnp::{local_ipv4_addrs, map_port};
use lydesk_core::discovery::{
    bind_discovery_socket, decode_packet, send_beacon, DiscoveryPacket, PeerRegistry,
};
use lydesk_core::relay_proto::{read_ctrl, tune_tcp_socket, write_ctrl, RelayMessage};
use lydesk_core::stun::discover_public_addr;
use lydesk_core::{
    generate_code, host_handshake, normalize_code, sanitize_filename, FrameEncoder, Message,
    QualityPreset,
};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tokio::fs::File;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, Mutex, Notify, RwLock, Semaphore};
use tracing::{info, warn};

const MAX_RECEIVED_FILE_BYTES: u64 = 500 * 1024 * 1024; // 500 MB safety cap

#[derive(Debug, Clone, Serialize)]
pub struct HostStatusDto {
    pub running: bool,
    pub code: String,
    pub port: u16,
    pub local_addrs: Vec<String>,
    pub stun_public_ip: Option<String>,
    pub upnp_external_ip: Option<String>,
    pub upnp_status: Option<String>,
    pub relay_status: String, // "disabled" | "connecting" | "online" | "error: ..."
    pub p2p_status: String,   // "starting" | "ready" | "error: ..."
    pub dir_status: String,   // "starting" | "N/M relays" | "offline"
    pub elevated: bool,
    pub error: Option<String>,
    pub active_session: Option<ActiveHostSessionDto>,
    pub pending_request: Option<IncomingRequestDto>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActiveHostSessionDto {
    pub client_name: String,
    pub remote_addr: String,
    pub allow_control: bool,
    pub allow_clipboard: bool,
    pub allow_files: bool,
    pub started_at_ms: u64,
    pub backend: String,
    pub privacy_curtain: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct IncomingRequestDto {
    pub request_id: u64,
    pub client_name: String,
    pub remote_addr: String,
    pub requested_view_only: bool,
    pub expires_in_secs: u64,
}

pub enum ApprovalDecision {
    Accept { allow_control: bool },
    Decline,
}

struct PendingApproval {
    request_id: u64,
    dto: IncomingRequestDto,
    tx: oneshot::Sender<ApprovalDecision>,
}

struct SessionPermissions {
    allow_control: bool,
    allow_clipboard: bool,
    allow_files: bool,
}

struct ActiveSessionControl {
    disconnect: Arc<AtomicBool>,
    perms: Arc<RwLock<SessionPermissions>>,
    tx_update_perms: mpsc::Sender<Message>,
    curtain: Arc<Mutex<Option<PrivacyCurtain>>>,
    dto: ActiveHostSessionDto,
}

#[derive(Default)]
struct RateLimiter {
    attempts: HashMap<String, Vec<Instant>>,
}

impl RateLimiter {
    fn is_blocked(&mut self, key: &str) -> bool {
        let now = Instant::now();
        let entry = self.attempts.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        entry.len() >= 5
    }

    fn record_failure(&mut self, key: &str) {
        self.attempts
            .entry(key.to_string())
            .or_default()
            .push(Instant::now());
    }

    fn clear(&mut self, key: &str) {
        self.attempts.remove(key);
    }
}

fn random_token() -> String {
    let mut b = [0u8; 16];
    OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct HostRuntime {
    app: AppHandle,
    config: Arc<RwLock<AppConfig>>,
    peers: PeerRegistry,
    code: RwLock<String>,
    relay_token: RwLock<String>,
    port: RwLock<u16>,
    running: AtomicBool,
    error: RwLock<Option<String>>,
    stun_public_ip: RwLock<Option<String>>,
    upnp_external_ip: RwLock<Option<String>>,
    upnp_status: RwLock<Option<String>>,
    relay_status: RwLock<String>,
    p2p_status: RwLock<String>,
    dir_status: RwLock<String>,
    p2p_endpoint: RwLock<Option<iroh::Endpoint>>,
    relay_reload: Notify,
    beacon_notify: Notify,
    p2p_notify: Notify,
    handshake_limit: Arc<Semaphore>,
    pending_approval: Mutex<Option<PendingApproval>>,
    next_request_id: Mutex<u64>,
    active_session: Mutex<Option<ActiveSessionControl>>,
    rate_limiter: Mutex<RateLimiter>,
}

impl HostRuntime {
    pub fn new(app: AppHandle, config: Arc<RwLock<AppConfig>>, peers: PeerRegistry) -> Arc<Self> {
        Arc::new(Self {
            app,
            config,
            peers,
            code: RwLock::new(generate_code()),
            relay_token: RwLock::new(random_token()),
            port: RwLock::new(0),
            running: AtomicBool::new(false),
            error: RwLock::new(None),
            stun_public_ip: RwLock::new(None),
            upnp_external_ip: RwLock::new(None),
            upnp_status: RwLock::new(None),
            relay_status: RwLock::new("disabled".into()),
            p2p_status: RwLock::new("starting".into()),
            dir_status: RwLock::new("starting".into()),
            p2p_endpoint: RwLock::new(None),
            relay_reload: Notify::new(),
            beacon_notify: Notify::new(),
            p2p_notify: Notify::new(),
            handshake_limit: Arc::new(Semaphore::new(8)),
            pending_approval: Mutex::new(None),
            next_request_id: Mutex::new(1),
            active_session: Mutex::new(None),
            rate_limiter: Mutex::new(RateLimiter::default()),
        })
    }

    pub async fn status(&self) -> HostStatusDto {
        let active_session = self.active_session.lock().await.as_ref().map(|s| s.dto.clone());
        let pending_request = self
            .pending_approval
            .lock()
            .await
            .as_ref()
            .map(|p| p.dto.clone());
        HostStatusDto {
            running: self.running.load(Ordering::SeqCst),
            code: self.code.read().await.clone(),
            port: *self.port.read().await,
            local_addrs: local_ipv4_addrs(),
            stun_public_ip: self.stun_public_ip.read().await.clone(),
            upnp_external_ip: self.upnp_external_ip.read().await.clone(),
            upnp_status: self.upnp_status.read().await.clone(),
            relay_status: self.relay_status.read().await.clone(),
            p2p_status: self.p2p_status.read().await.clone(),
            dir_status: self.dir_status.read().await.clone(),
            elevated: is_process_elevated(),
            error: self.error.read().await.clone(),
            active_session,
            pending_request,
        }
    }

    pub async fn emit_status(&self) {
        let dto = self.status().await;
        let _ = self.app.emit("host-status", dto);
    }

    pub async fn current_code(&self) -> String {
        self.code.read().await.clone()
    }

    pub async fn p2p_endpoint(&self) -> Option<iroh::Endpoint> {
        self.p2p_endpoint.read().await.clone()
    }

    pub async fn rotate_code(&self) -> String {
        let new_code = generate_code();
        *self.code.write().await = new_code.clone();
        *self.relay_token.write().await = random_token();
        self.relay_reload.notify_one();
        self.beacon_notify.notify_one();
        self.p2p_notify.notify_one();
        self.emit_status().await;
        new_code
    }

    pub fn notify_config_changed(&self) {
        self.relay_reload.notify_one();
        self.beacon_notify.notify_one();
        self.p2p_notify.notify_one();
    }

    pub async fn respond_approval(&self, request_id: u64, decision: ApprovalDecision) -> Result<(), String> {
        let mut guard = self.pending_approval.lock().await;
        if let Some(pending) = guard.take() {
            if pending.request_id == request_id {
                let _ = pending.tx.send(decision);
                drop(guard);
                self.emit_status().await;
                return Ok(());
            } else {
                *guard = Some(pending);
                return Err("Approval request expired or mismatch".into());
            }
        }
        Err("No pending connection request".into())
    }

    pub async fn disconnect_active(&self) {
        let guard = self.active_session.lock().await;
        if let Some(s) = guard.as_ref() {
            s.disconnect.store(true, Ordering::SeqCst);
            *s.curtain.lock().await = None;
            let _ = s
                .tx_update_perms
                .try_send(Message::Disconnect {
                    reason: "Host ended the session".into(),
                });
        }
    }

    pub async fn set_host_curtain(&self, enabled: bool) {
        let guard = self.active_session.lock().await;
        if let Some(s) = guard.as_ref() {
            let mut c = s.curtain.lock().await;
            let (active, err) = if enabled {
                if c.is_some() {
                    (true, None)
                } else {
                    match PrivacyCurtain::activate() {
                        Ok(cur) => {
                            *c = Some(cur);
                            (true, None)
                        }
                        Err(e) => (false, Some(e)),
                    }
                }
            } else {
                *c = None;
                (false, None)
            };
            drop(c);
            let tx = s.tx_update_perms.clone();
            drop(guard);
            let mut wg = self.active_session.lock().await;
            if let Some(s2) = wg.as_mut() {
                s2.dto.privacy_curtain = active;
            }
            drop(wg);
            let _ = tx.try_send(Message::PrivacyCurtainState { active, error: err });
            self.emit_status().await;
        }
    }

    pub async fn update_active_permissions(
        &self,
        allow_control: bool,
        allow_clipboard: bool,
        allow_files: bool,
    ) {
        let mut guard = self.active_session.lock().await;
        if let Some(s) = guard.as_mut() {
            {
                let mut p = s.perms.write().await;
                p.allow_control = allow_control;
                p.allow_clipboard = allow_clipboard;
                p.allow_files = allow_files;
            }
            // Automatically lift screen curtain if host switches session to View Only
            if !allow_control && s.dto.privacy_curtain {
                *s.curtain.lock().await = None;
                s.dto.privacy_curtain = false;
                let _ = s.tx_update_perms.try_send(Message::PrivacyCurtainState {
                    active: false,
                    error: None,
                });
            }
            s.dto.allow_control = allow_control;
            s.dto.allow_clipboard = allow_clipboard;
            s.dto.allow_files = allow_files;
            let _ = s.tx_update_perms.try_send(Message::PermissionsUpdate {
                allow_control,
                allow_clipboard,
                allow_files,
            });
            drop(guard);
            self.emit_status().await;
        }
    }

    pub async fn start(self: &Arc<Self>) {
        let preferred_port = self.config.read().await.host_port;
        let bind_res = TcpListener::bind(("0.0.0.0", preferred_port)).await;
        let listener = match bind_res {
            Ok(l) => l,
            Err(_) => match TcpListener::bind(("0.0.0.0", 0)).await {
                Ok(l) => l,
                Err(e) => {
                    *self.error.write().await = Some(format!("Failed to start host server: {e}"));
                    self.emit_status().await;
                    return;
                }
            },
        };

        let bound_port = listener.local_addr().map(|a| a.port()).unwrap_or(preferred_port);
        *self.port.write().await = bound_port;
        self.running.store(true, Ordering::SeqCst);
        *self.error.write().await = None;
        info!("LyDesk host server listening on 0.0.0.0:{bound_port}");
        self.emit_status().await;

        // Spawn LAN UDP discovery beacon & query responder
        let disc_self = self.clone();
        tokio::spawn(async move {
            disc_self.run_discovery_loop().await;
        });

        // Spawn optional relay registration & bridge client
        let relay_self = self.clone();
        tokio::spawn(async move {
            relay_self.run_relay_loop().await;
        });

        // Optional UPnP port mapping
        let upnp_self = self.clone();
        tokio::spawn(async move {
            upnp_self.try_upnp_map().await;
        });

        // Public IPv4 discovery via RFC 5389 STUN (non-blocking, zero relay needed)
        let stun_self = self.clone();
        tokio::spawn(async move {
            stun_self.refresh_stun().await;
        });

        // Serverless global P2P (Iroh QUIC + hole punching + port-443 HTTPS relay fallback)
        // + encrypted Nostr WSS (port 443) 5-char code directory
        let p2p_self = self.clone();
        tokio::spawn(async move {
            p2p_self.run_p2p_loop().await;
        });

        // Global emergency disconnect hotkey (Ctrl+Alt+Shift+Q)
        #[cfg(windows)]
        {
            let hk_self = self.clone();
            std::thread::Builder::new()
                .name("lydesk-hotkey".into())
                .spawn(move || run_emergency_hotkey(hk_self))
                .ok();
        }

        // Accept loop
        loop {
            match listener.accept().await {
                Ok((stream, addr)) => {
                    tune_tcp_socket(&stream);
                    let me = self.clone();
                    tokio::spawn(async move {
                        me.handle_incoming(stream, addr, "Direct".into()).await;
                    });
                }
                Err(e) => {
                    warn!("Host accept error: {e}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        }
    }

    pub async fn refresh_stun(&self) -> Option<String> {
        match discover_public_addr().await {
            Ok(res) => {
                *self.stun_public_ip.write().await = Some(res.public_ip.clone());
                self.emit_status().await;
                Some(res.public_ip)
            }
            Err(_) => {
                *self.stun_public_ip.write().await = None;
                self.emit_status().await;
                None
            }
        }
    }

    pub async fn try_upnp_map(&self) {
        let enabled = self.config.read().await.enable_upnp;
        if !enabled {
            *self.upnp_external_ip.write().await = None;
            *self.upnp_status.write().await = None;
            self.emit_status().await;
            return;
        }
        let port = *self.port.read().await;
        let local_ip = local_ipv4_addrs()
            .first()
            .and_then(|s| s.parse::<Ipv4Addr>().ok())
            .unwrap_or(Ipv4Addr::UNSPECIFIED);
        if local_ip.is_unspecified() || local_ip.is_loopback() {
            *self.upnp_status.write().await = Some("No LAN IPv4 interface for UPnP".into());
            self.emit_status().await;
            return;
        }
        *self.upnp_status.write().await = Some("Mapping router port...".into());
        self.emit_status().await;
        match map_port(local_ip, port).await {
            Ok(ext_ip) => {
                *self.upnp_external_ip.write().await = Some(ext_ip.clone());
                *self.upnp_status.write().await = Some(format!("Mapped {ext_ip}:{port}"));
            }
            Err(err) => {
                *self.upnp_external_ip.write().await = None;
                *self.upnp_status.write().await = Some(err);
            }
        }
        self.emit_status().await;
    }

    async fn run_discovery_loop(self: Arc<Self>) {
        let Ok(sock) = bind_discovery_socket(lydesk_core::DEFAULT_DISCOVERY_PORT) else {
            warn!("Could not bind LAN discovery UDP port (another instance may own it)");
            return;
        };
        let sock = Arc::new(sock);

        // Periodic + on-demand beacon sender (fires immediately on launch & code rotation!)
        let tx_sock = sock.clone();
        let tx_self = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            loop {
                let pkt = tx_self.build_beacon().await;
                send_beacon(&tx_sock, &pkt, None).await;
                tokio::select! {
                    _ = tick.tick() => {}
                    _ = tx_self.beacon_notify.notified() => {}
                }
            }
        });

        // Receiver for peer beacons & active queries
        let mut buf = [0u8; 1024];
        loop {
            let Ok((n, src)) = sock.recv_from(&mut buf).await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Some(pkt) = decode_packet(&buf[..n]) else {
                continue;
            };
            match pkt {
                DiscoveryPacket::Beacon {
                    code,
                    name,
                    port,
                    requires_approval,
                    requires_passcode,
                } => {
                    self.peers
                        .upsert(lydesk_core::discovery::DiscoveredPeer {
                            code,
                            name,
                            addr: src.ip().to_string(),
                            port,
                            requires_approval,
                            requires_passcode,
                            last_seen: None,
                        });
                }
                DiscoveryPacket::Query { code } => {
                    let my_code = self.code.read().await.clone();
                    if normalize_code(&code) == my_code {
                        let reply = self.build_beacon().await;
                        send_beacon(&sock, &reply, Some(src)).await;
                    }
                }
            }
        }
    }

    async fn build_beacon(&self) -> DiscoveryPacket {
        let cfg = self.config.read().await;
        DiscoveryPacket::Beacon {
            code: self.code.read().await.clone(),
            name: cfg.device_name.clone(),
            port: *self.port.read().await,
            requires_approval: cfg.require_approval,
            requires_passcode: cfg.has_passcode(),
        }
    }

    async fn run_relay_loop(self: Arc<Self>) {
        let mut backoff_secs = 2u64;
        let mut collision_retries = 0u8;
        loop {
            let (relay_addr, relay_key) = {
                let cfg = self.config.read().await;
                (cfg.relay_server.trim().to_string(), cfg.relay_key.trim().to_string())
            };
            if relay_addr.is_empty() {
                *self.relay_status.write().await = "disabled".into();
                backoff_secs = 2;
                collision_retries = 0;
                self.emit_status().await;
                self.relay_reload.notified().await;
                continue;
            }

            let target = if relay_addr.contains(':') {
                relay_addr.clone()
            } else {
                format!("{relay_addr}:{}", lydesk_core::DEFAULT_RELAY_PORT)
            };

            *self.relay_status.write().await = "connecting".into();
            self.emit_status().await;

            let connect_res =
                tokio::time::timeout(Duration::from_secs(6), TcpStream::connect(&target)).await;
            let mut stream = match connect_res {
                Ok(Ok(s)) => s,
                Ok(Err(e)) => {
                    *self.relay_status.write().await = format!("error: {e}");
                    self.emit_status().await;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        _ = self.relay_reload.notified() => { backoff_secs = 2; }
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
                Err(_) => {
                    *self.relay_status.write().await = "error: relay timed out".into();
                    self.emit_status().await;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        _ = self.relay_reload.notified() => { backoff_secs = 2; }
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
            };
            tune_tcp_socket(&stream);

            let code = self.code.read().await.clone();
            let token = self.relay_token.read().await.clone();
            let name = self.config.read().await.device_name.clone();
            let port = *self.port.read().await;
            let local_addrs: Vec<String> = local_ipv4_addrs()
                .into_iter()
                .map(|ip| format!("{ip}:{port}"))
                .collect();
            let access_key = if relay_key.is_empty() {
                None
            } else {
                Some(relay_key.clone())
            };

            if write_ctrl(
                &mut stream,
                &RelayMessage::HostRegister {
                    code: code.clone(),
                    token: token.clone(),
                    name,
                    host_port: port,
                    local_addrs,
                    access_key,
                },
            )
            .await
            .is_err()
            {
                tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                backoff_secs = (backoff_secs * 2).min(30);
                continue;
            }

            let ack = tokio::time::timeout(Duration::from_secs(5), read_ctrl(&mut stream)).await;
            match ack {
                Ok(Ok(RelayMessage::HostRegisterAck { ok: true, .. })) => {
                    backoff_secs = 2;
                    collision_retries = 0;
                    *self.relay_status.write().await = "online".into();
                    self.emit_status().await;
                }
                Ok(Ok(RelayMessage::HostRegisterAck {
                    code_collision: true,
                    error,
                    ..
                })) => {
                    if collision_retries < 3 {
                        collision_retries += 1;
                        let new_code = generate_code();
                        *self.code.write().await = new_code;
                        *self.relay_token.write().await = random_token();
                        self.beacon_notify.notify_one();
                        self.emit_status().await;
                        continue;
                    }
                    *self.relay_status.write().await =
                        format!("error: {}", error.unwrap_or_else(|| "code collision".into()));
                    self.emit_status().await;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        _ = self.relay_reload.notified() => { backoff_secs = 2; collision_retries = 0; }
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
                Ok(Ok(RelayMessage::HostRegisterAck { error, .. })) => {
                    *self.relay_status.write().await =
                        format!("error: {}", error.unwrap_or_else(|| "rejected".into()));
                    self.emit_status().await;
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        _ = self.relay_reload.notified() => { backoff_secs = 2; }
                    }
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
                _ => {
                    *self.relay_status.write().await = "error: relay handshake failed".into();
                    self.emit_status().await;
                    tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
                    backoff_secs = (backoff_secs * 2).min(30);
                    continue;
                }
            }

            let (mut reader, mut writer) = stream.into_split();
            let (in_tx, mut in_rx) = mpsc::channel::<Result<RelayMessage, std::io::Error>>(16);
            let ctrl_reader_task = tokio::spawn(async move {
                loop {
                    let res = read_ctrl(&mut reader).await;
                    let is_err = res.is_err();
                    if in_tx.send(res).await.is_err() || is_err {
                        break;
                    }
                }
            });
            let mut hb = tokio::time::interval(Duration::from_secs(20));
            hb.tick().await;

            loop {
                tokio::select! {
                    _ = self.relay_reload.notified() => {
                        let _ = write_ctrl(
                            &mut writer,
                            &RelayMessage::HostUnregister {
                                code: code.clone(),
                                token: token.clone(),
                            },
                        )
                        .await;
                        backoff_secs = 2;
                        break;
                    }
                    _ = hb.tick() => {
                        if write_ctrl(
                            &mut writer,
                            &RelayMessage::HostHeartbeat {
                                code: code.clone(),
                                token: token.clone(),
                            },
                        )
                        .await
                        .is_err()
                        {
                            break;
                        }
                    }
                    maybe_msg = in_rx.recv() => {
                        match maybe_msg {
                            Some(Ok(RelayMessage::HostBridgeRequest { bridge_id, viewer_public_addr })) => {
                                let me = self.clone();
                                let t_addr = target.clone();
                                let tok = token.clone();
                                tokio::spawn(async move {
                                    me.attach_relay_bridge(t_addr, bridge_id, tok, viewer_public_addr).await;
                                });
                            }
                            Some(Ok(RelayMessage::HostHeartbeatAck { ok: true }))
                            | Some(Ok(RelayMessage::Pong)) => {}
                            _ => break,
                        }
                    }
                }
            }
            ctrl_reader_task.abort();
        }
    }

    async fn attach_relay_bridge(
        self: Arc<Self>,
        relay_addr: String,
        bridge_id: String,
        token: String,
        viewer_public_addr: String,
    ) {
        let Ok(Ok(mut stream)) =
            tokio::time::timeout(Duration::from_secs(6), TcpStream::connect(&relay_addr)).await
        else {
            return;
        };
        tune_tcp_socket(&stream);
        if write_ctrl(
            &mut stream,
            &RelayMessage::BridgeAttach {
                role: "host".into(),
                bridge_id,
                token: Some(token),
            },
        )
        .await
        .is_err()
        {
            return;
        }
        match tokio::time::timeout(Duration::from_secs(20), read_ctrl(&mut stream)).await {
            Ok(Ok(RelayMessage::BridgeReady { .. })) => {
                let peer_addr: SocketAddr = viewer_public_addr
                    .parse()
                    .unwrap_or_else(|_| SocketAddr::from(([0, 0, 0, 0], 0)));
                self.handle_incoming(stream, peer_addr, "Relay".into()).await;
            }
            Ok(Ok(RelayMessage::BridgeError { error, .. })) => {
                warn!("Relay bridge rejected: {error}");
            }
            _ => {}
        }
    }

    async fn run_p2p_loop(self: Arc<Self>) {
        *self.p2p_status.write().await = "starting".into();
        *self.dir_status.write().await = "starting".into();
        self.emit_status().await;

        let endpoint = match p2p::bind_p2p_endpoint().await {
            Ok(ep) => ep,
            Err(e) => {
                warn!("Global P2P unavailable: {e}");
                *self.p2p_status.write().await = format!("error: {e}");
                *self.dir_status.write().await = "offline".into();
                self.emit_status().await;
                return;
            }
        };

        *self.p2p_endpoint.write().await = Some(endpoint.clone());
        // Briefly wait for home HTTPS/443 relay registration so strict firewalls work immediately
        let _ = tokio::time::timeout(Duration::from_secs(6), endpoint.online()).await;
        *self.p2p_status.write().await = "ready".into();
        self.emit_status().await;
        info!("Global P2P endpoint ready: {}", endpoint.id());

        // Directory publisher task (publishes encrypted EndpointAddr across WSS port-443 Nostr pool)
        let pub_self = self.clone();
        let pub_ep = endpoint.clone();
        tokio::spawn(async move {
            let signing_key = nostr_dir::generate_signing_key();
            loop {
                let code = pub_self.code.read().await.clone();
                let (host_name, requires_approval, requires_passcode) = {
                    let cfg = pub_self.config.read().await;
                    (cfg.device_name.clone(), cfg.require_approval, cfg.has_passcode())
                };
                if let Ok(addr_json) = p2p::serialize_endpoint_addr(&pub_ep.addr()) {
                    let rec = DirectoryRecord {
                        code,
                        host_name,
                        endpoint_addr_json: addr_json,
                        ts: nostr_dir::now_unix_secs(),
                        requires_approval,
                        requires_passcode,
                    };
                    let outcome =
                        nostr_dir::publish_record(DEFAULT_NOSTR_RELAYS, &signing_key, rec).await;
                    let next_status = if outcome.ok_count > 0 {
                        format!("{}/{} relays", outcome.ok_count, outcome.total)
                    } else {
                        "offline".into()
                    };
                    *pub_self.dir_status.write().await = next_status;
                    pub_self.emit_status().await;
                }

                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(90)) => {}
                    _ = pub_self.p2p_notify.notified() => {}
                }
            }
        });

        // Incoming Iroh QUIC accept loop (direct UDP hole punch OR automatic HTTPS/443 relay fallback)
        while let Some(incoming) = endpoint.accept().await {
            let me = self.clone();
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else {
                    return;
                };
                let via = p2p::describe_connection_path(&conn).to_string();
                let remote_id = conn.remote_id().to_string();
                let short_id = if remote_id.len() > 12 {
                    format!("{}…", &remote_id[..12])
                } else {
                    remote_id.clone()
                };
                let Ok(stream) = p2p::accept_p2p_bi(&conn).await else {
                    conn.close(0u32.into(), b"no bi stream");
                    return;
                };
                me.handle_incoming_stream(stream, format!("p2p:{remote_id}"), short_id, via)
                    .await;
                conn.close(0u32.into(), b"session ended");
            });
        }
    }

    async fn handle_incoming(self: Arc<Self>, stream: TcpStream, peer: SocketAddr, via: String) {
        let ip_str = peer.ip().to_string();
        self.handle_incoming_stream(stream, ip_str.clone(), ip_str, via)
            .await;
    }

    async fn handle_incoming_stream<S: PeerStream>(
        self: Arc<Self>,
        stream: S,
        rate_key: String,
        peer: String,
        via: String,
    ) {
        let Ok(_hs_permit) = self.handshake_limit.clone().try_acquire_owned() else {
            warn!("Dropping excess concurrent handshake from {peer}");
            return;
        };
        let blocked = self.rate_limiter.lock().await.is_blocked(&rate_key);
        let busy = self.active_session.lock().await.is_some();

        let reject_code = if blocked {
            Some(lydesk_core::crypto::HANDSHAKE_RATE_LIMITED)
        } else if busy {
            Some(lydesk_core::crypto::HANDSHAKE_BUSY)
        } else {
            None
        };

        let expected_code = self.code.read().await.clone();
        let passcode_auth = self.config.read().await.passcode_auth();
        let pass_ref = passcode_auth.as_ref().map(|(s, h)| (s, h));

        let hs = match tokio::time::timeout(
            Duration::from_secs(15),
            host_handshake(stream, &expected_code, pass_ref, reject_code),
        )
        .await
        {
            Ok(Ok(res)) => {
                self.rate_limiter.lock().await.clear(&rate_key);
                res
            }
            Ok(Err(lydesk_core::CryptoError::InvalidCredentials)) => {
                self.rate_limiter.lock().await.record_failure(&rate_key);
                warn!("Rejected invalid credentials from {peer}");
                return;
            }
            Ok(Err(e)) => {
                warn!("Host handshake failed from {peer}: {e}");
                return;
            }
            Err(_) => {
                warn!("Host handshake timeout from {peer}");
                return;
            }
        };

        let mut reader = hs.reader;
        let mut writer = hs.writer;
        let client = hs.client;

        let cfg_snapshot = self.config.read().await.clone();
        let allow_control = if cfg_snapshot.require_approval {
            let req_id = {
                let mut n = self.next_request_id.lock().await;
                let id = *n;
                *n += 1;
                id
            };
            let (tx, rx) = oneshot::channel();
            let dto = IncomingRequestDto {
                request_id: req_id,
                client_name: client.client_name.clone(),
                remote_addr: format!("{peer} ({via})"),
                requested_view_only: client.view_only,
                expires_in_secs: 30,
            };
            {
                let mut pending = self.pending_approval.lock().await;
                if pending.is_some() {
                    let _ = writer
                        .send(&Message::SessionRejected {
                            reason: "Host is reviewing another connection request".into(),
                        })
                        .await;
                    return;
                }
                *pending = Some(PendingApproval {
                    request_id: req_id,
                    dto: dto.clone(),
                    tx,
                });
            }
            if let Some(win) = self.app.get_webview_window("main") {
                let _ = win.request_user_attention(Some(tauri::UserAttentionType::Critical));
            }
            let _ = self.app.emit("incoming-request", dto);
            self.emit_status().await;

            let decision = tokio::time::timeout(Duration::from_secs(30), rx).await;
            {
                let mut pending = self.pending_approval.lock().await;
                if pending.as_ref().map(|p| p.request_id) == Some(req_id) {
                    *pending = None;
                }
            }
            self.emit_status().await;

            match decision {
                Ok(Ok(ApprovalDecision::Accept { allow_control })) => {
                    allow_control && !client.view_only
                }
                Ok(Ok(ApprovalDecision::Decline)) => {
                    let _ = writer
                        .send(&Message::SessionRejected {
                            reason: "Connection declined by host".into(),
                        })
                        .await;
                    return;
                }
                _ => {
                    let _ = writer
                        .send(&Message::SessionRejected {
                            reason: "Connection request timed out".into(),
                        })
                        .await;
                    return;
                }
            }
        } else {
            cfg_snapshot.default_allow_control && !client.view_only
        };

        let monitors = enumerate_monitors();
        if monitors.is_empty() {
            let _ = writer
                .send(&Message::SessionRejected {
                    reason: "No active displays found on host".into(),
                })
                .await;
            return;
        }
        let active_mon_idx = 0u16;
        let elevated_warning = !is_process_elevated();
        let try_h264 = client.supports_h264 && cfg_snapshot.preferred_codec != "lyd1";
        let init_codec_label = if try_h264 {
            "H.264 GPU"
        } else {
            "LYD1 Hybrid (LZ4+JPEG)"
        };

        if writer
            .send(&Message::SessionAccepted {
                monitors: monitors.clone(),
                active_monitor: active_mon_idx,
                allow_control,
                allow_clipboard: cfg_snapshot.default_allow_clipboard,
                allow_files: cfg_snapshot.default_allow_files,
                host_name: cfg_snapshot.device_name.clone(),
                codec_name: init_codec_label.into(),
                elevated_warning,
            })
            .await
            .is_err()
        {
            return;
        }

        let disconnect = Arc::new(AtomicBool::new(false));
        let perms = Arc::new(RwLock::new(SessionPermissions {
            allow_control,
            allow_clipboard: cfg_snapshot.default_allow_clipboard,
            allow_files: cfg_snapshot.default_allow_files,
        }));
        let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);
        let frame_queue: Arc<Mutex<VecDeque<Message>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(24)));
        let latest_cursor: Arc<Mutex<Option<Message>>> = Arc::new(Mutex::new(None));
        let frame_notify = Arc::new(Notify::new());
        let curtain_slot: Arc<Mutex<Option<PrivacyCurtain>>> = Arc::new(Mutex::new(None));

        {
            let mut active = self.active_session.lock().await;
            *active = Some(ActiveSessionControl {
                disconnect: disconnect.clone(),
                perms: perms.clone(),
                tx_update_perms: out_tx.clone(),
                curtain: curtain_slot.clone(),
                dto: ActiveHostSessionDto {
                    client_name: client.client_name.clone(),
                    remote_addr: format!("{peer} ({via})"),
                    allow_control,
                    allow_clipboard: cfg_snapshot.default_allow_clipboard,
                    allow_files: cfg_snapshot.default_allow_files,
                    started_at_ms: now_ms(),
                    backend: "DXGI".into(),
                    privacy_curtain: false,
                },
            });
        }
        self.emit_status().await;

        let force_gdi = cfg_snapshot.capture_mode == "gdi";
        let adaptive_q = cfg_snapshot.adaptive_quality;
        let show_cursor = cfg_snapshot.show_remote_cursor;
        let init_fps = if cfg_snapshot.default_fps == 0 {
            0
        } else {
            cfg_snapshot.default_fps.clamp(15, 240)
        };
        let init_cap = cfg_snapshot.resolution_cap;
        let init_preset = QualityPreset::parse_str(&cfg_snapshot.default_preset);
        let low_ram_on = cfg_snapshot.low_ram_mode;

        // Shared capture control state
        let mon_state = Arc::new(RwLock::new((active_mon_idx, monitors.clone())));
        let quality_state = Arc::new(RwLock::new((init_preset, init_fps, init_cap)));
        let force_keyframe = Arc::new(AtomicBool::new(true));
        let h264_disabled = Arc::new(AtomicBool::new(!try_h264));
        let in_flight = Arc::new(AtomicU32::new(0));
        let last_ack_time = Arc::new(Mutex::new(Instant::now()));
        let frame_sent_at: Arc<Mutex<VecDeque<(u32, Instant)>>> =
            Arc::new(Mutex::new(VecDeque::with_capacity(16)));
        let rtt_us = Arc::new(AtomicU32::new(8_000));

        // Spawn dedicated OS capture + encode thread (keeps DXGI COM & MF GPU MFT thread-local!)
        let cap_stop = disconnect.clone();
        let cap_mon = mon_state.clone();
        let cap_q = quality_state.clone();
        let cap_kf = force_keyframe.clone();
        let cap_h264_disabled = h264_disabled.clone();
        let cap_inflight = in_flight.clone();
        let cap_rtt_us = rtt_us.clone();
        let cap_queue = frame_queue.clone();
        let cap_cursor = latest_cursor.clone();
        let cap_notify = frame_notify.clone();
        let cap_out_tx = out_tx.clone();
        let cap_last_ack = last_ack_time.clone();
        let cap_self = self.clone();

        std::thread::Builder::new()
            .name("lydesk-capture".into())
            .spawn(move || {
                // Lock Windows timer resolution to 1 ms & boost capture thread priority for flat high FPS
                let _timer_guard = HighResTimerGuard::acquire();
                boost_capture_thread_priority();
                let initial_mon = monitors[0].clone();
                let mut capturer = ScreenCapturer::new_with_mode(initial_mon.clone(), force_gdi);
                let mut active_idx = initial_mon.index;
                let mut encoder = FrameEncoder::new(init_preset);
                encoder.set_quality(init_preset, init_cap);
                encoder.set_adaptive(adaptive_q);
                let init_budget_us = if init_fps == 0 {
                    4_166
                } else {
                    1_000_000 / init_fps as u32
                };
                encoder.set_target_budget_us(init_budget_us);

                // Initialize Windows Hardware GPU H.264 MFT sharing DXGI's D3D11 device for ZERO-COPY GPU->GPU encode!
                let mut h264_enc: Option<crate::h264::MfH264Encoder> = None;
                let mut active_codec_label = init_codec_label.to_string();
                if !cap_h264_disabled.load(Ordering::Acquire) {
                    let shared_d3d = capturer.shared_d3d11();
                    match crate::h264::MfH264Encoder::new_with_d3d11(
                        shared_d3d,
                        initial_mon.width,
                        initial_mon.height,
                        init_preset,
                        init_fps,
                        init_cap,
                    ) {
                        Ok(enc) => {
                            let label = if enc.supports_zero_copy_gpu() {
                                format!("{} · Zero-Copy", enc.backend_name())
                            } else {
                                enc.backend_name().to_string()
                            };
                            if label != active_codec_label {
                                active_codec_label = label.clone();
                                let _ = cap_out_tx.try_send(Message::CodecChanged {
                                    codec_name: label,
                                });
                            }
                            h264_enc = Some(enc);
                        }
                        Err(e) => {
                            warn!("H.264 GPU encoder unavailable ({e}); falling back to LYD1 Hybrid");
                            cap_h264_disabled.store(true, Ordering::SeqCst);
                            active_codec_label = "LYD1 Hybrid (LZ4+JPEG)".to_string();
                            let _ = cap_out_tx.try_send(Message::CodecChanged {
                                codec_name: active_codec_label.clone(),
                            });
                        }
                    }
                }

                let mut last_q = (init_preset, init_fps, init_cap);
                let mut last_backend = "";
                let mut last_cursor_emit = Instant::now() - Duration::from_secs(1);

                while !cap_stop.load(Ordering::Relaxed) {
                    let frame_start = Instant::now();
                    let backend = capturer.active_backend();
                    if backend != last_backend {
                        last_backend = backend;
                        let st = cap_self.clone();
                        let b = backend.to_string();
                        tauri::async_runtime::spawn(async move {
                            let mut guard = st.active_session.lock().await;
                            if let Some(s) = guard.as_mut() {
                                s.dto.backend = b;
                            }
                            drop(guard);
                            st.emit_status().await;
                        });
                    }

                    // Honor runtime fallback if viewer reported WebCodecs H.264 failure
                    if h264_enc.is_some() && cap_h264_disabled.load(Ordering::Acquire) {
                        if let Some(mut old) = h264_enc.take() {
                            old.release_buffers();
                        }
                        encoder.force_reset();
                        cap_kf.store(true, Ordering::SeqCst);
                        active_codec_label = "LYD1 Hybrid (LZ4+JPEG)".to_string();
                        let _ = cap_out_tx.try_send(Message::CodecChanged {
                            codec_name: active_codec_label.clone(),
                        });
                    }

                    // Apply monitor switch if requested
                    let (req_idx, req_list) = cap_mon.blocking_read().clone();
                    if req_idx != active_idx {
                        if let Some(m) = req_list.iter().find(|m| m.index == req_idx) {
                            capturer.set_monitor(m.clone());
                            encoder.force_reset();
                            if let Some(ref mut h) = h264_enc {
                                h.set_shared_d3d11(capturer.shared_d3d11());
                                h.force_reset();
                            }
                            active_idx = req_idx;
                            cap_kf.store(true, Ordering::SeqCst);
                        }
                    }

                    // Apply quality/fps updates
                    let cur_q = *cap_q.blocking_read();
                    if cur_q != last_q {
                        encoder.set_quality(cur_q.0, cur_q.2);
                        let budget_us = if cur_q.1 == 0 {
                            4_166
                        } else {
                            1_000_000 / cur_q.1 as u32
                        };
                        encoder.set_target_budget_us(budget_us);
                        if let Some(ref mut h) = h264_enc {
                            h.set_quality(cur_q.0, cur_q.1, cur_q.2);
                        }
                        last_q = cur_q;
                        cap_kf.store(true, Ordering::SeqCst);
                    }

                    let raw_fps = cur_q.1;
                    let uncapped = raw_fps == 0;
                    let target_fps = if uncapped {
                        0u64
                    } else {
                        raw_fps.clamp(15, 240) as u64
                    };
                    let eff_fps = if uncapped { 240.0f32 } else { target_fps as f32 };
                    let frame_interval = if uncapped {
                        Duration::from_micros(4_166)
                    } else {
                        Duration::from_micros(1_000_000 / target_fps)
                    };
                    let cursor_interval = Duration::from_micros(
                        (1_000_000.0 / eff_fps).round().clamp(4_000.0, 16_000.0) as u64,
                    );

                    // Coalesced cursor capture (scales with target FPS up to 240 Hz; shape changes go reliably
                    // via control queue, position-only moves overwrite 1-slot latest_cursor so video never starves!)
                    if show_cursor && last_cursor_emit.elapsed() >= cursor_interval {
                        if let Some(cursor) = capturer.capture_cursor() {
                            last_cursor_emit = Instant::now();
                            let has_shape = cursor.shape.is_some();
                            let msg = Message::CursorUpdate {
                                x_norm: cursor.x_norm,
                                y_norm: cursor.y_norm,
                                visible: cursor.visible,
                                shape_id: cursor.shape_id,
                                shape: cursor.shape,
                            };
                            if has_shape {
                                let _ = cap_out_tx.try_send(msg);
                            } else {
                                *cap_cursor.blocking_lock() = Some(msg);
                                cap_notify.notify_one();
                            }
                        }
                    }

                    // RTT-adaptive BDP credit window (4..=32 unacked frames):
                    // Unrestricted buffers saturate cross-country high-RTT and 144/240 Hz links smoothly.
                    let rtt_secs =
                        (cap_rtt_us.load(Ordering::Relaxed).max(2_000) as f32) / 1_000_000.0;
                    let max_inflight = ((eff_fps * rtt_secs * 1.8).ceil() as u32).clamp(4, 32);
                    let inflight_now = cap_inflight.load(Ordering::Acquire);
                    if inflight_now >= max_inflight {
                        let stalled = cap_last_ack
                            .blocking_lock()
                            .elapsed()
                            > Duration::from_millis(500);
                        if !stalled {
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        cap_inflight.store(0, Ordering::Release);
                        cap_kf.store(true, Ordering::SeqCst);
                    }

                    let wait_ms = if capturer.active_backend() == "DXGI" {
                        if uncapped {
                            1
                        } else {
                            (frame_interval.as_millis() as u32).clamp(1, 6)
                        }
                    } else {
                        0
                    };
                    let force = cap_kf.swap(false, Ordering::SeqCst);

                    // Fast zero-copy GPU-to-GPU path when DXGI + shared D3D11 H.264 GPU MFT are active!
                    let mut encoded_opt: Option<lydesk_core::EncodedFrame> = None;
                    let mut handled_gpu = false;

                    if let Some(ref mut h264) = h264_enc {
                        h264.set_shared_d3d11(capturer.shared_d3d11());
                        if h264.supports_zero_copy_gpu() {
                            match capturer.capture_dxgi_gpu_frame(wait_ms, force) {
                                DxgiGpuFrame::Texture {
                                    tex,
                                    width,
                                    height,
                                    capture_us,
                                } => {
                                    handled_gpu = true;
                                    match h264.encode_d3d11_texture(
                                        &tex,
                                        width,
                                        height,
                                        force,
                                        capture_us,
                                    ) {
                                        Ok(opt) => {
                                            let label = format!("{} · Zero-Copy", h264.backend_name());
                                            if label != active_codec_label {
                                                active_codec_label = label.clone();
                                                let _ = cap_out_tx.try_send(Message::CodecChanged {
                                                    codec_name: label,
                                                });
                                            }
                                            encoded_opt = opt;
                                        }
                                        Err(e) => {
                                            warn!("Zero-copy GPU H.264 error ({e}); falling back to CPU/LYD1");
                                            handled_gpu = false;
                                        }
                                    }
                                }
                                DxgiGpuFrame::Unchanged => {
                                    handled_gpu = true;
                                    if force {
                                        cap_kf.store(true, Ordering::SeqCst);
                                    }
                                }
                                DxgiGpuFrame::FallbackToCpu => {
                                    handled_gpu = false;
                                }
                            }
                        }
                    }

                    if !handled_gpu {
                        match capturer.capture_frame_ex(wait_ms, force) {
                            Ok(Some(captured)) => {
                                encoded_opt = if let Some(ref mut h264) = h264_enc {
                                    match h264.encode_bgra(
                                        captured.bgra,
                                        captured.width,
                                        captured.height,
                                        captured.dirty_rects.as_deref(),
                                        force,
                                        captured.capture_us,
                                    ) {
                                        Ok(opt) => {
                                            if h264.backend_name() != active_codec_label {
                                                active_codec_label = h264.backend_name().to_string();
                                                let _ = cap_out_tx.try_send(Message::CodecChanged {
                                                    codec_name: active_codec_label.clone(),
                                                });
                                            }
                                            opt
                                        }
                                        Err(e) => {
                                            warn!("H.264 runtime encode error ({e}); switching seamlessly to LYD1 Hybrid");
                                            if let Some(mut old) = h264_enc.take() {
                                                old.release_buffers();
                                            }
                                            cap_h264_disabled.store(true, Ordering::SeqCst);
                                            encoder.force_reset();
                                            active_codec_label = "LYD1 Hybrid (LZ4+JPEG)".to_string();
                                            let _ = cap_out_tx.try_send(Message::CodecChanged {
                                                codec_name: active_codec_label.clone(),
                                            });
                                            encoder
                                                .encode_bgra(
                                                    captured.bgra,
                                                    captured.width,
                                                    captured.height,
                                                    None,
                                                    true,
                                                    captured.capture_us,
                                                )
                                                .ok()
                                                .flatten()
                                        }
                                    }
                                } else {
                                    encoder
                                        .encode_bgra(
                                            captured.bgra,
                                            captured.width,
                                            captured.height,
                                            captured.dirty_rects.as_deref(),
                                            force,
                                            captured.capture_us,
                                        )
                                        .ok()
                                        .flatten()
                                };
                            }
                            Ok(None) => {
                                if force {
                                    cap_kf.store(true, Ordering::SeqCst);
                                }
                            }
                            Err(e) => {
                                warn!("Capture error: {e}");
                                std::thread::sleep(Duration::from_millis(60));
                            }
                        }
                    }

                    if let Some(encoded) = encoded_opt {
                        // Ordered FIFO delta queue (never silently overwrites a delta tile or P-frame!):
                        // - Full/IDR keyframe safely clears older queued frames for instant catch-up.
                        // - Rare overflow past 24 drops queue and immediately forces a healing keyframe.
                        const MAX_FRAME_QUEUE: usize = 24;
                        let is_key = encoded.is_keyframe;
                        {
                            let mut q = cap_queue.blocking_lock();
                            if is_key {
                                let dropped = q.len() as u32;
                                q.clear();
                                if dropped > 0 {
                                    let _ = cap_inflight.try_update(
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                        |v| Some(v.saturating_sub(dropped)),
                                    );
                                }
                                q.push_back(Message::VideoFrame(encoded));
                                cap_inflight.fetch_add(1, Ordering::AcqRel);
                            } else if q.len() >= MAX_FRAME_QUEUE {
                                q.clear();
                                cap_inflight.store(0, Ordering::Release);
                                cap_kf.store(true, Ordering::SeqCst);
                            } else {
                                q.push_back(Message::VideoFrame(encoded));
                                cap_inflight.fetch_add(1, Ordering::AcqRel);
                            }
                        }
                        cap_notify.notify_one();
                    }

                    if uncapped {
                        if capturer.active_backend() != "DXGI" {
                            std::thread::sleep(Duration::from_millis(1));
                        }
                    } else {
                        let spent = frame_start.elapsed();
                        if frame_interval > spent {
                            std::thread::sleep(frame_interval - spent);
                        }
                    }
                }
                if let Some(mut h) = h264_enc {
                    h.release_buffers();
                }
                encoder.release_buffers();
                drop(capturer);
            })
            .ok();

        // Fair writer task: alternates control, ordered video frame queue, and coalesced cursor
        // so mouse movement never starves video AND delta frames are never silently lost!
        let wr_stop = disconnect.clone();
        let wr_queue = frame_queue.clone();
        let wr_cursor = latest_cursor.clone();
        let wr_notify = frame_notify.clone();
        let wr_sent_at = frame_sent_at.clone();
        let writer_task = tokio::spawn(async move {
            loop {
                if wr_stop.load(Ordering::Relaxed) {
                    break;
                }
                let mut sent_any = false;

                // 1) Drain ALL high-priority control messages first (Pong, cursor shapes, permissions)
                //    so ping replies NEVER wait behind a video keyframe!
                let mut ctrl_count = 0usize;
                while ctrl_count < 16 {
                    let Ok(msg) = out_rx.try_recv() else { break };
                    let is_disc = matches!(msg, Message::Disconnect { .. });
                    if writer.send(&msg).await.is_err() || is_disc {
                        wr_stop.store(true, Ordering::SeqCst);
                        return;
                    }
                    sent_any = true;
                    ctrl_count += 1;
                }

                // 2) Latest coalesced cursor position (tiny ~16 B packet — always feels 0 ms instant!)
                let pending_cur = wr_cursor.lock().await.take();
                if let Some(cur_msg) = pending_cur {
                    if writer.send(&cur_msg).await.is_err() {
                        wr_stop.store(true, Ordering::SeqCst);
                        break;
                    }
                    sent_any = true;
                }

                // 3) Next ordered video frame (FIFO — preserves every delta tile / P-frame!)
                let pending_frame = wr_queue.lock().await.pop_front();
                if let Some(frame_msg) = pending_frame {
                    if let Message::VideoFrame(ref vf) = frame_msg {
                        let mut q = wr_sent_at.lock().await;
                        if q.len() >= 32 {
                            q.pop_front();
                        }
                        q.push_back((vf.frame_id, Instant::now()));
                    }
                    if writer.send(&frame_msg).await.is_err() {
                        wr_stop.store(true, Ordering::SeqCst);
                        break;
                    }
                    sent_any = true;
                }

                if sent_any {
                    continue;
                }

                tokio::select! {
                    biased;
                    maybe_ctrl = out_rx.recv() => {
                        match maybe_ctrl {
                            Some(msg) => {
                                let is_disc = matches!(msg, Message::Disconnect { .. });
                                if writer.send(&msg).await.is_err() || is_disc {
                                    wr_stop.store(true, Ordering::SeqCst);
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    _ = wr_notify.notified() => {}
                }
            }
        });

        // Clipboard watcher (host -> viewer)
        let clip_stop = disconnect.clone();
        let clip_perms = perms.clone();
        let clip_tx = out_tx.clone();
        let last_clip_hash = Arc::new(Mutex::new(
            clipboard::read_text().map(|t| clipboard::hash_text(&t)),
        ));
        let clip_hash_watcher = last_clip_hash.clone();
        let clip_task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(550));
            loop {
                tick.tick().await;
                if clip_stop.load(Ordering::Relaxed) {
                    break;
                }
                if !clip_perms.read().await.allow_clipboard {
                    continue;
                }
                let txt = tokio::task::spawn_blocking(clipboard::read_text)
                    .await
                    .ok()
                    .flatten();
                if let Some(t) = txt {
                    if !t.is_empty() && t.len() <= lydesk_core::protocol::MAX_CLIPBOARD_BYTES {
                        let h = clipboard::hash_text(&t);
                        let mut guard = clip_hash_watcher.lock().await;
                        if guard.as_ref() != Some(&h) {
                            *guard = Some(h);
                            let _ = clip_tx.try_send(Message::ClipboardText { text: t });
                        }
                    }
                }
            }
        });

        // Incoming message loop (input, ACKs, monitor switch, quality, clipboard, file xfer)
        let mut injector = InputInjector::new();
        let mut incoming_files: HashMap<u64, (PathBuf, File, u64, u64, [u8; 32], Sha256)> =
            HashMap::new();
        let mut elevated_notified = false;

        // Dedicated reader task so timeout/disconnect checks never cancel `reader.recv()` mid-packet
        let (in_tx, mut in_rx) = mpsc::channel::<Result<Message, String>>(64);
        let rd_stop = disconnect.clone();
        let reader_task = tokio::spawn(async move {
            loop {
                if rd_stop.load(Ordering::Relaxed) {
                    break;
                }
                match reader.recv().await {
                    Ok(m) => {
                        if in_tx.send(Ok(m)).await.is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = in_tx.send(Err(e.to_string())).await;
                        break;
                    }
                }
            }
        });

        loop {
            if disconnect.load(Ordering::Relaxed) {
                break;
            }
            let recv_res = tokio::time::timeout(Duration::from_secs(15), in_rx.recv()).await;
            let msg = match recv_res {
                Ok(Some(Ok(m))) => m,
                Ok(Some(Err(_))) | Ok(None) => break,
                Err(_) => continue,
            };

            match msg {
                Message::FrameAck { frame_id, .. } => {
                    let _ = in_flight.try_update(Ordering::AcqRel, Ordering::Acquire, |v| {
                        v.checked_sub(1)
                    });
                    *last_ack_time.lock().await = Instant::now();
                    let sample_us = {
                        let mut q = frame_sent_at.lock().await;
                        let mut found = None;
                        while let Some((fid, ts)) = q.front().copied() {
                            if fid < frame_id {
                                q.pop_front();
                            } else if fid == frame_id {
                                q.pop_front();
                                found = Some(ts.elapsed().as_micros().min(2_000_000) as u32);
                                break;
                            } else {
                                break;
                            }
                        }
                        found
                    };
                    if let Some(s_us) = sample_us {
                        let prev_rtt = rtt_us.load(Ordering::Relaxed);
                        let ewma = if prev_rtt == 0 {
                            s_us
                        } else {
                            ((prev_rtt as u64 * 3 + s_us as u64) / 4) as u32
                        };
                        rtt_us.store(ewma.clamp(1_000, 1_000_000), Ordering::Relaxed);
                    }
                }
                Message::RequestKeyframe => {
                    force_keyframe.store(true, Ordering::SeqCst);
                }
                Message::DisableH264 => {
                    warn!("Viewer requested fallback from H.264 to LYD1 Hybrid");
                    h264_disabled.store(true, Ordering::SeqCst);
                    force_keyframe.store(true, Ordering::SeqCst);
                }
                Message::SelectMonitor { index } => {
                    let mut guard = mon_state.write().await;
                    let fresh = enumerate_monitors();
                    if fresh.iter().any(|m| m.index == index) {
                        *guard = (index, fresh);
                        force_keyframe.store(true, Ordering::SeqCst);
                    }
                }
                Message::SetQuality {
                    preset,
                    target_fps,
                    max_width,
                } => {
                    let clamped_fps = if target_fps == 0 {
                        0
                    } else {
                        target_fps.clamp(15, 240)
                    };
                    *quality_state.write().await = (preset, clamped_fps, max_width);
                }
                Message::Input(ev) => {
                    if !perms.read().await.allow_control {
                        continue;
                    }
                    let (idx, list) = mon_state.read().await.clone();
                    if let Some(m) = list.iter().find(|m| m.index == idx) {
                        if let Err(err) = injector.apply(ev, m) {
                            if !elevated_notified {
                                elevated_notified = true;
                                let _ = out_tx.try_send(Message::Notice { text: err });
                            }
                        }
                    }
                }
                Message::ClipboardText { text } => {
                    if !perms.read().await.allow_clipboard {
                        continue;
                    }
                    let h = clipboard::hash_text(&text);
                    *last_clip_hash.lock().await = Some(h);
                    let _ = tokio::task::spawn_blocking(move || clipboard::write_text(&text)).await;
                }
                Message::FileOffer {
                    id,
                    name,
                    size,
                    sha256,
                } => {
                    if !perms.read().await.allow_files || size > MAX_RECEIVED_FILE_BYTES {
                        let _ = out_tx
                            .send(Message::FileAck {
                                id,
                                accepted: false,
                                saved_path: None,
                                error: Some(if size > MAX_RECEIVED_FILE_BYTES {
                                    "File exceeds 500 MB limit".into()
                                } else {
                                    "File transfer disabled by host".into()
                                }),
                            })
                            .await;
                        continue;
                    }
                    let safe = sanitize_filename(&name);
                    let path = unique_path(received_files_dir(), &safe);
                    match File::create(&path).await {
                        Ok(f) => {
                            incoming_files.insert(id, (path, f, size, 0, sha256, Sha256::new()));
                            let _ = out_tx
                                .send(Message::FileAck {
                                    id,
                                    accepted: true,
                                    saved_path: None,
                                    error: None,
                                })
                                .await;
                        }
                        Err(e) => {
                            let _ = out_tx
                                .send(Message::FileAck {
                                    id,
                                    accepted: false,
                                    saved_path: None,
                                    error: Some(format!("Could not create file: {e}")),
                                })
                                .await;
                        }
                    }
                }
                Message::FileChunk { id, offset, data } => {
                    let mut abort_err: Option<(PathBuf, String)> = None;
                    if let Some((path, f, max_size, received, _, hasher)) = incoming_files.get_mut(&id) {
                        if offset != *received {
                            abort_err = Some((
                                path.clone(),
                                "Transfer aborted: out-of-order file chunk".into(),
                            ));
                        } else {
                            let next_total = received.saturating_add(data.len() as u64);
                            if next_total > *max_size || next_total > MAX_RECEIVED_FILE_BYTES {
                                abort_err = Some((
                                    path.clone(),
                                    "Transfer aborted: exceeded declared file size".into(),
                                ));
                            } else if let Err(e) = f.write_all(&data).await {
                                abort_err = Some((
                                    path.clone(),
                                    format!("Transfer aborted: disk write failed ({e})"),
                                ));
                            } else {
                                *received = next_total;
                                hasher.update(&data);
                            }
                        }
                    }
                    if let Some((bad_path, err_msg)) = abort_err {
                        incoming_files.remove(&id);
                        let _ = tokio::fs::remove_file(&bad_path).await;
                        let _ = out_tx
                            .send(Message::FileAck {
                                id,
                                accepted: false,
                                saved_path: None,
                                error: Some(err_msg),
                            })
                            .await;
                    }
                }
                Message::FileComplete { id } => {
                    if let Some((path, mut f, _, _, expected, hasher)) = incoming_files.remove(&id) {
                        let _ = f.flush().await;
                        let actual: [u8; 32] = hasher.finalize().into();
                        if actual == expected {
                            let saved = path.to_string_lossy().to_string();
                            let _ = self.app.emit("file-received", saved.clone());
                            let _ = out_tx
                                .send(Message::FileAck {
                                    id,
                                    accepted: true,
                                    saved_path: Some(saved),
                                    error: None,
                                })
                                .await;
                        } else {
                            let _ = tokio::fs::remove_file(&path).await;
                            let _ = out_tx
                                .send(Message::FileAck {
                                    id,
                                    accepted: false,
                                    saved_path: None,
                                    error: Some("File integrity check failed (SHA-256 mismatch)".into()),
                                })
                                .await;
                        }
                    }
                }
                Message::SetPrivacyCurtain { enabled } => {
                    if !perms.read().await.allow_control {
                        let _ = out_tx.try_send(Message::PrivacyCurtainState {
                            active: false,
                            error: Some("Host screen hiding requires full control permission".into()),
                        });
                        continue;
                    }
                    let mut c = curtain_slot.lock().await;
                    let (active, err) = if enabled {
                        if c.is_some() {
                            (true, None)
                        } else {
                            match PrivacyCurtain::activate() {
                                Ok(cur) => {
                                    *c = Some(cur);
                                    (true, None)
                                }
                                Err(e) => (false, Some(e)),
                            }
                        }
                    } else {
                        *c = None;
                        (false, None)
                    };
                    drop(c);
                    {
                        let mut ag = self.active_session.lock().await;
                        if let Some(s) = ag.as_mut() {
                            s.dto.privacy_curtain = active;
                        }
                    }
                    let _ = out_tx.try_send(Message::PrivacyCurtainState { active, error: err });
                    self.emit_status().await;
                }
                Message::Ping { ts_us } => {
                    let _ = out_tx.try_send(Message::Pong { ts_us });
                }
                Message::Disconnect { .. } => {
                    break;
                }
                _ => {}
            }
        }

        // Cleanup: release all held keys/buttons, lift privacy curtain, remove partial files, & clear session!
        injector.release_all();
        *curtain_slot.lock().await = None;
        disconnect.store(true, Ordering::SeqCst);
        clip_task.abort();
        writer_task.abort();
        reader_task.abort();
        for (_, (path, f, ..)) in incoming_files.drain() {
            drop(f);
            let _ = tokio::fs::remove_file(&path).await;
        }
        {
            let mut active = self.active_session.lock().await;
            *active = None;
        }
        if low_ram_on {
            tokio::task::spawn_blocking(trim_tree_working_set);
        }
        self.emit_status().await;
        info!("Host session with {peer} ended");
    }
}

fn unique_path(dir: PathBuf, safe_name: &str) -> PathBuf {
    let candidate = dir.join(safe_name);
    if !candidate.exists() {
        return candidate;
    }
    let p = PathBuf::from(safe_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = p.extension().and_then(|s| s.to_str());
    for i in 1..10_000 {
        let name = match ext {
            Some(e) => format!("{stem} ({i}).{e}"),
            None => format!("{stem} ({i})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    dir.join(format!("{stem}-copy"))
}

#[cfg(windows)]
fn run_emergency_hotkey(host: Arc<HostRuntime>) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

    const HOTKEY_ID: i32 = 0x4C59; // 'LY'
    const VK_Q: u32 = 0x51;

    unsafe {
        if RegisterHotKey(
            HWND::default(),
            HOTKEY_ID,
            MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT,
            VK_Q,
        )
        .is_err()
        {
            return;
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
            if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID {
                let h = host.clone();
                tauri::async_runtime::spawn(async move {
                    h.disconnect_active().await;
                });
            }
        }
        let _ = UnregisterHotKey(HWND::default(), HOTKEY_ID);
    }
}
