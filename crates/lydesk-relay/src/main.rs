use lydesk_core::code::normalize_code;
use lydesk_core::relay_proto::{read_ctrl, write_ctrl, RelayMessage};
use lydesk_core::DEFAULT_RELAY_PORT;
use rand::rngs::OsRng;
use rand::RngCore;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};
use tracing::{info, warn};

struct HostEntry {
    token: String,
    name: String,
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
    host_token: String,
    first_side: Option<PendingSide>,
    created: Instant,
}

#[derive(Default)]
struct State {
    hosts: HashMap<String, HostEntry>,
    bridges: HashMap<String, PendingBridge>,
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

fn parse_bind_arg() -> String {
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--bind" && i + 1 < args.len() {
            return args[i + 1].clone();
        }
        i += 1;
    }
    std::env::var("LYDESK_RELAY_BIND")
        .unwrap_or_else(|_| format!("0.0.0.0:{DEFAULT_RELAY_PORT}"))
}

#[tokio::main]
async fn main() -> std::io::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info".into()),
        )
        .init();

    let bind = parse_bind_arg();
    let listener = TcpListener::bind(&bind).await?;
    info!("lydesk-relay listening on {bind}");

    let state = Arc::new(Mutex::new(State::default()));

    // Background reaper for expired hosts & abandoned bridges
    let reaper_state = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        loop {
            tick.tick().await;
            let now = Instant::now();
            let mut st = reaper_state.lock().await;
            st.hosts
                .retain(|_, h| now.duration_since(h.last_seen) < Duration::from_secs(90));
            st.bridges
                .retain(|_, b| now.duration_since(b.created) < Duration::from_secs(30));
        }
    });

    loop {
        let (stream, peer) = listener.accept().await?;
        let _ = stream.set_nodelay(true);
        let st = state.clone();
        tokio::spawn(async move {
            if let Err(err) = handle_connection(stream, peer, st).await {
                warn!("relay conn {peer} ended: {err}");
            }
        });
    }
}

async fn handle_connection(
    mut stream: TcpStream,
    peer: SocketAddr,
    state: Arc<Mutex<State>>,
) -> std::io::Result<()> {
    let first = tokio::time::timeout(Duration::from_secs(10), read_ctrl(&mut stream))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "initial frame timeout"))??;

    match first {
        RelayMessage::Ping => {
            write_ctrl(&mut stream, &RelayMessage::Pong).await?;
            Ok(())
        }
        RelayMessage::HostRegister {
            code,
            token,
            name,
            host_port,
            local_addrs,
        } => {
            let norm = normalize_code(&code);
            if norm.len() != 5 || token.len() < 8 {
                write_ctrl(
                    &mut stream,
                    &RelayMessage::HostRegisterAck {
                        ok: false,
                        public_addr: peer.to_string(),
                        error: Some("Invalid code or token".into()),
                    },
                )
                .await?;
                return Ok(());
            }

            let pub_addr = format!("{}:{}", peer.ip(), host_port);
            let (tx, mut rx) = mpsc::channel::<RelayMessage>(16);

            {
                let mut st = state.lock().await;
                if let Some(existing) = st.hosts.get(&norm) {
                    let same_token =
                        existing.token.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1;
                    let alive = existing.last_seen.elapsed() < Duration::from_secs(45);
                    if alive && !same_token {
                        drop(st);
                        write_ctrl(
                            &mut stream,
                            &RelayMessage::HostRegisterAck {
                                ok: false,
                                public_addr: pub_addr,
                                error: Some("Code already in use; rotate code and retry".into()),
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
                        name,
                        public_addr: pub_addr.clone(),
                        local_addrs,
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
                },
            )
            .await?;

            let (mut reader, mut writer) = stream.into_split();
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
                    in_res = tokio::time::timeout(Duration::from_secs(75), read_ctrl(&mut reader)) => {
                        match in_res {
                            Ok(Ok(RelayMessage::HostHeartbeat { code: hc, token: ht })) => {
                                if normalize_code(&hc) == norm
                                    && ht.as_bytes().ct_eq(token.as_bytes()).unwrap_u8() == 1
                                {
                                    let mut st = state.lock().await;
                                    if let Some(entry) = st.hosts.get_mut(&norm) {
                                        entry.last_seen = Instant::now();
                                    }
                                    if write_ctrl(&mut writer, &RelayMessage::HostHeartbeatAck { ok: true }).await.is_err() {
                                        break;
                                    }
                                } else {
                                    break;
                                }
                            }
                            Ok(Ok(RelayMessage::Ping)) => {
                                if write_ctrl(&mut writer, &RelayMessage::Pong).await.is_err() {
                                    break;
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }

            let mut st = state.lock().await;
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
        RelayMessage::ViewerLookup { code } => {
            let norm = normalize_code(&code);
            let bridge_id = random_hex(12);
            let (name, pub_addr, local_addrs, bridge_tx, host_token) = {
                let mut st = state.lock().await;
                let info_opt = match st.hosts.get(&norm) {
                    Some(h) if h.last_seen.elapsed() < Duration::from_secs(90) => Some((
                        h.name.clone(),
                        h.public_addr.clone(),
                        h.local_addrs.clone(),
                        h.bridge_tx.clone(),
                        h.token.clone(),
                    )),
                    _ => None,
                };
                match info_opt {
                    Some(v) => {
                        st.bridges.insert(
                            bridge_id.clone(),
                            PendingBridge {
                                host_token: v.4.clone(),
                                first_side: None,
                                created: Instant::now(),
                            },
                        );
                        v
                    }
                    None => {
                        drop(st);
                        write_ctrl(
                            &mut stream,
                            &RelayMessage::ViewerLookupAck {
                                ok: false,
                                host_name: None,
                                host_public_addr: None,
                                host_local_addrs: Vec::new(),
                                bridge_id: None,
                                error: Some("No online host found for this code".into()),
                            },
                        )
                        .await?;
                        return Ok(());
                    }
                }
            };
            let _ = host_token;

            let _ = bridge_tx
                .send(RelayMessage::HostBridgeRequest {
                    bridge_id: bridge_id.clone(),
                    viewer_public_addr: peer.to_string(),
                })
                .await;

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
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "invalid bridge role",
                ));
            }

            let pair: Option<(TcpStream, TcpStream)> = {
                let mut st = state.lock().await;
                let Some(slot) = st.bridges.get_mut(&bridge_id) else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::NotFound,
                        "bridge expired or not found",
                    ));
                };

                if role == "host" {
                    let provided = token.as_deref().unwrap_or("");
                    if provided
                        .as_bytes()
                        .ct_eq(slot.host_token.as_bytes())
                        .unwrap_u8()
                        != 1
                    {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "invalid host bridge token",
                        ));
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
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::AlreadyExists,
                            "duplicate bridge role",
                        ));
                    }
                }
            };

            if let Some((mut a, mut b)) = pair {
                let ready = RelayMessage::BridgeReady {
                    bridge_id: bridge_id.clone(),
                };
                if let (Ok(()), Ok(())) = (write_ctrl(&mut a, &ready).await, write_ctrl(&mut b, &ready).await) {
                    info!("bridging encrypted session id={bridge_id}");
                    let _ = a.set_nodelay(true);
                    let _ = b.set_nodelay(true);
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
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

#[cfg(test)]
mod tests {
    use super::*;
    use lydesk_core::{client_handshake, generate_code, host_handshake, ClientHello, Message};

    #[tokio::test]
    async fn relay_pairs_host_and_viewer_e2ee() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State::default()));

        let srv_state = state.clone();
        let srv = tokio::spawn(async move {
            loop {
                let Ok((s, p)) = listener.accept().await else { break };
                let st = srv_state.clone();
                tokio::spawn(async move {
                    let _ = handle_connection(s, p, st).await;
                });
            }
        });

        let code = generate_code();
        let token = random_hex(16);

        // 1. Register host
        let mut h_ctrl = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(
            &mut h_ctrl,
            &RelayMessage::HostRegister {
                code: code.clone(),
                token: token.clone(),
                name: "RelayHost".into(),
                host_port: 47920,
                local_addrs: vec!["127.0.0.1:47920".into()],
            },
        )
        .await
        .unwrap();
        assert!(matches!(
            read_ctrl(&mut h_ctrl).await.unwrap(),
            RelayMessage::HostRegisterAck { ok: true, .. }
        ));

        // 2. Viewer lookup
        let mut v_ctrl = TcpStream::connect(relay_addr).await.unwrap();
        write_ctrl(&mut v_ctrl, &RelayMessage::ViewerLookup { code: code.clone() })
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

        // Host control receives bridge request
        match read_ctrl(&mut h_ctrl).await.unwrap() {
            RelayMessage::HostBridgeRequest { bridge_id: bid, .. } => {
                assert_eq!(bid, bridge_id);
            }
            other => panic!("unexpected host ctrl msg: {:?}", other),
        }

        // 3. Attach both sides & run real E2EE handshake + encrypted Ping/Pong across relay!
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
        };
        let mut cs = client_handshake(vs, &code, None, &hello).await.unwrap();
        cs.writer.send(&Message::Ping { ts_us: 4242 }).await.unwrap();
        assert_eq!(cs.reader.recv().await.unwrap(), Message::Pong { ts_us: 4242 });

        host_bridge.await.unwrap();
        srv.abort();
    }
}
