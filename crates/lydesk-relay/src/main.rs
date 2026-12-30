use lydesk_core::code::{is_valid_code, normalize_code};
use lydesk_core::relay_proto::{
    read_ctrl, tune_tcp_socket, write_ctrl, RelayMessage, RelayStats,
};
use lydesk_core::DEFAULT_RELAY_PORT;
use rand::rngs::OsRng;
use rand::RngCore;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex, Semaphore};
use tracing::{info, warn};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const RELAY_COPY_BUF_BYTES: usize = 256 * 1024;
const HOST_TTL: Duration = Duration::from_secs(90);
const BRIDGE_TTL: Duration = Duration::from_secs(30);
const BRIDGE_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_PENDING_BRIDGES_PER_HOST: usize = 4;
const MAX_LOCAL_ADDRS: usize = 8;
const MAX_LOOKUPS_PER_MIN: usize = 20;
const MAX_REGISTERS_PER_MIN: usize = 12;

#[derive(Clone)]
struct RelayConfig {
    bind: String,
    health_bind: Option<String>,
    auth_key: Option<String>,
    max_conns: usize,
    max_hosts: usize,
    max_hosts_per_ip: usize,
}

struct HostEntry {
    token: String,
    name: String,
    owner_ip: IpAddr,
    public_addr: String,
    local_addrs: Vec<String>,
    last_seen: Instant,
    bridge_tx: mpsc::Sender<RelayMessage>,
}

enum PendingSide {
    Host(TcpStream),
    Viewer(TcpStream),
}

struct PendingBridge {
    host_code: String,
    host_token: String,
    first_side: Option<PendingSide>,
    created: Instant,
}

#[derive(Default)]
struct SlidingWindow {
    hits: Vec<Instant>,
}

impl SlidingWindow {
    fn allow(&mut self, max_per_min: usize) -> bool {
        let now = Instant::now();
        self.hits
            .retain(|t| now.duration_since(*t) < Duration::from_secs(60));
        if self.hits.len() >= max_per_min {
            return false;
        }
        self.hits.push(now);
        true
    }
}

#[derive(Default)]
struct State {
    hosts: HashMap<String, HostEntry>,
    bridges: HashMap<String, PendingBridge>,
    lookup_limits: HashMap<IpAddr, SlidingWindow>,
    register_limits: HashMap<IpAddr, SlidingWindow>,
}

struct RelayMetrics {
    started_at: Instant,
    active_bridges: AtomicU64,
    total_sessions: AtomicU64,
    total_bytes_relayed: AtomicU64,
    rejected_rate_limited: AtomicU64,
    rejected_auth: AtomicU64,
}

impl RelayMetrics {
    fn new() -> Self {
        Self {
            started_at: Instant::now(),
            active_bridges: AtomicU64::new(0),
            total_sessions: AtomicU64::new(0),
            total_bytes_relayed: AtomicU64::new(0),
            rejected_rate_limited: AtomicU64::new(0),
            rejected_auth: AtomicU64::new(0),
        }
    }
}

struct RelayApp {
    cfg: RelayConfig,
    state: Mutex<State>,
    metrics: RelayMetrics,
}

impl RelayApp {
    fn new(cfg: RelayConfig) -> Arc<Self> {
        Arc::new(Self {
            cfg,
            state: Mutex::new(State::default()),
            metrics: RelayMetrics::new(),
        })
    }

    fn check_auth(&self, provided: Option<&str>) -> bool {
        let Some(ref expected) = self.cfg.auth_key else {
            return true;
        };
        let Some(given) = provided else {
            return false;
        };
        given.as_bytes().ct_eq(expected.as_bytes()).unwrap_u8() == 1
    }

    async fn snapshot_stats(&self) -> RelayStats {
        let st = self.state.lock().await;
        RelayStats {
            version: VERSION.to_string(),
            uptime_secs: self.metrics.started_at.elapsed().as_secs(),
            online_hosts: st.hosts.len(),
            pending_bridges: st.bridges.len(),
            active_bridges: self.metrics.active_bridges.load(Ordering::Relaxed),
            total_sessions: self.metrics.total_sessions.load(Ordering::Relaxed),
            total_bytes_relayed: self.metrics.total_bytes_relayed.load(Ordering::Relaxed),
            rejected_rate_limited: self.metrics.rejected_rate_limited.load(Ordering::Relaxed),
            rejected_auth: self.metrics.rejected_auth.load(Ordering::Relaxed),
        }
    }
}

fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    OsRng.fill_bytes(&mut b);
    let mut s = String::with_capacity(bytes * 2);
    for byte in b {
        use std::fmt::Write;
        let _ = write!(&mut s, "{:02x}", byte);
    }
    s
}

fn parse_config() -> Result<RelayConfig, String> {
    let mut bind = std::env::var("LYDESK_RELAY_BIND")
        .unwrap_or_else(|_| format!("0.0.0.0:{DEFAULT_RELAY_PORT}"));
    let mut health_bind = std::env::var("LYDESK_RELAY_HEALTH_BIND")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut auth_key = std::env::var("LYDESK_RELAY_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let mut max_conns = std::env::var("LYDESK_RELAY_MAX_CONNS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4096usize);
    let mut max_hosts = std::env::var("LYDESK_RELAY_MAX_HOSTS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(25_000usize);
    let mut max_hosts_per_ip = std::env::var("LYDESK_RELAY_MAX_PER_IP")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(8usize);

    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                println!(
                    "lydesk-relay v{VERSION} — LyDesk rendezvous & encrypted byte-relay server\n\n\
                     OPTIONS:\n\
                       --bind <addr:port>         Relay TCP bind address (default 0.0.0.0:{DEFAULT_RELAY_PORT})\n\
                       --health-bind <addr:port>  Optional HTTP /healthz & /stats bind address\n\
                       --auth-key <secret>        Optional shared access key required for hosts/viewers\n\
                       --max-conns <n>            Max concurrent connections (default 1024)\n\
                       --max-hosts <n>            Max registered online hosts (default 10000)\n\
                       --max-per-ip <n>           Max hosts registered per IP (default 8)\n\
                       --version, -v              Print version and exit\n\n\
                     ENV VARS:\n\
                       LYDESK_RELAY_BIND, LYDESK_RELAY_HEALTH_BIND, LYDESK_RELAY_KEY,\n\
                       LYDESK_RELAY_MAX_CONNS, LYDESK_RELAY_MAX_HOSTS, LYDESK_RELAY_MAX_PER_IP"
                );
                std::process::exit(0);
            }
            "--version" | "-v" => {
                println!("lydesk-relay v{VERSION}");
                std::process::exit(0);
            }
            "--bind" if i + 1 < args.len() => {
                bind = args[i + 1].clone();
                i += 1;
            }
            "--health-bind" if i + 1 < args.len() => {
                health_bind = Some(args[i + 1].clone());
                i += 1;
            }
            "--auth-key" if i + 1 < args.len() => {
                auth_key = Some(args[i + 1].clone());
                i += 1;
            }
            "--max-conns" if i + 1 < args.len() => {
                max_conns = args[i + 1]
                    .parse()
                    .map_err(|_| "invalid --max-conns value")?;
                i += 1;
            }
            "--max-hosts" if i + 1 < args.len() => {
                max_hosts = args[i + 1]
                    .parse()
                    .map_err(|_| "invalid --max-hosts value")?;
                i += 1;
            }
            "--max-per-ip" if i + 1 < args.len() => {
                max_hosts_per_ip = args[i + 1]
                    .parse()
                    .map_err(|_| "invalid --max-per-ip value")?;
                i += 1;
            }
            other => return Err(format!("unknown argument: {other} (try --help)")),
        }
        i += 1;
    }

    Ok(RelayConfig {
        bind,
        health_bind,
        auth_key,
        max_conns: max_conns.max(16),
        max_hosts: max_hosts.max(16),
        max_hosts_per_ip: max_hosts_per_ip.max(1),
    })
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let cfg = parse_config()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let listener = TcpListener::bind(&cfg.bind).await?;
    let auth_label = if cfg.auth_key.is_some() {
        "key-protected"
    } else {
        "open"
    };
    info!(
        "lydesk-relay v{VERSION} listening on {} (mode={auth_label}, max_conns={}, max_hosts={})",
        cfg.bind, cfg.max_conns, cfg.max_hosts
    );

    let app = RelayApp::new(cfg.clone());
    let conn_limit = Arc::new(Semaphore::new(cfg.max_conns));

    // Optional HTTP /healthz + /stats endpoint for Docker/Fly/Railway/Kubernetes
    if let Some(health_addr) = cfg.health_bind.clone() {
        let health_app = app.clone();
        match TcpListener::bind(&health_addr).await {
            Ok(hl) => {
                info!("health/stats HTTP endpoint listening on http://{health_addr}");
                tokio::spawn(async move {
                    run_health_server(hl, health_app).await;
                });
            }
            Err(e) => {
                warn!("failed to bind health endpoint {health_addr}: {e}");
            }
        }
    }

    // Background reaper for expired hosts, abandoned bridges, and stale rate-limit windows
    let reaper_app = app.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        let mut log_cycles = 0u32;
        loop {
            tick.tick().await;
            let now = Instant::now();
            let (hosts_n, bridges_n) = {
                let mut st = reaper_app.state.lock().await;
                st.hosts
                    .retain(|_, h| now.duration_since(h.last_seen) < HOST_TTL);
                st.bridges
                    .retain(|_, b| now.duration_since(b.created) < BRIDGE_TTL);
                st.lookup_limits.retain(|_, w| {
                    w.hits
                        .retain(|t| now.duration_since(*t) < Duration::from_secs(60));
                    !w.hits.is_empty()
                });
                st.register_limits.retain(|_, w| {
                    w.hits
                        .retain(|t| now.duration_since(*t) < Duration::from_secs(60));
                    !w.hits.is_empty()
                });
                (st.hosts.len(), st.bridges.len())
            };

            log_cycles += 1;
            if log_cycles >= 20 && (hosts_n > 0 || bridges_n > 0) {
                log_cycles = 0;
                let mb = reaper_app
                    .metrics
                    .total_bytes_relayed
                    .load(Ordering::Relaxed) as f64
                    / (1024.0 * 1024.0);
                info!(
                    "relay stats: hosts={hosts_n} pending={bridges_n} active={} sessions={} relayed={mb:.1}MB",
                    reaper_app.metrics.active_bridges.load(Ordering::Relaxed),
                    reaper_app.metrics.total_sessions.load(Ordering::Relaxed)
                );
            }
        }
    });

    // Main accept loop with graceful Ctrl+C shutdown
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                let s = app.snapshot_stats().await;
                info!(
                    "shutting down gracefully: uptime={}s sessions={} relayed={:.2}MB rate_limited={} auth_rejected={}",
                    s.uptime_secs,
                    s.total_sessions,
                    s.total_bytes_relayed as f64 / (1024.0 * 1024.0),
                    s.rejected_rate_limited,
                    s.rejected_auth
                );
                break;
            }
            accepted = listener.accept() => {
                let (stream, peer) = match accepted {
                    Ok(v) => v,
                    Err(e) => {
                        warn!("accept error: {e}");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let Ok(permit) = conn_limit.clone().try_acquire_owned() else {
                    warn!("max_conns reached, dropping {peer}");
                    drop(stream);
                    continue;
                };
                tune_tcp_socket(&stream);
                let conn_app = app.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Err(err) = handle_connection(stream, peer, conn_app).await {
                        warn!("relay conn {peer} ended: {err}");
                    }
                });
            }
        }
    }

    Ok(())
}

async fn run_health_server(listener: TcpListener, app: Arc<RelayApp>) {
    loop {
        let Ok((mut sock, _)) = listener.accept().await else {
            break;
        };
        let a = app.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf)).await
            else {
                return;
            };
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");

            let (status, ctype, body) = match path {
                "/healthz" | "/health" | "/" => {
                    ("200 OK", "text/plain; charset=utf-8", "ok\n".to_string())
                }
                "/stats" => {
                    let stats = a.snapshot_stats().await;
                    let json = serde_json::to_string_pretty(&stats).unwrap_or_else(|_| "{}".into());
                    ("200 OK", "application/json", json)
                }
                _ => (
                    "404 Not Found",
                    "text/plain; charset=utf-8",
                    "not found\n".to_string(),
                ),
            };
            let resp = format!(
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = sock.write_all(resp.as_bytes()).await;
            let _ = sock.flush().await;
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    app: Arc<RelayApp>,
) -> std::io::Result<()> {
    let first = tokio::time::timeout(Duration::from_secs(10), read_ctrl(&mut stream))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "initial frame timeout"))??;

    match first {
        RelayMessage::Ping => {
            write_ctrl(&mut stream, &RelayMessage::Pong).await?;
            Ok(())
        }
        RelayMessage::StatsRequest => {
            let stats = app.snapshot_stats().await;
            write_ctrl(&mut stream, &RelayMessage::StatsResponse(stats)).await?;
            Ok(())
        }
        RelayMessage::HostUnregister { code, token } => {
            let norm = normalize_code(&code);
            let mut st = app.state.lock().await;
            if st
                .hosts
                .get(&norm)
                .map(|e| e.token.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1)
                .unwrap_or(false)
            {
                st.hosts.remove(&norm);
                info!("host unregistered explicitly code={norm}");
            }
            Ok(())
        }
        RelayMessage::HostRegister {
            code,
            token,
            name,
            host_port,
            local_addrs,
            access_key,
        } => {
            let pub_addr = format!("{}:{}", peer.ip(), host_port);
            if !app.check_auth(access_key.as_deref()) {
                app.metrics.rejected_auth.fetch_add(1, Ordering::Relaxed);
                write_ctrl(
                    &mut stream,
                    &RelayMessage::HostRegisterAck {
                        ok: false,
                        public_addr: pub_addr,
                        error: Some("Invalid or missing relay access key".into()),
                        code_collision: false,
                    },
                )
                .await?;
                return Ok(());
            }

            let norm = normalize_code(&code);
            if !is_valid_code(&norm) || token.len() < 8 || token.len() > 128 {
                write_ctrl(
                    &mut stream,
                    &RelayMessage::HostRegisterAck {
                        ok: false,
                        public_addr: pub_addr,
                        error: Some("Invalid code or token".into()),
                        code_collision: false,
                    },
                )
                .await?;
                return Ok(());
            }

            let safe_name: String = name.trim().chars().take(64).collect();
            let safe_locals: Vec<String> = local_addrs
                .into_iter()
                .filter(|s| s.len() <= 64 && !s.is_empty())
                .take(MAX_LOCAL_ADDRS)
                .collect();

            let (tx, mut rx) = mpsc::channel::<RelayMessage>(32);

            {
                let mut st = app.state.lock().await;
                if !st
                    .register_limits
                    .entry(peer.ip())
                    .or_default()
                    .allow(MAX_REGISTERS_PER_MIN)
                {
                    app.metrics
                        .rejected_rate_limited
                        .fetch_add(1, Ordering::Relaxed);
                    drop(st);
                    write_ctrl(
                        &mut stream,
                        &RelayMessage::HostRegisterAck {
                            ok: false,
                            public_addr: pub_addr,
                            error: Some("Too many registration attempts; slow down".into()),
                            code_collision: false,
                        },
                    )
                    .await?;
                    return Ok(());
                }

                if let Some(existing) = st.hosts.get(&norm) {
                    let same_token =
                        existing.token.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1;
                    let alive = existing.last_seen.elapsed() < Duration::from_secs(60);
                    if alive && !same_token {
                        drop(st);
                        write_ctrl(
                            &mut stream,
                            &RelayMessage::HostRegisterAck {
                                ok: false,
                                public_addr: pub_addr,
                                error: Some("Code already in use; rotate code and retry".into()),
                                code_collision: true,
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                } else {
                    if st.hosts.len() >= app.cfg.max_hosts {
                        drop(st);
                        write_ctrl(
                            &mut stream,
                            &RelayMessage::HostRegisterAck {
                                ok: false,
                                public_addr: pub_addr,
                                error: Some("Relay host capacity reached".into()),
                                code_collision: false,
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                    let ip_count = st
                        .hosts
                        .values()
                        .filter(|h| h.owner_ip == peer.ip())
                        .count();
                    if ip_count >= app.cfg.max_hosts_per_ip {
                        drop(st);
                        write_ctrl(
                            &mut stream,
                            &RelayMessage::HostRegisterAck {
                                ok: false,
                                public_addr: pub_addr,
                                error: Some("Too many active hosts from this IP".into()),
                                code_collision: false,
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                }

                st.hosts.insert(
                    norm.clone(),
                    HostEntry {
                        token: token.clone(),
                        name: safe_name,
                        owner_ip: peer.ip(),
                        public_addr: pub_addr.clone(),
                        local_addrs: safe_locals,
                        last_seen: Instant::now(),
                        bridge_tx: tx,
                    },
                );
            }

            info!("host registered code={norm} peer={peer}");
            write_ctrl(
                &mut stream,
                &RelayMessage::HostRegisterAck {
                    ok: true,
                    public_addr: pub_addr,
                    error: None,
                    code_collision: false,
                },
            )
            .await?;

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
            loop {
                tokio::select! {
                    maybe_out = rx.recv() => {
                        match maybe_out {
                            Some(msg) => {
                                if write_ctrl(&mut writer, &msg).await.is_err() {
                                    break;
                                }
                            }
                            None => break,
                        }
                    }
                    in_res = tokio::time::timeout(Duration::from_secs(75), in_rx.recv()) => {
                        match in_res {
                            Ok(Some(Ok(RelayMessage::HostHeartbeat { code: hc, token: ht }))) => {
                                if normalize_code(&hc) == norm
                                    && ht.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1
                                {
                                    let mut st = app.state.lock().await;
                                    if let Some(entry) = st.hosts.get_mut(&norm) {
                                        entry.last_seen = Instant::now();
                                    }
                                    drop(st);
                                    if write_ctrl(&mut writer, &RelayMessage::HostHeartbeatAck { ok: true }).await.is_err() {
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                            Ok(Some(Ok(RelayMessage::HostUnregister { code: uc, token: ut }))) => {
                                if normalize_code(&uc) == norm
                                    && ut.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1
                                {
                                    break;
                                }
                            }
                            Ok(Some(Ok(RelayMessage::Ping))) => {
                                if write_ctrl(&mut writer, &RelayMessage::Pong).await.is_err() {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }
            ctrl_reader_task.abort();

            let mut st = app.state.lock().await;
            if st
                .hosts
                .get(&norm)
                .map(|e| e.token.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1)
                .unwrap_or(false)
            {
                st.hosts.remove(&norm);
                info!("host unregistered code={norm}");
            }
            Ok(())
        }
        RelayMessage::ViewerLookup { code, access_key } => {
            if !app.check_auth(access_key.as_deref()) {
                app.metrics.rejected_auth.fetch_add(1, Ordering::Relaxed);
                write_ctrl(
                    &mut stream,
                    &RelayMessage::ViewerLookupAck {
                        ok: false,
                        host_name: None,
                        host_public_addr: None,
                        host_local_addrs: Vec::new(),
                        bridge_id: None,
                        error: Some("Invalid or missing relay access key".into()),
                    },
                )
                .await?;
                return Ok(());
            }

            let norm = normalize_code(&code);
            let bridge_id = random_hex(12);
            let lookup_result = {
                let mut st = app.state.lock().await;
                if !st
                    .lookup_limits
                    .entry(peer.ip())
                    .or_default()
                    .allow(MAX_LOOKUPS_PER_MIN)
                {
                    app.metrics
                        .rejected_rate_limited
                        .fetch_add(1, Ordering::Relaxed);
                    Err("Too many lookup requests; please wait a minute")
                } else {
                    let pending_for_host = st
                        .bridges
                        .values()
                        .filter(|b| b.host_code == norm)
                        .count();
                    if pending_for_host >= MAX_PENDING_BRIDGES_PER_HOST {
                        Err("Host has too many pending connections; try again shortly")
                    } else if let Some(h) = st.hosts.get(&norm) {
                        if h.last_seen.elapsed() < HOST_TTL {
                            let info = (
                                h.name.clone(),
                                h.public_addr.clone(),
                                h.local_addrs.clone(),
                                h.bridge_tx.clone(),
                                h.token.clone(),
                            );
                            st.bridges.insert(
                                bridge_id.clone(),
                                PendingBridge {
                                    host_code: norm.clone(),
                                    host_token: info.4.clone(),
                                    first_side: None,
                                    created: Instant::now(),
                                },
                            );
                            Ok(info)
                        } else {
                            st.hosts.remove(&norm);
                            Err("No online host found for this code")
                        }
                    } else {
                        Err("No online host found for this code")
                    }
                }
            };

            let (name, pub_addr, local_addrs, bridge_tx, _host_token) = match lookup_result {
                Ok(v) => v,
                Err(msg) => {
                    write_ctrl(
                        &mut stream,
                        &RelayMessage::ViewerLookupAck {
                            ok: false,
                            host_name: None,
                            host_public_addr: None,
                            host_local_addrs: Vec::new(),
                            bridge_id: None,
                            error: Some(msg.into()),
                        },
                    )
                    .await?;
                    return Ok(());
                }
            };

            // Verify host control channel is actually alive before returning a bridge_id!
            if bridge_tx
                .try_send(RelayMessage::HostBridgeRequest {
                    bridge_id: bridge_id.clone(),
                    viewer_public_addr: peer.to_string(),
                })
                .is_err()
            {
                let mut st = app.state.lock().await;
                st.bridges.remove(&bridge_id);
                st.hosts.remove(&norm);
                drop(st);
                write_ctrl(
                    &mut stream,
                    &RelayMessage::ViewerLookupAck {
                        ok: false,
                        host_name: None,
                        host_public_addr: None,
                        host_local_addrs: Vec::new(),
                        bridge_id: None,
                        error: Some("Host disconnected just now".into()),
                    },
                )
                .await?;
                return Ok(());
            }

            write_ctrl(
                &mut stream,
                &RelayMessage::ViewerLookupAck {
                    ok: true,
                    host_name: Some(name),
                    host_public_addr: Some(pub_addr),
                    host_local_addrs: local_addrs,
                    bridge_id: Some(bridge_id),
                    error: None,
                },
            )
            .await?;
            Ok(())
        }
        RelayMessage::BridgeAttach {
            role,
            bridge_id,
            token,
        } => {
            if role != "host" && role != "viewer" {
                let _ = write_ctrl(
                    &mut stream,
                    &RelayMessage::BridgeError {
                        bridge_id,
                        error: "Invalid bridge role".into(),
                    },
                )
                .await;
                return Ok(());
            }

            let pair: Option<(TcpStream, TcpStream)> = {
                let mut st = app.state.lock().await;
                let Some(slot) = st.bridges.get_mut(&bridge_id) else {
                    drop(st);
                    let _ = write_ctrl(
                        &mut stream,
                        &RelayMessage::BridgeError {
                            bridge_id,
                            error: "Bridge expired or not found".into(),
                        },
                    )
                    .await;
                    return Ok(());
                };

                if role == "host" {
                    let provided = token.as_deref().unwrap_or("");
                    if provided
                        .as_bytes()
                        .ct_eq(slot.host_token.as_bytes())
                        .unwrap_u8()
                        != 1
                    {
                        app.metrics.rejected_auth.fetch_add(1, Ordering::Relaxed);
                        drop(st);
                        let _ = write_ctrl(
                            &mut stream,
                            &RelayMessage::BridgeError {
                                bridge_id,
                                error: "Invalid host bridge token".into(),
                            },
                        )
                        .await;
                        return Ok(());
                    }
                }

                match (&slot.first_side, role.as_str()) {
                    (None, "host") => {
                        slot.first_side = Some(PendingSide::Host(stream));
                        return Ok(());
                    }
                    (None, "viewer") => {
                        slot.first_side = Some(PendingSide::Viewer(stream));
                        return Ok(());
                    }
                    (Some(PendingSide::Host(_)), "viewer")
                    | (Some(PendingSide::Viewer(_)), "host") => {
                        let removed = st.bridges.remove(&bridge_id).expect("checked present");
                        let other = match removed.first_side.unwrap() {
                            PendingSide::Host(s) => s,
                            PendingSide::Viewer(s) => s,
                        };
                        Some((other, stream))
                    }
                    _ => {
                        drop(st);
                        let _ = write_ctrl(
                            &mut stream,
                            &RelayMessage::BridgeError {
                                bridge_id,
                                error: "Duplicate bridge role".into(),
                            },
                        )
                        .await;
                        return Ok(());
                    }
                }
            };

            if let Some((mut a, mut b)) = pair {
                let ready = RelayMessage::BridgeReady {
                    bridge_id: bridge_id.clone(),
                };
                // Send BridgeReady to BOTH peers simultaneously (shaves 1 full RTT off connect!)
                let (ra, rb) = tokio::join!(write_ctrl(&mut a, &ready), write_ctrl(&mut b, &ready));
                if ra.is_ok() && rb.is_ok() {
                    tune_tcp_socket(&a);
                    tune_tcp_socket(&b);
                    app.metrics.active_bridges.fetch_add(1, Ordering::Relaxed);
                    app.metrics.total_sessions.fetch_add(1, Ordering::Relaxed);
                    info!("bridging encrypted session id={bridge_id}");

                    let total = relay_bidirectional_idle_watched(a, b, BRIDGE_IDLE_TIMEOUT).await;

                    app.metrics.active_bridges.fetch_sub(1, Ordering::Relaxed);
                    if total > 0 {
                        app.metrics
                            .total_bytes_relayed
                            .fetch_add(total, Ordering::Relaxed);
                        info!(
                            "bridge closed id={bridge_id} relayed={:.2}MB",
                            total as f64 / (1024.0 * 1024.0)
                        );
                    }
                }
            }
            Ok(())
        }
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "unexpected initial relay message",
        )),
    }
}

/// High-throughput 256 KB bidirectional encrypted byte relay with a TRUE idle watchdog:
/// active streaming sessions stay connected indefinitely, while truly dead/idle bridges
/// (0 bytes in either direction for `idle_timeout`) are cleanly reaped.
async fn relay_bidirectional_idle_watched(
    a: TcpStream,
    b: TcpStream,
    idle_timeout: Duration,
) -> u64 {
    let origin = Instant::now();
    let last_activity_ms = Arc::new(AtomicU64::new(0));
    let (mut ar, mut aw) = a.into_split();
    let (mut br, mut bw) = b.into_split();

    let act1 = last_activity_ms.clone();
    let mut ab_task = tokio::spawn(async move {
        let mut buf = vec![0u8; RELAY_COPY_BUF_BYTES];
        let mut total = 0u64;
        loop {
            match ar.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    act1.store(origin.elapsed().as_millis() as u64, Ordering::Relaxed);
                    if bw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    total = total.saturating_add(n as u64);
                }
            }
        }
        let _ = bw.shutdown().await;
        total
    });

    let act2 = last_activity_ms.clone();
    let mut ba_task = tokio::spawn(async move {
        let mut buf = vec![0u8; RELAY_COPY_BUF_BYTES];
        let mut total = 0u64;
        loop {
            match br.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    act2.store(origin.elapsed().as_millis() as u64, Ordering::Relaxed);
                    if aw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    total = total.saturating_add(n as u64);
                }
            }
        }
        let _ = aw.shutdown().await;
        total
    });

    let idle_limit_ms = idle_timeout.as_millis() as u64;
    let mut watchdog = tokio::time::interval(Duration::from_secs(10));
    let mut sum = 0u64;

    loop {
        tokio::select! {
            res = &mut ab_task => {
                if let Ok(n) = res { sum = sum.saturating_add(n); }
                ba_task.abort();
                break;
            }
            res = &mut ba_task => {
                if let Ok(n) = res { sum = sum.saturating_add(n); }
                ab_task.abort();
                break;
            }
            _ = watchdog.tick() => {
                let now_ms = origin.elapsed().as_millis() as u64;
                let last = last_activity_ms.load(Ordering::Relaxed);
                if now_ms.saturating_sub(last) >= idle_limit_ms {
                    ab_task.abort();
                    ba_task.abort();
                    break;
                }
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;
    use lydesk_core::{client_handshake, generate_code, host_handshake, ClientHello, Message};

    fn test_app(auth_key: Option<&str>) -> Arc<RelayApp> {
        RelayApp::new(RelayConfig {
            bind: "127.0.0.1:0".into(),
            health_bind: None,
            auth_key: auth_key.map(str::to_string),
            max_conns: 128,
            max_hosts: 64,
            max_hosts_per_ip: 8,
        })
    }

    async fn spawn_relay(app: Arc<RelayApp>) -> (SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((s, p)) = listener.accept().await else {
                    break;
                };
                let a = app.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(s, p, a).await;
                });
            }
        });
        (addr, handle)
    }

    #[tokio::test]
    async fn relay_pairs_host_and_viewer_e2ee_and_counts_bytes() {
        let app = test_app(Some("topsecret"));
        let (relay_addr, srv) = spawn_relay(app.clone()).await;

        let code = generate_code();
        let token = random_hex(16);

        // Unauthorized register must fail
        let mut bad = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(
            &mut bad,
            &RelayMessage::HostRegister {
                code: code.clone(),
                token: token.clone(),
                name: "BadHost".into(),
                host_port: 47920,
                local_addrs: vec![],
                access_key: Some("wrong".into()),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_ctrl(&mut bad).await.unwrap(),
            RelayMessage::HostRegisterAck { ok: false, .. }
        ));

        // Authorized register succeeds
        let mut h_ctrl = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(
            &mut h_ctrl,
            &RelayMessage::HostRegister {
                code: code.clone(),
                token: token.clone(),
                name: "RelayHost".into(),
                host_port: 47920,
                local_addrs: vec!["127.0.0.1:47920".into()],
                access_key: Some("topsecret".into()),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_ctrl(&mut h_ctrl).await.unwrap(),
            RelayMessage::HostRegisterAck { ok: true, .. }
        ));

        // Code collision from different token returns code_collision=true
        let mut col = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(
            &mut col,
            &RelayMessage::HostRegister {
                code: code.clone(),
                token: random_hex(16),
                name: "Other".into(),
                host_port: 47920,
                local_addrs: vec![],
                access_key: Some("topsecret".into()),
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_ctrl(&mut col).await.unwrap(),
            RelayMessage::HostRegisterAck {
                ok: false,
                code_collision: true,
                ..
            }
        ));

        // Authorized viewer lookup
        let mut v_ctrl = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(
            &mut v_ctrl,
            &RelayMessage::ViewerLookup {
                code: code.clone(),
                access_key: Some("topsecret".into()),
            },
        )
        .await
        .unwrap();
        let bridge_id = match read_ctrl(&mut v_ctrl).await.unwrap() {
            RelayMessage::ViewerLookupAck {
                ok: true,
                bridge_id: Some(id),
                ..
            } => id,
            other => panic!("unexpected lookup ack: {:?}", other),
        };

        assert!(matches!(
            read_ctrl(&mut h_ctrl).await.unwrap(),
            RelayMessage::HostBridgeRequest { .. }
        ));

        // Pair host-first and viewer-second with full E2EE handshake
        let bid_h = bridge_id.clone();
        let tok_h = token.clone();
        let code_h = code.clone();
        let host_bridge = tokio::spawn(async move {
            let mut s = TcpStream::connect(relay_addr).await.unwrap();
            write_ctrl(
                &mut s,
                &RelayMessage::BridgeAttach {
                    role: "host".into(),
                    bridge_id: bid_h,
                    token: Some(tok_h),
                },
            )
            .await
            .unwrap();
            assert!(matches!(
                read_ctrl(&mut s).await.unwrap(),
                RelayMessage::BridgeReady { .. }
            ));
            let mut hs = host_handshake(s, &code_h, None, None).await.unwrap();
            assert_eq!(hs.reader.recv().await.unwrap(), Message::Ping { ts_us: 4242 });
            hs.writer.send(&Message::Pong { ts_us: 4242 }).await.unwrap();
        });

        let mut vs = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(
            &mut vs,
            &RelayMessage::BridgeAttach {
                role: "viewer".into(),
                bridge_id,
                token: None,
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_ctrl(&mut vs).await.unwrap(),
            RelayMessage::BridgeReady { .. }
        ));
        let hello = ClientHello {
            client_name: "RelayViewer".into(),
            view_only: false,
            supports_h264: true,
        };
        let mut cs = client_handshake(vs, &code, None, &hello).await.unwrap();
        cs.writer.send(&Message::Ping { ts_us: 4242 }).await.unwrap();
        assert_eq!(cs.reader.recv().await.unwrap(), Message::Pong { ts_us: 4242 });
        host_bridge.await.unwrap();
        drop(cs);

        // Stats reflect the real relayed session & rejected auth attempt
        let mut stats = app.snapshot_stats().await;
        for _ in 0..20 {
            if stats.total_bytes_relayed > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
            stats = app.snapshot_stats().await;
        }
        assert_eq!(stats.total_sessions, 1);
        assert!(stats.total_bytes_relayed > 0, "expected relayed bytes > 0");
        assert_eq!(stats.rejected_auth, 1);

        // Explicit unregister clears host immediately
        write_ctrl(
            &mut h_ctrl,
            &RelayMessage::HostUnregister { code, token },
        )
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(app.snapshot_stats().await.online_hosts, 0);

        srv.abort();
    }

    #[tokio::test]
    async fn relay_rate_limits_lookup_spam_and_serves_health_http() {
        let app = test_app(None);
        let (relay_addr, srv) = spawn_relay(app.clone()).await;

        let hl = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let h_addr = hl.local_addr().unwrap();
        let h_srv = tokio::spawn(run_health_server(hl, app.clone()));

        // Send 21 lookup requests; the 21st must be rate limited
        let mut rate_limited = false;
        for _ in 0..22 {
            let mut s = TcpStream::connect(relay_addr).await.unwrap();
            write_ctrl(
                &mut s,
                &RelayMessage::ViewerLookup {
                    code: "ZZZZZ".into(),
                    access_key: None,
                },
            )
            .await
            .unwrap();
            if let RelayMessage::ViewerLookupAck {
                ok: false,
                error: Some(err),
                ..
            } = read_ctrl(&mut s).await.unwrap()
            {
                if err.contains("Too many lookup") {
                    rate_limited = true;
                    break;
                }
            }
        }
        assert!(rate_limited, "expected lookup rate limit to trigger");

        // Verify HTTP /healthz and /stats
        let mut h = TcpStream::connect(h_addr).await.unwrap();
        h.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut resp = String::new();
        h.read_to_string(&mut resp).await.unwrap();
        assert!(resp.contains("200 OK") && resp.trim_end().ends_with("ok"));

        let mut st = TcpStream::connect(h_addr).await.unwrap();
        st.write_all(b"GET /stats HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut s_resp = String::new();
        st.read_to_string(&mut s_resp).await.unwrap();
        assert!(s_resp.contains("200 OK") && s_resp.contains("rejected_rate_limited"));

        h_srv.abort();
        srv.abort();
    }
}
