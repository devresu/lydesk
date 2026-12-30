use crate::clipboard;
use crate::config::AppConfig;
use crate::host::HostRuntime;
use crate::local_stream::{LocalStreamServer, UiStreamEvent};
use crate::memory::trim_tree_working_set;
use crate::nostr_dir::{self, DEFAULT_NOSTR_RELAYS};
use crate::p2p::{self, PeerStream};
use futures_util::StreamExt;
use lydesk_core::discovery::{bind_discovery_socket, send_query, PeerRegistry};
use lydesk_core::relay_proto::{read_ctrl, tune_tcp_socket, write_ctrl, RelayMessage};
use lydesk_core::{
    client_handshake, normalize_code, parse_target, ClientHello, InputEvent, Message, MonitorInfo,
    ParsedTarget, QualityPreset, DEFAULT_RELAY_PORT,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Mutex, RwLock};

#[derive(Debug, Clone, Serialize)]
pub struct ViewerStatsDto {
    pub fps: f32,
    pub rtt_ms: f32,
    pub bitrate_kbps: f32,
    pub capture_ms: f32,
    pub encode_ms: f32,
    pub decode_ms: f32,
    pub width: u16,
    pub height: u16,
    pub src_width: u16,
    pub src_height: u16,
    pub dropped_frames: u64,
    pub transport_mode: String,
    pub codec_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ViewerSessionDto {
    pub state: String, // "idle" | "discovering" | "handshaking" | "awaiting_approval" | "connected" | "error"
    pub target: String,
    pub host_name: String,
    pub transport_mode: String,
    pub codec_name: String,
    pub monitors: Vec<MonitorInfo>,
    pub active_monitor: u16,
    pub allow_control: bool,
    pub allow_clipboard: bool,
    pub allow_files: bool,
    pub elevated_warning: bool,
    pub privacy_curtain: bool,
    pub curtain_error: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileTransferProgressDto {
    pub id: u64,
    pub name: String,
    pub sent: u64,
    pub total: u64,
    pub status: String, // "sending" | "verifying" | "done" | "error"
    pub message: Option<String>,
}

struct ActiveViewer {
    disconnect: Arc<AtomicBool>,
    out_tx: mpsc::Sender<Message>,
    dto: ViewerSessionDto,
    next_file_id: AtomicU64,
}

enum TransportHandle {
    Tcp,
    Iroh(iroh::endpoint::Connection),
}

pub struct ViewerRuntime {
    app: AppHandle,
    config: Arc<RwLock<AppConfig>>,
    peers: PeerRegistry,
    local_stream: LocalStreamServer,
    host: Arc<HostRuntime>,
    active: Mutex<Option<ActiveViewer>>,
}

impl ViewerRuntime {
    pub fn new(
        app: AppHandle,
        config: Arc<RwLock<AppConfig>>,
        peers: PeerRegistry,
        local_stream: LocalStreamServer,
        host: Arc<HostRuntime>,
    ) -> Arc<Self> {
        Arc::new(Self {
            app,
            config,
            peers,
            local_stream,
            host,
            active: Mutex::new(None),
        })
    }

    pub fn stream_info(&self) -> (u16, String) {
        (self.local_stream.port, self.local_stream.token.clone())
    }

    async fn emit_state(&self, dto: ViewerSessionDto) {
        let _ = self.app.emit("viewer-state", dto);
    }

    pub async fn connect(
        self: &Arc<Self>,
        raw_target: String,
        passcode: Option<String>,
        direct_code_fallback: Option<String>,
        view_only: bool,
        supports_h264: bool,
    ) -> Result<(), String> {
        // End any previous session cleanly
        self.disconnect().await;

        let parsed = parse_target(&raw_target).map_err(|e| e.to_string())?;
        let cfg = self.config.read().await.clone();

        let mut dto = ViewerSessionDto {
            state: "discovering".into(),
            target: raw_target.clone(),
            host_name: String::new(),
            transport_mode: String::new(),
            codec_name: String::new(),
            monitors: Vec::new(),
            active_monitor: 0,
            allow_control: !view_only,
            allow_clipboard: true,
            allow_files: true,
            elevated_warning: false,
            privacy_curtain: false,
            curtain_error: None,
            error: None,
            notice: None,
        };
        self.emit_state(dto.clone()).await;

        let (stream, auth_code, transport_mode, transport_handle) =
            match self.resolve_and_connect(&parsed, &cfg, direct_code_fallback).await {
                Ok(v) => v,
                Err(err) => {
                    dto.state = "error".into();
                    dto.error = Some(err.clone());
                    self.emit_state(dto).await;
                    return Err(err);
                }
            };

        dto.state = "handshaking".into();
        dto.transport_mode = transport_mode.clone();
        self.emit_state(dto.clone()).await;

        let hello = ClientHello {
            client_name: cfg.device_name.clone(),
            view_only,
            supports_h264: supports_h264 && cfg.preferred_codec != "lyd1",
        };
        let hs = match tokio::time::timeout(
            Duration::from_secs(12),
            client_handshake(stream, &auth_code, passcode.as_deref(), &hello),
        )
        .await
        {
            Ok(Ok(res)) => res,
            Ok(Err(e)) => {
                let msg = e.to_string();
                dto.state = "error".into();
                dto.error = Some(msg.clone());
                self.emit_state(dto).await;
                return Err(msg);
            }
            Err(_) => {
                let msg = "Encrypted handshake timed out".to_string();
                dto.state = "error".into();
                dto.error = Some(msg.clone());
                self.emit_state(dto).await;
                return Err(msg);
            }
        };

        dto.state = "awaiting_approval".into();
        self.emit_state(dto.clone()).await;

        let mut reader = hs.reader;
        let mut writer = hs.writer;

        // Wait for host accept / reject
        let accepted = match tokio::time::timeout(Duration::from_secs(35), reader.recv()).await {
            Ok(Ok(Message::SessionAccepted {
                monitors,
                active_monitor,
                allow_control,
                allow_clipboard,
                allow_files,
                host_name,
                codec_name,
                elevated_warning,
            })) => (
                monitors,
                active_monitor,
                allow_control,
                allow_clipboard,
                allow_files,
                host_name,
                codec_name,
                elevated_warning,
            ),
            Ok(Ok(Message::SessionRejected { reason })) => {
                dto.state = "error".into();
                dto.error = Some(reason.clone());
                self.emit_state(dto).await;
                return Err(reason);
            }
            Ok(Err(e)) => {
                let msg = format!("Connection closed: {e}");
                dto.state = "error".into();
                dto.error = Some(msg.clone());
                self.emit_state(dto).await;
                return Err(msg);
            }
            _ => {
                let msg = "Timed out waiting for host response".to_string();
                dto.state = "error".into();
                dto.error = Some(msg.clone());
                self.emit_state(dto).await;
                return Err(msg);
            }
        };

        dto.state = "connected".into();
        dto.monitors = accepted.0;
        dto.active_monitor = accepted.1;
        dto.allow_control = accepted.2;
        dto.allow_clipboard = accepted.3;
        dto.allow_files = accepted.4;
        dto.host_name = accepted.5.clone();
        dto.codec_name = accepted.6.clone();
        dto.elevated_warning = accepted.7;
        self.emit_state(dto.clone()).await;

        // Save to recent connections
        {
            let mut c = self.config.write().await;
            let code_opt = match &parsed {
                ParsedTarget::Code(s) => Some(s.clone()),
                ParsedTarget::Direct { code, .. } => code.clone().or_else(|| Some(auth_code.clone())),
            };
            c.push_recent(raw_target.clone(), accepted.5.clone(), code_opt);
            let _ = c.save();
        }

        let disconnect = Arc::new(AtomicBool::new(false));
        let (out_tx, mut out_rx) = mpsc::channel::<Message>(64);
        let (ui_tx, mut ui_rx) = mpsc::unbounded_channel::<UiStreamEvent>();
        self.local_stream.send_clear().await;
        self.local_stream.set_input_sink(Some(ui_tx)).await;

        // Request initial keyframe & user's saved quality/FPS/resolution defaults
        let init_preset = QualityPreset::parse_str(&cfg.default_preset);
        let init_fps = if cfg.default_fps == 0 {
            0
        } else {
            cfg.default_fps.clamp(15, 240)
        };
        let init_cap = if cfg.resolution_cap == 0 {
            init_preset.default_max_width()
        } else {
            cfg.resolution_cap
        };
        let low_ram_on = cfg.low_ram_mode;
        let _ = out_tx.send(Message::RequestKeyframe).await;
        let _ = out_tx
            .send(Message::SetQuality {
                preset: init_preset,
                target_fps: init_fps,
                max_width: init_cap,
            })
            .await;

        {
            let mut guard = self.active.lock().await;
            *guard = Some(ActiveViewer {
                disconnect: disconnect.clone(),
                out_tx: out_tx.clone(),
                dto: dto.clone(),
                next_file_id: AtomicU64::new(1),
            });
        }

        let last_decode_us = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let ui_decode_us = last_decode_us.clone();
        // Instant first-edge mouse dispatch + 500 Hz (2 ms) burst coalescing for zero input lag
        let ui_stop = disconnect.clone();
        let ui_out = out_tx.clone();
        let ui_task = tokio::spawn(async move {
            let mut pending_move: Option<(u16, u16)> = None;
            let mut last_move_sent = Instant::now() - Duration::from_secs(1);
            let mut flush_tick = tokio::time::interval(Duration::from_millis(2));
            flush_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    maybe_ev = ui_rx.recv() => {
                        match maybe_ev {
                            Some(UiStreamEvent::Input(InputEvent::MouseMove { x_norm, y_norm })) => {
                                if last_move_sent.elapsed() >= Duration::from_millis(2) {
                                    last_move_sent = Instant::now();
                                    pending_move = None;
                                    let _ = ui_out.try_send(Message::Input(InputEvent::MouseMove { x_norm, y_norm }));
                                } else {
                                    pending_move = Some((x_norm, y_norm));
                                }
                            }
                            Some(UiStreamEvent::Input(other)) => {
                                if let Some((mx, my)) = pending_move.take() {
                                    last_move_sent = Instant::now();
                                    let _ = ui_out.try_send(Message::Input(InputEvent::MouseMove { x_norm: mx, y_norm: my }));
                                }
                                let _ = ui_out.try_send(Message::Input(other));
                            }
                            Some(UiStreamEvent::FrameAck { decode_us, .. }) => {
                                ui_decode_us.store(decode_us, Ordering::Relaxed);
                            }
                            Some(UiStreamEvent::RequestKeyframe) => {
                                let _ = ui_out.try_send(Message::RequestKeyframe);
                            }
                            Some(UiStreamEvent::DisableH264) => {
                                let _ = ui_out.try_send(Message::DisableH264);
                            }
                            None => break,
                        }
                    }
                    _ = flush_tick.tick() => {
                        if ui_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if let Some((mx, my)) = pending_move.take() {
                            last_move_sent = Instant::now();
                            let _ = ui_out.try_send(Message::Input(InputEvent::MouseMove { x_norm: mx, y_norm: my }));
                        }
                    }
                }
            }
        });

        // Writer loop
        let wr_stop = disconnect.clone();
        let writer_task = tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                let is_disc = matches!(msg, Message::Disconnect { .. });
                if writer.send(&msg).await.is_err() || is_disc {
                    wr_stop.store(true, Ordering::SeqCst);
                    break;
                }
            }
        });

        // Ping heartbeat + live RTT measurement (500 ms cadence for snappy live ping readout)
        let ping_stop = disconnect.clone();
        let ping_out = out_tx.clone();
        let ping_origin = Instant::now();
        let ping_task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(500));
            loop {
                tick.tick().await;
                if ping_stop.load(Ordering::Relaxed) {
                    break;
                }
                let ts_us = ping_origin.elapsed().as_micros() as u64;
                let _ = ping_out.try_send(Message::Ping { ts_us });
            }
        });

        // Clipboard watcher (viewer -> host)
        let clip_stop = disconnect.clone();
        let clip_out = out_tx.clone();
        let last_clip_hash = Arc::new(Mutex::new(
            clipboard::read_text().map(|t| clipboard::hash_text(&t)),
        ));
        let clip_hash_w = last_clip_hash.clone();
        let clip_allowed = dto.allow_clipboard;
        let clip_task = tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(600));
            loop {
                tick.tick().await;
                if clip_stop.load(Ordering::Relaxed) {
                    break;
                }
                if !clip_allowed {
                    continue;
                }
                let txt = tokio::task::spawn_blocking(clipboard::read_text)
                    .await
                    .ok()
                    .flatten();
                if let Some(t) = txt {
                    if !t.is_empty() && t.len() <= lydesk_core::protocol::MAX_CLIPBOARD_BYTES {
                        let h = clipboard::hash_text(&t);
                        let mut guard = clip_hash_w.lock().await;
                        if guard.as_ref() != Some(&h) {
                            *guard = Some(h);
                            let _ = clip_out.try_send(Message::ClipboardText { text: t });
                        }
                    }
                }
            }
        });

        // Main receiver loop
        let me = self.clone();
        let mut stats_codec = dto.codec_name.clone();
        let stats_transport = Arc::new(RwLock::new(dto.transport_mode.clone()));
        let path_watcher_task = if let TransportHandle::Iroh(ref conn) = transport_handle {
            let conn_c = conn.clone();
            let tr_c = stats_transport.clone();
            let stop_c = disconnect.clone();
            Some(tokio::spawn(async move {
                let mut stream = conn_c.paths_stream();
                while let Some(paths) = stream.next().await {
                    if stop_c.load(Ordering::Relaxed) {
                        break;
                    }
                    for p in paths.iter() {
                        if p.is_selected() {
                            let label = if p.is_ip() {
                                "P2P Direct"
                            } else if p.is_relay() {
                                "P2P Relay"
                            } else {
                                "P2P QUIC"
                            };
                            *tr_c.write().await = label.to_string();
                            break;
                        }
                    }
                }
            }))
        } else {
            None
        };
        let mut session_dto = dto;
        let mut end_reason: Option<String> = None;

        tokio::spawn(async move {
            let mut stats_interval = tokio::time::interval(Duration::from_millis(500));
            stats_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            stats_interval.tick().await;
            let mut stats_tick = Instant::now();
            let mut last_msg_at = Instant::now();
            let mut frames_in_window = 0u32;
            let mut bytes_in_window = 0usize;
            let mut last_rtt_ms = 0.0f32;
            let mut last_cap_ms = 0.0f32;
            let mut last_enc_ms = 0.0f32;
            let mut last_res = (0u16, 0u16, 0u16, 0u16);
            let mut dropped_frames = 0u64;

            // Dedicated reader task so stats_interval ticks NEVER cancel `reader.recv()` mid-packet!
            let (in_tx, mut in_rx) = mpsc::channel::<Result<Message, String>>(32);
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
                let msg = tokio::select! {
                    _ = stats_interval.tick() => {
                        if last_msg_at.elapsed() >= Duration::from_secs(20) {
                            end_reason = Some("Host connection timed out".into());
                            break;
                        }
                        let elapsed = stats_tick.elapsed().as_secs_f32().max(0.001);
                        let fps = frames_in_window as f32 / elapsed;
                        let kbps = (bytes_in_window as f32 * 8.0) / 1000.0 / elapsed;
                        let cur_transport = stats_transport.read().await.clone();
                        let _ = me.app.emit(
                            "viewer-stats",
                            ViewerStatsDto {
                                fps,
                                rtt_ms: last_rtt_ms,
                                bitrate_kbps: kbps,
                                capture_ms: last_cap_ms,
                                encode_ms: last_enc_ms,
                                decode_ms: last_decode_us.load(Ordering::Relaxed) as f32 / 1000.0,
                                width: last_res.0,
                                height: last_res.1,
                                src_width: last_res.2,
                                src_height: last_res.3,
                                dropped_frames,
                                transport_mode: cur_transport,
                                codec_name: stats_codec.clone(),
                            },
                        );
                        frames_in_window = 0;
                        bytes_in_window = 0;
                        stats_tick = Instant::now();
                        continue;
                    }
                    recv = in_rx.recv() => {
                        match recv {
                            Some(Ok(m)) => {
                                last_msg_at = Instant::now();
                                m
                            }
                            Some(Err(e)) => {
                                end_reason = Some(format!("Disconnected: {e}"));
                                break;
                            }
                            None => {
                                end_reason = Some("Disconnected: host closed connection".into());
                                break;
                            }
                        }
                    }
                };

                match msg {
                    Message::VideoFrame(frame) => {
                        let approx_bytes = match &frame.payload {
                            lydesk_core::FramePayload::FullJpeg(b)
                            | lydesk_core::FramePayload::H264AnnexB(b) => b.len(),
                            lydesk_core::FramePayload::Tiles(ts) => ts.iter().fold(0usize, |acc, t| {
                                acc + match &t.data {
                                    lydesk_core::TileData::Solid { .. } => 8,
                                    lydesk_core::TileData::Lz4Rgb(b)
                                    | lydesk_core::TileData::RawRgba(b)
                                    | lydesk_core::TileData::Jpeg(b) => b.len() + 8,
                                }
                            }),
                        };
                        frames_in_window += 1;
                        bytes_in_window += approx_bytes;
                        last_cap_ms = frame.capture_us as f32 / 1000.0;
                        last_enc_ms = frame.encode_us as f32 / 1000.0;
                        last_res = (frame.width, frame.height, frame.src_width, frame.src_height);

                        let fid = frame.frame_id;
                        if me.local_stream.send_frame(frame).await.is_err() {
                            dropped_frames += 1;
                            let _ = out_tx.try_send(Message::RequestKeyframe);
                        }
                        // Send a single authoritative ACK after local bridge accepts the frame
                        let dec_us = last_decode_us.load(Ordering::Relaxed);
                        let _ = out_tx.try_send(Message::FrameAck {
                            frame_id: fid,
                            decode_us: dec_us,
                        });
                    }
                    Message::CursorUpdate {
                        x_norm,
                        y_norm,
                        visible,
                        shape_id,
                        shape,
                    } => {
                        me.local_stream
                            .send_cursor(x_norm, y_norm, visible, shape_id, shape.as_ref())
                            .await;
                    }
                    Message::Pong { ts_us } => {
                        let now_us = ping_origin.elapsed().as_micros() as u64;
                        last_rtt_ms = now_us.saturating_sub(ts_us) as f32 / 1000.0;
                    }
                    Message::ClipboardText { text } => {
                        let h = clipboard::hash_text(&text);
                        *last_clip_hash.lock().await = Some(h);
                        let _ = tokio::task::spawn_blocking(move || clipboard::write_text(&text)).await;
                    }
                    Message::PermissionsUpdate {
                        allow_control,
                        allow_clipboard,
                        allow_files,
                    } => {
                        session_dto.allow_control = allow_control;
                        session_dto.allow_clipboard = allow_clipboard;
                        session_dto.allow_files = allow_files;
                        me.emit_state(session_dto.clone()).await;
                    }
                    Message::Notice { text } => {
                        session_dto.notice = Some(text);
                        me.emit_state(session_dto.clone()).await;
                    }
                    Message::PrivacyCurtainState { active, error } => {
                        session_dto.privacy_curtain = active;
                        session_dto.curtain_error = error;
                        me.emit_state(session_dto.clone()).await;
                    }
                    Message::FileAck {
                        id,
                        accepted,
                        saved_path,
                        error,
                    } => {
                        let (status, message) = if accepted {
                            if let Some(p) = saved_path {
                                ("done", Some(format!("Saved to {p}")))
                            } else {
                                ("sending", None)
                            }
                        } else {
                            ("error", error)
                        };
                        let _ = me.app.emit(
                            "file-progress",
                            FileTransferProgressDto {
                                id,
                                name: String::new(),
                                sent: 0,
                                total: 0,
                                status: status.into(),
                                message,
                            },
                        );
                    }
                    Message::CodecChanged { codec_name } => {
                        stats_codec = codec_name.clone();
                        session_dto.codec_name = codec_name;
                        me.emit_state(session_dto.clone()).await;
                    }
                    Message::Disconnect { reason } => {
                        end_reason = Some(reason);
                        break;
                    }
                    _ => {}
                }
            }

            disconnect.store(true, Ordering::SeqCst);
            if let Some(pw) = path_watcher_task {
                pw.abort();
            }
            if let TransportHandle::Iroh(conn) = transport_handle {
                conn.close(0u32.into(), b"viewer disconnect");
            }
            ui_task.abort();
            writer_task.abort();
            reader_task.abort();
            ping_task.abort();
            clip_task.abort();
            me.local_stream.set_input_sink(None).await;
            me.local_stream.send_clear().await;
            {
                let mut guard = me.active.lock().await;
                *guard = None;
            }
            session_dto.state = "idle".into();
            session_dto.error = end_reason;
            if low_ram_on {
                tokio::task::spawn_blocking(trim_tree_working_set);
            }
            me.emit_state(session_dto).await;
        });

        Ok(())
    }

    async fn resolve_and_connect(
        &self,
        parsed: &ParsedTarget,
        cfg: &AppConfig,
        code_fallback: Option<String>,
    ) -> Result<(Box<dyn PeerStream>, String, String, TransportHandle), String> {
        match parsed {
            ParsedTarget::Direct { host, port, code } => {
                let auth_code = code
                    .clone()
                    .or(code_fallback)
                    .map(|c| normalize_code(&c))
                    .filter(|c| c.len() == 5)
                    .ok_or_else(|| "Enter the host's 5-character code alongside the IP address (e.g. K7M4X@192.168.1.42)".to_string())?;

                let stream = tokio::time::timeout(
                    Duration::from_secs(6),
                    TcpStream::connect((host.as_str(), *port)),
                )
                .await
                .map_err(|_| format!("Timed out connecting to {host}:{port}"))?
                .map_err(|e| format!("Could not reach {host}:{port}: {e}"))?;
                tune_tcp_socket(&stream);
                Ok((
                    Box::new(stream),
                    auth_code,
                    "Direct IP".into(),
                    TransportHandle::Tcp,
                ))
            }
            ParsedTarget::Code(code) => {
                // 1) Fast path: already cached on LAN
                if let Some(peer) = self.peers.lookup(code) {
                    if let Ok(Ok(stream)) = tokio::time::timeout(
                        Duration::from_secs(3),
                        TcpStream::connect((peer.addr.as_str(), peer.port)),
                    )
                    .await
                    {
                        tune_tcp_socket(&stream);
                        return Ok((
                            Box::new(stream),
                            code.clone(),
                            "LAN Direct".into(),
                            TransportHandle::Tcp,
                        ));
                    }
                }

                // 2) Parallel lookup: LAN UDP query AND encrypted Nostr WSS (port 443) directory lookup
                let code_dir = code.clone();
                let dir_task = tokio::spawn(async move {
                    nostr_dir::lookup_record(DEFAULT_NOSTR_RELAYS, &code_dir).await
                });

                if let Ok(sock) = bind_discovery_socket(0) {
                    send_query(&sock, code).await;
                    let sock = Arc::new(sock);
                    let reg = self.peers.clone();
                    let s_clone = sock.clone();
                    let recv_task = tokio::spawn(async move {
                        let mut buf = [0u8; 1024];
                        while let Ok((n, src)) = s_clone.recv_from(&mut buf).await {
                            if let Some(lydesk_core::discovery::DiscoveryPacket::Beacon {
                                code: bc,
                                name,
                                port,
                                requires_approval,
                                requires_passcode,
                            }) = lydesk_core::discovery::decode_packet(&buf[..n])
                            {
                                reg.upsert(lydesk_core::discovery::DiscoveredPeer {
                                    code: bc,
                                    name,
                                    addr: src.ip().to_string(),
                                    port,
                                    requires_approval,
                                    requires_passcode,
                                    last_seen: None,
                                });
                            }
                        }
                    });
                    // Give LAN up to 220 ms first (LAN UDP replies arrive in <3 ms) so WAN connects faster
                    for _ in 0..11 {
                        if self.peers.lookup(code).is_some() {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    recv_task.abort();
                }

                if let Some(peer) = self.peers.lookup(code) {
                    if let Ok(Ok(stream)) = tokio::time::timeout(
                        Duration::from_secs(3),
                        TcpStream::connect((peer.addr.as_str(), peer.port)),
                    )
                    .await
                    {
                        dir_task.abort();
                        tune_tcp_socket(&stream);
                        return Ok((
                            Box::new(stream),
                            code.clone(),
                            "LAN Direct".into(),
                            TransportHandle::Tcp,
                        ));
                    }
                }

                // 3) If user explicitly configured a custom self-hosted relay, try it first
                let relay_raw = cfg.relay_server.trim();
                if !relay_raw.is_empty() {
                    if let Ok(res) = self.connect_via_custom_relay(code, relay_raw, cfg).await {
                        dir_task.abort();
                        return Ok(res);
                    }
                }

                // 4) Serverless global P2P via Iroh (direct UDP hole punch + automatic port-443 HTTPS relay fallback!)
                let dir_res = dir_task
                    .await
                    .map_err(|_| "Directory lookup interrupted".to_string())?;
                match dir_res {
                    Ok(rec) => {
                        let target_addr = p2p::deserialize_endpoint_addr(&rec.endpoint_addr_json)?;
                        let ep = match self.host.p2p_endpoint().await {
                            Some(e) => e,
                            None => p2p::bind_p2p_endpoint().await?,
                        };
                        let _ = tokio::time::timeout(Duration::from_secs(4), ep.online()).await;
                        let conn = tokio::time::timeout(
                            Duration::from_secs(18),
                            ep.connect(target_addr, p2p::LYDESK_ALPN),
                        )
                        .await
                        .map_err(|_| "Timed out establishing encrypted P2P connection".to_string())?
                        .map_err(|e| format!("Could not establish P2P connection: {e}"))?;

                        let joined = p2p::open_p2p_bi(&conn).await?;
                        let via = p2p::describe_connection_path(&conn).to_string();
                        return Ok((
                            Box::new(joined),
                            code.clone(),
                            via,
                            TransportHandle::Iroh(conn),
                        ));
                    }
                    Err(dir_err) => {
                        if !relay_raw.is_empty() {
                            return self.connect_via_custom_relay(code, relay_raw, cfg).await;
                        }
                        Err(dir_err)
                    }
                }
            }
        }
    }

    async fn connect_via_custom_relay(
        &self,
        code: &str,
        relay_raw: &str,
        cfg: &AppConfig,
    ) -> Result<(Box<dyn PeerStream>, String, String, TransportHandle), String> {
        let relay_addr = if relay_raw.contains(':') {
            relay_raw.to_string()
        } else {
            format!("{relay_raw}:{DEFAULT_RELAY_PORT}")
        };
        let mut ctrl = tokio::time::timeout(
            Duration::from_secs(6),
            TcpStream::connect(&relay_addr),
        )
        .await
        .map_err(|_| format!("Relay server {relay_addr} timed out"))?
        .map_err(|e| format!("Could not reach relay {relay_addr}: {e}"))?;
        tune_tcp_socket(&ctrl);
        let access_key = {
            let k = cfg.relay_key.trim();
            if k.is_empty() {
                None
            } else {
                Some(k.to_string())
            }
        };

        write_ctrl(
            &mut ctrl,
            &RelayMessage::ViewerLookup {
                code: code.to_string(),
                access_key,
            },
        )
        .await
        .map_err(|e| format!("Relay lookup send failed: {e}"))?;
        let ack = tokio::time::timeout(Duration::from_secs(6), read_ctrl(&mut ctrl))
            .await
            .map_err(|_| "Relay lookup timed out".to_string())?
            .map_err(|e| format!("Relay lookup failed: {e}"))?;

        match ack {
            RelayMessage::ViewerLookupAck {
                ok: true,
                host_public_addr,
                host_local_addrs,
                bridge_id,
                ..
            } => {
                // Happy-Eyeballs parallel race across direct candidates
                let mut candidates = host_local_addrs;
                if let Some(pa) = host_public_addr {
                    if !candidates.contains(&pa) {
                        candidates.push(pa);
                    }
                }
                if !candidates.is_empty() {
                    let mut join_set = tokio::task::JoinSet::new();
                    for cand in candidates {
                        join_set.spawn(async move { TcpStream::connect(&cand).await });
                    }
                    let race = tokio::time::timeout(Duration::from_millis(650), async {
                        while let Some(res) = join_set.join_next().await {
                            if let Ok(Ok(stream)) = res {
                                return Some(stream);
                            }
                        }
                        None
                    })
                    .await;
                    join_set.abort_all();
                    if let Ok(Some(stream)) = race {
                        tune_tcp_socket(&stream);
                        return Ok((
                            Box::new(stream),
                            code.to_string(),
                            "Direct P2P".into(),
                            TransportHandle::Tcp,
                        ));
                    }
                }

                // Seamlessly bridge encrypted bytes through custom relay
                let bid = bridge_id
                    .ok_or_else(|| "Relay did not provide bridge ID".to_string())?;
                let mut bridge = tokio::time::timeout(
                    Duration::from_secs(6),
                    TcpStream::connect(&relay_addr),
                )
                .await
                .map_err(|_| "Relay bridge timed out".to_string())?
                .map_err(|e| format!("Relay bridge connect failed: {e}"))?;
                tune_tcp_socket(&bridge);
                write_ctrl(
                    &mut bridge,
                    &RelayMessage::BridgeAttach {
                        role: "viewer".into(),
                        bridge_id: bid,
                        token: None,
                    },
                )
                .await
                .map_err(|e| e.to_string())?;
                match tokio::time::timeout(Duration::from_secs(15), read_ctrl(&mut bridge)).await {
                    Ok(Ok(RelayMessage::BridgeReady { .. })) => Ok((
                        Box::new(bridge),
                        code.to_string(),
                        "Relay E2EE".into(),
                        TransportHandle::Tcp,
                    )),
                    Ok(Ok(RelayMessage::BridgeError { error, .. })) => {
                        Err(format!("Relay bridge failed: {error}"))
                    }
                    _ => Err("Host did not join the relay bridge in time".into()),
                }
            }
            RelayMessage::ViewerLookupAck { error, .. } => {
                Err(error.unwrap_or_else(|| format!("Code {code} not found on relay")))
            }
            _ => Err("Unexpected response from relay server".into()),
        }
    }

    pub async fn disconnect(&self) {
        let mut guard = self.active.lock().await;
        if let Some(av) = guard.take() {
            av.disconnect.store(true, Ordering::SeqCst);
            let _ = av.out_tx.try_send(Message::Input(InputEvent::ReleaseAll));
            let _ = av.out_tx.try_send(Message::Disconnect {
                reason: "Viewer disconnected".into(),
            });
        }
    }

    pub async fn select_monitor(&self, index: u16) -> Result<(), String> {
        let mut guard = self.active.lock().await;
        let av = guard.as_mut().ok_or("No active session")?;
        av.dto.active_monitor = index;
        let dto = av.dto.clone();
        av.out_tx
            .send(Message::SelectMonitor { index })
            .await
            .map_err(|e| e.to_string())?;
        drop(guard);
        self.local_stream.send_clear().await;
        self.emit_state(dto).await;
        Ok(())
    }

    pub async fn set_quality(
        &self,
        preset: String,
        target_fps: u8,
        max_width: u16,
    ) -> Result<(), String> {
        let p = QualityPreset::parse_str(&preset);
        let guard = self.active.lock().await;
        let av = guard.as_ref().ok_or("No active session")?;
        av.out_tx
            .send(Message::SetQuality {
                preset: p,
                target_fps,
                max_width,
            })
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn request_keyframe(&self) -> Result<(), String> {
        let guard = self.active.lock().await;
        let av = guard.as_ref().ok_or("No active session")?;
        av.out_tx
            .send(Message::RequestKeyframe)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn set_privacy_curtain(&self, enabled: bool) -> Result<(), String> {
        let guard = self.active.lock().await;
        let av = guard.as_ref().ok_or("No active session")?;
        av.out_tx
            .send(Message::SetPrivacyCurtain { enabled })
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn send_shortcut(&self, shortcut: String) -> Result<(), String> {
        let tx = {
            let guard = self.active.lock().await;
            let av = guard.as_ref().ok_or("No active session")?;
            av.out_tx.clone()
        };
        let keys: Vec<(u16, bool)> = match shortcut.as_str() {
            "win" => vec![(0x5B, true)],
            "alt_tab" => vec![(0x12, false), (0x09, false)],
            "task_mgr" => vec![(0x11, false), (0x10, false), (0x1B, false)],
            "desktop" => vec![(0x5B, true), (0x44, false)],
            "lock" => vec![(0x5B, true), (0x4C, false)],
            "run" => vec![(0x5B, true), (0x52, false)],
            _ => return Err("Unknown shortcut".into()),
        };
        for &(vk, ext) in &keys {
            let _ = tx
                .send(Message::Input(InputEvent::Key {
                    vk,
                    scan: 0,
                    extended: ext,
                    down: true,
                }))
                .await;
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
        for &(vk, ext) in keys.iter().rev() {
            let _ = tx
                .send(Message::Input(InputEvent::Key {
                    vk,
                    scan: 0,
                    extended: ext,
                    down: false,
                }))
                .await;
        }
        Ok(())
    }

    pub async fn send_file(&self, file_path: String) -> Result<(), String> {
        let path = PathBuf::from(&file_path);
        let meta = tokio::fs::metadata(&path)
            .await
            .map_err(|e| format!("Cannot read file: {e}"))?;
        if !meta.is_file() {
            return Err("Selected path is not a file".into());
        }
        let total = meta.len();
        if total > 500 * 1024 * 1024 {
            return Err("File exceeds 500 MB limit".into());
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file.bin")
            .to_string();

        let (id, tx) = {
            let guard = self.active.lock().await;
            let av = guard.as_ref().ok_or("No active session")?;
            if av.out_tx.is_closed() {
                return Err("Session closed".into());
            }
            let id = av.next_file_id.fetch_add(1, Ordering::Relaxed);
            (id, av.out_tx.clone())
        };

        // Pre-hash file in streaming chunks
        let mut f = File::open(&path).await.map_err(|e| e.to_string())?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 128 * 1024];
        loop {
            let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let sha256: [u8; 32] = hasher.finalize().into();

        tx.send(Message::FileOffer {
            id,
            name: name.clone(),
            size: total,
            sha256,
        })
        .await
        .map_err(|e| e.to_string())?;

        let mut f = File::open(&path).await.map_err(|e| e.to_string())?;
        let mut offset = 0u64;
        loop {
            let n = f.read(&mut buf).await.map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            tx.send(Message::FileChunk {
                id,
                offset,
                data: buf[..n].to_vec(),
            })
            .await
            .map_err(|e| e.to_string())?;
            offset += n as u64;
            let _ = self.app.emit(
                "file-progress",
                FileTransferProgressDto {
                    id,
                    name: name.clone(),
                    sent: offset,
                    total,
                    status: "sending".into(),
                    message: None,
                },
            );
        }
        tx.send(Message::FileComplete { id })
            .await
            .map_err(|e| e.to_string())?;
        let _ = self.app.emit(
            "file-progress",
            FileTransferProgressDto {
                id,
                name,
                sent: total,
                total,
                status: "verifying".into(),
                message: None,
            },
        );
        Ok(())
    }
}
