use futures_util::{SinkExt, StreamExt};
use lydesk_core::{
    decode_lz4_rgb_to_rgba, CursorShape, EncodedFrame, FramePayload, InputEvent, MouseButtonKind,
    TileData,
};
use rand::rngs::OsRng;
use rand::RngCore;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, Mutex, Notify};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message as WsMessage;

/// Reverse events arriving over the loopback binary WebSocket from the viewer `<canvas>`.
#[derive(Debug)]
pub enum UiStreamEvent {
    Input(InputEvent),
    FrameAck {
        #[allow(dead_code)]
        frame_id: u32,
        decode_us: u32,
    },
    RequestKeyframe,
    DisableH264,
}

const MAX_LOCAL_FRAMES: usize = 24;

/// Ordered FIFO frame queue + prioritized control queue.
/// Never silently overwrites intermediate delta `Tiles` frames (which caused stale/black blocks).
/// Keyframes safely drop older queued frames; rare overflows request a fresh keyframe from the host.
#[derive(Default)]
struct OutboundMailbox {
    controls: VecDeque<Vec<u8>>,
    frames: VecDeque<Vec<u8>>,
    latest_cursor: Option<Vec<u8>>,
}

struct MailboxHandle {
    queue: Mutex<OutboundMailbox>,
    notify: Notify,
}

impl MailboxHandle {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::new(OutboundMailbox::default()),
            notify: Notify::new(),
        })
    }

    async fn push_control(&self, bytes: Vec<u8>) {
        let mut q = self.queue.lock().await;
        if q.controls.len() >= 16 {
            q.controls.pop_front();
        }
        q.controls.push_back(bytes);
        drop(q);
        self.notify.notify_one();
    }

    async fn push_frame(&self, bytes: Vec<u8>, is_key: bool) -> Result<(), String> {
        let mut q = self.queue.lock().await;
        if is_key {
            q.frames.clear();
            q.frames.push_back(bytes);
        } else if q.frames.len() >= MAX_LOCAL_FRAMES {
            q.frames.clear();
            drop(q);
            return Err("Local stream queue overflow — requesting keyframe".into());
        } else {
            q.frames.push_back(bytes);
        }
        drop(q);
        self.notify.notify_one();
        Ok(())
    }

    async fn set_cursor(&self, bytes: Vec<u8>) {
        let mut q = self.queue.lock().await;
        q.latest_cursor = Some(bytes);
        drop(q);
        self.notify.notify_one();
    }

    async fn pop_next(&self) -> Vec<u8> {
        loop {
            let notified = self.notify.notified();
            {
                let mut q = self.queue.lock().await;
                if let Some(ctrl) = q.controls.pop_front() {
                    return ctrl;
                }
                if let Some(frame) = q.frames.pop_front() {
                    return frame;
                }
                if let Some(cur) = q.latest_cursor.take() {
                    return cur;
                }
            }
            notified.await;
        }
    }
}

/// Authenticated localhost (`127.0.0.1:0`) binary WebSocket server bridging the Rust viewer
/// engine directly to the WebView `<canvas>` without JSON serialization or queue lag.
#[derive(Clone)]
pub struct LocalStreamServer {
    pub port: u16,
    pub token: String,
    out_slot: Arc<Mutex<Option<Arc<MailboxHandle>>>>,
    in_tx: Arc<Mutex<Option<mpsc::UnboundedSender<UiStreamEvent>>>>,
}

impl LocalStreamServer {
    pub async fn start() -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| format!("Failed to bind local stream bridge: {e}"))?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let mut tok = [0u8; 24];
        OsRng.fill_bytes(&mut tok);
        let token = hex::encode(tok);

        let server = Self {
            port,
            token: token.clone(),
            out_slot: Arc::new(Mutex::new(None)),
            in_tx: Arc::new(Mutex::new(None)),
        };

        let srv_clone = server.clone();
        tokio::spawn(async move {
            loop {
                let Ok((tcp, _)) = listener.accept().await else {
                    break;
                };
                let _ = tcp.set_nodelay(true);
                let expected = token.clone();
                let out_slot = srv_clone.out_slot.clone();
                let in_slot = srv_clone.in_tx.clone();

                tokio::spawn(async move {
                    let expected_query = format!("token={expected}");
                    let ws_res = accept_hdr_async(tcp, |req: &Request, resp: Response| {
                        let query = req.uri().query().unwrap_or("");
                        if query == expected_query {
                            Ok(resp)
                        } else {
                            let mut err = ErrorResponse::new(Some("Unauthorized".into()));
                            *err.status_mut() = StatusCode::UNAUTHORIZED;
                            Err(err)
                        }
                    })
                    .await;

                    let Ok(ws) = ws_res else {
                        return;
                    };
                    let (mut ws_sink, mut ws_stream) = ws.split();
                    let mailbox = MailboxHandle::new();
                    *out_slot.lock().await = Some(mailbox.clone());

                    let writer_mb = mailbox.clone();
                    let writer = tokio::spawn(async move {
                        loop {
                            let bytes = writer_mb.pop_next().await;
                            if ws_sink.send(WsMessage::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                    });

                    while let Some(Ok(msg)) = ws_stream.next().await {
                        if let WsMessage::Binary(bytes) = msg {
                            if let Some(ev) = parse_ui_binary(&bytes) {
                                if let Some(sender) = in_slot.lock().await.as_ref() {
                                    let _ = sender.send(ev);
                                }
                            }
                        }
                    }

                    writer.abort();
                    let mut guard = out_slot.lock().await;
                    *guard = None;
                });
            }
        });

        Ok(server)
    }

    pub async fn set_input_sink(&self, sink: Option<mpsc::UnboundedSender<UiStreamEvent>>) {
        *self.in_tx.lock().await = sink;
    }

    pub async fn send_clear(&self) {
        if let Some(mb) = self.out_slot.lock().await.clone() {
            mb.push_control(vec![0x04]).await;
        }
    }

    pub async fn send_cursor(
        &self,
        x_norm: u16,
        y_norm: u16,
        visible: bool,
        shape_id: u32,
        shape: Option<&CursorShape>,
    ) {
        let mut buf = Vec::with_capacity(shape.map(|s| 24 + s.rgba.len()).unwrap_or(12));
        buf.push(0x03);
        buf.extend_from_slice(&x_norm.to_le_bytes());
        buf.extend_from_slice(&y_norm.to_le_bytes());
        buf.push(u8::from(visible));
        buf.extend_from_slice(&shape_id.to_le_bytes());
        match shape {
            Some(s) => {
                buf.push(1);
                buf.extend_from_slice(&s.width.to_le_bytes());
                buf.extend_from_slice(&s.height.to_le_bytes());
                buf.extend_from_slice(&s.hotspot_x.to_le_bytes());
                buf.extend_from_slice(&s.hotspot_y.to_le_bytes());
                buf.extend_from_slice(&(s.rgba.len() as u32).to_le_bytes());
                buf.extend_from_slice(&s.rgba);
            }
            None => buf.push(0),
        }
        if let Some(mb) = self.out_slot.lock().await.clone() {
            if shape.is_some() {
                mb.push_control(buf).await;
            } else {
                mb.set_cursor(buf).await;
            }
        }
    }

    /// Converts an encrypted network frame into a zero-JSON loopback binary packet.
    /// LZ4 tiles are decompressed here in native Rust and placed in a 1-slot latest-wins mailbox.
    pub async fn send_frame(&self, frame: EncodedFrame) -> Result<(), String> {
        let mb = self.out_slot.lock().await.clone();
        let Some(mb) = mb else {
            return Ok(());
        };
        let is_key = frame.is_keyframe;
        let packet = match frame.payload {
            FramePayload::FullJpeg(jpeg) => {
                let mut buf = Vec::with_capacity(13 + jpeg.len());
                buf.push(0x01);
                buf.extend_from_slice(&frame.frame_id.to_le_bytes());
                buf.extend_from_slice(&frame.width.to_le_bytes());
                buf.extend_from_slice(&frame.height.to_le_bytes());
                buf.extend_from_slice(&frame.src_width.to_le_bytes());
                buf.extend_from_slice(&frame.src_height.to_le_bytes());
                buf.extend_from_slice(&jpeg);
                buf
            }
            FramePayload::Tiles(tiles) => {
                let mut buf = Vec::with_capacity(18 + tiles.len() * 64);
                buf.push(0x02);
                buf.extend_from_slice(&frame.frame_id.to_le_bytes());
                buf.extend_from_slice(&frame.width.to_le_bytes());
                buf.extend_from_slice(&frame.height.to_le_bytes());
                buf.extend_from_slice(&frame.src_width.to_le_bytes());
                buf.extend_from_slice(&frame.src_height.to_le_bytes());
                buf.extend_from_slice(&(tiles.len() as u32).to_le_bytes());
                buf.push(u8::from(is_key)); // offset 17: flags (bit 0 = full keyframe)
                for t in tiles {
                    buf.extend_from_slice(&t.x.to_le_bytes());
                    buf.extend_from_slice(&t.y.to_le_bytes());
                    buf.extend_from_slice(&t.w.to_le_bytes());
                    buf.extend_from_slice(&t.h.to_le_bytes());
                    match t.data {
                        TileData::Solid { r, g, b } => {
                            buf.push(0);
                            buf.extend_from_slice(&[r, g, b]);
                        }
                        TileData::Lz4Rgb(compressed) => {
                            let rgba = decode_lz4_rgb_to_rgba(
                                &compressed,
                                t.w as usize,
                                t.h as usize,
                            )
                            .map_err(|e| e.to_string())?;
                            buf.push(1);
                            buf.extend_from_slice(&(rgba.len() as u32).to_le_bytes());
                            buf.extend_from_slice(&rgba);
                        }
                        TileData::RawRgba(rgba) => {
                            buf.push(1);
                            buf.extend_from_slice(&(rgba.len() as u32).to_le_bytes());
                            buf.extend_from_slice(&rgba);
                        }
                        TileData::Jpeg(jpeg) => {
                            buf.push(2);
                            buf.extend_from_slice(&(jpeg.len() as u32).to_le_bytes());
                            buf.extend_from_slice(&jpeg);
                        }
                    }
                }
                buf
            }
            FramePayload::H264AnnexB(annex_b) => {
                let mut buf = Vec::with_capacity(14 + annex_b.len());
                buf.push(0x05);
                buf.extend_from_slice(&frame.frame_id.to_le_bytes());
                buf.extend_from_slice(&frame.width.to_le_bytes());
                buf.extend_from_slice(&frame.height.to_le_bytes());
                buf.extend_from_slice(&frame.src_width.to_le_bytes());
                buf.extend_from_slice(&frame.src_height.to_le_bytes());
                buf.push(u8::from(is_key)); // offset 13: flags (bit 0 = IDR keyframe)
                buf.extend_from_slice(&annex_b);
                buf
            }
        };
        mb.push_frame(packet, is_key).await?;
        Ok(())
    }
}

fn parse_ui_binary(buf: &[u8]) -> Option<UiStreamEvent> {
    let tag = *buf.first()?;
    match tag {
        0x10 if buf.len() == 5 => Some(UiStreamEvent::Input(InputEvent::MouseMove {
            x_norm: u16::from_le_bytes([buf[1], buf[2]]),
            y_norm: u16::from_le_bytes([buf[3], buf[4]]),
        })),
        0x11 if buf.len() == 7 => {
            let btn = MouseButtonKind::from_u8(buf[1]).ok()?;
            Some(UiStreamEvent::Input(InputEvent::MouseButton {
                button: btn,
                down: buf[2] != 0,
                x_norm: u16::from_le_bytes([buf[3], buf[4]]),
                y_norm: u16::from_le_bytes([buf[5], buf[6]]),
            }))
        }
        0x12 if buf.len() == 5 => Some(UiStreamEvent::Input(InputEvent::MouseWheel {
            delta_x: i16::from_le_bytes([buf[1], buf[2]]),
            delta_y: i16::from_le_bytes([buf[3], buf[4]]),
        })),
        0x13 if buf.len() == 7 => Some(UiStreamEvent::Input(InputEvent::Key {
            vk: u16::from_le_bytes([buf[1], buf[2]]),
            scan: u16::from_le_bytes([buf[3], buf[4]]),
            extended: buf[5] != 0,
            down: buf[6] != 0,
        })),
        0x14 => Some(UiStreamEvent::Input(InputEvent::ReleaseAll)),
        0x15 if buf.len() == 9 => Some(UiStreamEvent::FrameAck {
            frame_id: u32::from_le_bytes([buf[1], buf[2], buf[3], buf[4]]),
            decode_us: u32::from_le_bytes([buf[5], buf[6], buf[7], buf[8]]),
        }),
        0x16 => Some(UiStreamEvent::RequestKeyframe),
        0x17 => Some(UiStreamEvent::DisableH264),
        _ => None,
    }
}
