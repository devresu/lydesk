use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const LYDESK_PROTO_VERSION: u16 = 1;
pub const MAX_PACKET_SIZE: usize = 32 * 1024 * 1024;
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;
pub const MAX_FILE_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_FILENAME_BYTES: usize = 255;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("Packet truncated")]
    Truncated,
    #[error("Packet exceeds maximum size ({0} bytes)")]
    TooLarge(usize),
    #[error("Unknown message tag: {0}")]
    UnknownTag(u8),
    #[error("Invalid UTF-8 string")]
    InvalidUtf8,
    #[error("Invalid enum value for {0}: {1}")]
    InvalidValue(&'static str, u8),
    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Trailing bytes in packet")]
    TrailingBytes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum QualityPreset {
    HighQuality = 0,
    Balanced = 1,
    Fastest = 2,
    Fast = 3,
}

impl QualityPreset {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::HighQuality),
            1 => Ok(Self::Balanced),
            2 => Ok(Self::Fastest),
            3 => Ok(Self::Fast),
            _ => Err(ProtocolError::InvalidValue("QualityPreset", v)),
        }
    }

    pub fn parse_str(s: &str) -> Self {
        match s {
            "fastest" | "bandwidth" => Self::Fastest,
            "fast" | "low_latency" => Self::Fast,
            "high_quality" | "ultra" => Self::HighQuality,
            _ => Self::Balanced,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::Fastest => "fastest",
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::HighQuality => "high_quality",
        }
    }

    pub fn jpeg_quality(self) -> u8 {
        match self {
            Self::HighQuality => 94,
            Self::Balanced => 86,
            Self::Fast => 78,
            Self::Fastest => 68,
        }
    }

    pub fn default_fps(self) -> u8 {
        match self {
            Self::Fastest => 0,
            Self::Fast => 144,
            Self::Balanced => 120,
            Self::HighQuality => 120,
        }
    }

    pub fn default_max_width(self) -> u16 {
        match self {
            Self::Fastest => 1600,
            Self::Fast => 0,
            Self::Balanced => 0,
            Self::HighQuality => 0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MonitorInfo {
    pub index: u16,
    pub name: String,
    pub width: u16,
    pub height: u16,
    pub x: i32,
    pub y: i32,
    pub primary: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum MouseButtonKind {
    Left = 0,
    Right = 1,
    Middle = 2,
    X1 = 3,
    X2 = 4,
}

impl MouseButtonKind {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0 => Ok(Self::Left),
            1 => Ok(Self::Right),
            2 => Ok(Self::Middle),
            3 => Ok(Self::X1),
            4 => Ok(Self::X2),
            _ => Err(ProtocolError::InvalidValue("MouseButtonKind", v)),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    MouseMove {
        x_norm: u16,
        y_norm: u16,
    },
    MouseButton {
        button: MouseButtonKind,
        down: bool,
        x_norm: u16,
        y_norm: u16,
    },
    MouseWheel {
        delta_x: i16,
        delta_y: i16,
    },
    Key {
        vk: u16,
        scan: u16,
        extended: bool,
        down: bool,
    },
    ReleaseAll,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorShape {
    pub width: u16,
    pub height: u16,
    pub hotspot_x: u16,
    pub hotspot_y: u16,
    /// Straight RGBA bytes (width * height * 4).
    pub rgba: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileData {
    Solid { r: u8, g: u8, b: u8 },
    /// Lossless RGB3 bytes (3 * w * h) compressed with `lz4_flex::compress_prepend_size`.
    Lz4Rgb(Vec<u8>),
    /// Raw RGB3 bytes (used on localhost bridge after viewer-side LZ4 decode).
    RawRgba(Vec<u8>),
    Jpeg(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedTile {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub data: TileData,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FramePayload {
    FullJpeg(Vec<u8>),
    Tiles(Vec<EncodedTile>),
    /// Low-latency Annex-B H.264 access unit (IDR keyframes always start with SPS + PPS + IDR).
    H264AnnexB(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedFrame {
    pub frame_id: u32,
    pub width: u16,
    pub height: u16,
    pub src_width: u16,
    pub src_height: u16,
    pub is_keyframe: bool,
    pub capture_us: u32,
    pub encode_us: u32,
    pub payload: FramePayload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    SessionAccepted {
        monitors: Vec<MonitorInfo>,
        active_monitor: u16,
        allow_control: bool,
        allow_clipboard: bool,
        allow_files: bool,
        host_name: String,
        codec_name: String,
        elevated_warning: bool,
    },
    SessionRejected {
        reason: String,
    },
    VideoFrame(EncodedFrame),
    FrameAck {
        frame_id: u32,
        decode_us: u32,
    },
    RequestKeyframe,
    SelectMonitor {
        index: u16,
    },
    SetQuality {
        preset: QualityPreset,
        target_fps: u8,
        max_width: u16,
    },
    CursorUpdate {
        x_norm: u16,
        y_norm: u16,
        visible: bool,
        shape_id: u32,
        shape: Option<CursorShape>,
    },
    Input(InputEvent),
    ClipboardText {
        text: String,
    },
    FileOffer {
        id: u64,
        name: String,
        size: u64,
        sha256: [u8; 32],
    },
    FileChunk {
        id: u64,
        offset: u64,
        data: Vec<u8>,
    },
    FileComplete {
        id: u64,
    },
    FileAck {
        id: u64,
        accepted: bool,
        saved_path: Option<String>,
        error: Option<String>,
    },
    PermissionsUpdate {
        allow_control: bool,
        allow_clipboard: bool,
        allow_files: bool,
    },
    Notice {
        text: String,
    },
    Ping {
        ts_us: u64,
    },
    Pong {
        ts_us: u64,
    },
    Disconnect {
        reason: String,
    },
    SetPrivacyCurtain {
        enabled: bool,
    },
    PrivacyCurtainState {
        active: bool,
        error: Option<String>,
    },
    /// Sent by viewer if WebCodecs H.264 decoder cannot decode the stream; host switches seamlessly to LYD1.
    DisableH264,
    /// Sent by host when active video codec changes mid-session.
    CodecChanged {
        codec_name: String,
    },
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        if self.buf.len().saturating_sub(self.pos) < n {
            return Err(ProtocolError::Truncated);
        }
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, ProtocolError> {
        Ok(self.u8()? != 0)
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn i16(&mut self) -> Result<i16, ProtocolError> {
        let b = self.take(2)?;
        Ok(i16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, ProtocolError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes(b.try_into().unwrap()))
    }

    fn bytes_u32(&mut self, max_len: usize) -> Result<Vec<u8>, ProtocolError> {
        let len = self.u32()? as usize;
        if len > max_len {
            return Err(ProtocolError::TooLarge(len));
        }
        Ok(self.take(len)?.to_vec())
    }

    fn string(&mut self, max_len: usize) -> Result<String, ProtocolError> {
        let bytes = self.bytes_u32(max_len)?;
        String::from_utf8(bytes).map_err(|_| ProtocolError::InvalidUtf8)
    }

    fn opt_string(&mut self, max_len: usize) -> Result<Option<String>, ProtocolError> {
        if self.bool()? {
            Ok(Some(self.string(max_len)?))
        } else {
            Ok(None)
        }
    }

    fn finish(&self) -> Result<(), ProtocolError> {
        if self.pos != self.buf.len() {
            return Err(ProtocolError::TrailingBytes);
        }
        Ok(())
    }
}

fn push_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn push_string(out: &mut Vec<u8>, s: &str) {
    push_bytes(out, s.as_bytes());
}

fn push_opt_string(out: &mut Vec<u8>, s: &Option<String>) {
    match s {
        Some(v) => {
            out.push(1);
            push_string(out, v);
        }
        None => out.push(0),
    }
}

impl Message {
    pub fn encode(&self) -> Result<Vec<u8>, ProtocolError> {
        let mut out = Vec::with_capacity(64);
        match self {
            Message::SessionAccepted {
                monitors,
                active_monitor,
                allow_control,
                allow_clipboard,
                allow_files,
                host_name,
                codec_name,
                elevated_warning,
            } => {
                out.push(1);
                let json = serde_json::to_vec(monitors)?;
                push_bytes(&mut out, &json);
                out.extend_from_slice(&active_monitor.to_le_bytes());
                out.push(u8::from(*allow_control));
                out.push(u8::from(*allow_clipboard));
                out.push(u8::from(*allow_files));
                push_string(&mut out, host_name);
                push_string(&mut out, codec_name);
                out.push(u8::from(*elevated_warning));
            }
            Message::SessionRejected { reason } => {
                out.push(2);
                push_string(&mut out, reason);
            }
            Message::VideoFrame(frame) => {
                out.push(3);
                out.extend_from_slice(&frame.frame_id.to_le_bytes());
                out.extend_from_slice(&frame.width.to_le_bytes());
                out.extend_from_slice(&frame.height.to_le_bytes());
                out.extend_from_slice(&frame.src_width.to_le_bytes());
                out.extend_from_slice(&frame.src_height.to_le_bytes());
                out.push(u8::from(frame.is_keyframe));
                out.extend_from_slice(&frame.capture_us.to_le_bytes());
                out.extend_from_slice(&frame.encode_us.to_le_bytes());
                match &frame.payload {
                    FramePayload::FullJpeg(data) => {
                        out.push(0);
                        push_bytes(&mut out, data);
                    }
                    FramePayload::Tiles(tiles) => {
                        out.push(1);
                        out.extend_from_slice(&(tiles.len() as u32).to_le_bytes());
                        for t in tiles {
                            out.extend_from_slice(&t.x.to_le_bytes());
                            out.extend_from_slice(&t.y.to_le_bytes());
                            out.extend_from_slice(&t.w.to_le_bytes());
                            out.extend_from_slice(&t.h.to_le_bytes());
                            match &t.data {
                                TileData::Solid { r, g, b } => {
                                    out.push(0);
                                    out.extend_from_slice(&[*r, *g, *b]);
                                }
                                TileData::Lz4Rgb(bytes) => {
                                    out.push(1);
                                    push_bytes(&mut out, bytes);
                                }
                                TileData::RawRgba(bytes) => {
                                    out.push(2);
                                    push_bytes(&mut out, bytes);
                                }
                                TileData::Jpeg(bytes) => {
                                    out.push(3);
                                    push_bytes(&mut out, bytes);
                                }
                            }
                        }
                    }
                    FramePayload::H264AnnexB(data) => {
                        out.push(2);
                        push_bytes(&mut out, data);
                    }
                }
            }
            Message::FrameAck { frame_id, decode_us } => {
                out.push(4);
                out.extend_from_slice(&frame_id.to_le_bytes());
                out.extend_from_slice(&decode_us.to_le_bytes());
            }
            Message::RequestKeyframe => out.push(5),
            Message::SelectMonitor { index } => {
                out.push(6);
                out.extend_from_slice(&index.to_le_bytes());
            }
            Message::SetQuality {
                preset,
                target_fps,
                max_width,
            } => {
                out.push(7);
                out.push(*preset as u8);
                out.push(*target_fps);
                out.extend_from_slice(&max_width.to_le_bytes());
            }
            Message::CursorUpdate {
                x_norm,
                y_norm,
                visible,
                shape_id,
                shape,
            } => {
                out.push(8);
                out.extend_from_slice(&x_norm.to_le_bytes());
                out.extend_from_slice(&y_norm.to_le_bytes());
                out.push(u8::from(*visible));
                out.extend_from_slice(&shape_id.to_le_bytes());
                match shape {
                    Some(s) => {
                        out.push(1);
                        out.extend_from_slice(&s.width.to_le_bytes());
                        out.extend_from_slice(&s.height.to_le_bytes());
                        out.extend_from_slice(&s.hotspot_x.to_le_bytes());
                        out.extend_from_slice(&s.hotspot_y.to_le_bytes());
                        push_bytes(&mut out, &s.rgba);
                    }
                    None => out.push(0),
                }
            }
            Message::Input(ev) => {
                out.push(9);
                match ev {
                    InputEvent::MouseMove { x_norm, y_norm } => {
                        out.push(0);
                        out.extend_from_slice(&x_norm.to_le_bytes());
                        out.extend_from_slice(&y_norm.to_le_bytes());
                    }
                    InputEvent::MouseButton {
                        button,
                        down,
                        x_norm,
                        y_norm,
                    } => {
                        out.push(1);
                        out.push(*button as u8);
                        out.push(u8::from(*down));
                        out.extend_from_slice(&x_norm.to_le_bytes());
                        out.extend_from_slice(&y_norm.to_le_bytes());
                    }
                    InputEvent::MouseWheel { delta_x, delta_y } => {
                        out.push(2);
                        out.extend_from_slice(&delta_x.to_le_bytes());
                        out.extend_from_slice(&delta_y.to_le_bytes());
                    }
                    InputEvent::Key {
                        vk,
                        scan,
                        extended,
                        down,
                    } => {
                        out.push(3);
                        out.extend_from_slice(&vk.to_le_bytes());
                        out.extend_from_slice(&scan.to_le_bytes());
                        out.push(u8::from(*extended));
                        out.push(u8::from(*down));
                    }
                    InputEvent::ReleaseAll => out.push(4),
                }
            }
            Message::ClipboardText { text } => {
                out.push(10);
                if text.len() > MAX_CLIPBOARD_BYTES {
                    return Err(ProtocolError::TooLarge(text.len()));
                }
                push_string(&mut out, text);
            }
            Message::FileOffer {
                id,
                name,
                size,
                sha256,
            } => {
                out.push(11);
                out.extend_from_slice(&id.to_le_bytes());
                push_string(&mut out, name);
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(sha256);
            }
            Message::FileChunk { id, offset, data } => {
                out.push(12);
                if data.len() > MAX_FILE_CHUNK_BYTES {
                    return Err(ProtocolError::TooLarge(data.len()));
                }
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&offset.to_le_bytes());
                push_bytes(&mut out, data);
            }
            Message::FileComplete { id } => {
                out.push(13);
                out.extend_from_slice(&id.to_le_bytes());
            }
            Message::FileAck {
                id,
                accepted,
                saved_path,
                error,
            } => {
                out.push(14);
                out.extend_from_slice(&id.to_le_bytes());
                out.push(u8::from(*accepted));
                push_opt_string(&mut out, saved_path);
                push_opt_string(&mut out, error);
            }
            Message::PermissionsUpdate {
                allow_control,
                allow_clipboard,
                allow_files,
            } => {
                out.push(15);
                out.push(u8::from(*allow_control));
                out.push(u8::from(*allow_clipboard));
                out.push(u8::from(*allow_files));
            }
            Message::Notice { text } => {
                out.push(16);
                push_string(&mut out, text);
            }
            Message::Ping { ts_us } => {
                out.push(17);
                out.extend_from_slice(&ts_us.to_le_bytes());
            }
            Message::Pong { ts_us } => {
                out.push(18);
                out.extend_from_slice(&ts_us.to_le_bytes());
            }
            Message::Disconnect { reason } => {
                out.push(19);
                push_string(&mut out, reason);
            }
            Message::SetPrivacyCurtain { enabled } => {
                out.push(20);
                out.push(u8::from(*enabled));
            }
            Message::PrivacyCurtainState { active, error } => {
                out.push(21);
                out.push(u8::from(*active));
                push_opt_string(&mut out, error);
            }
            Message::DisableH264 => out.push(22),
            Message::CodecChanged { codec_name } => {
                out.push(23);
                push_string(&mut out, codec_name);
            }
        }
        if out.len() > MAX_PACKET_SIZE {
            return Err(ProtocolError::TooLarge(out.len()));
        }
        Ok(out)
    }

    pub fn decode(buf: &[u8]) -> Result<Self, ProtocolError> {
        if buf.len() > MAX_PACKET_SIZE {
            return Err(ProtocolError::TooLarge(buf.len()));
        }
        let mut r = Reader::new(buf);
        let tag = r.u8()?;
        let msg = match tag {
            1 => {
                let json = r.bytes_u32(64 * 1024)?;
                let monitors: Vec<MonitorInfo> = serde_json::from_slice(&json)?;
                let active_monitor = r.u16()?;
                let allow_control = r.bool()?;
                let allow_clipboard = r.bool()?;
                let allow_files = r.bool()?;
                let host_name = r.string(256)?;
                let codec_name = r.string(64)?;
                let elevated_warning = r.bool()?;
                Message::SessionAccepted {
                    monitors,
                    active_monitor,
                    allow_control,
                    allow_clipboard,
                    allow_files,
                    host_name,
                    codec_name,
                    elevated_warning,
                }
            }
            2 => Message::SessionRejected {
                reason: r.string(1024)?,
            },
            3 => {
                let frame_id = r.u32()?;
                let width = r.u16()?;
                let height = r.u16()?;
                let src_width = r.u16()?;
                let src_height = r.u16()?;
                let is_keyframe = r.bool()?;
                let capture_us = r.u32()?;
                let encode_us = r.u32()?;
                let kind = r.u8()?;
                let payload = match kind {
                    0 => FramePayload::FullJpeg(r.bytes_u32(MAX_PACKET_SIZE - 64)?),
                    1 => {
                        let count = r.u32()? as usize;
                        if count > 20_000 {
                            return Err(ProtocolError::TooLarge(count));
                        }
                        let mut tiles = Vec::with_capacity(count);
                        for _ in 0..count {
                            let x = r.u16()?;
                            let y = r.u16()?;
                            let w = r.u16()?;
                            let h = r.u16()?;
                            let dk = r.u8()?;
                            let data = match dk {
                                0 => TileData::Solid {
                                    r: r.u8()?,
                                    g: r.u8()?,
                                    b: r.u8()?,
                                },
                                1 => TileData::Lz4Rgb(r.bytes_u32(512 * 1024)?),
                                2 => TileData::RawRgba(r.bytes_u32(1024 * 1024)?),
                                3 => TileData::Jpeg(r.bytes_u32(512 * 1024)?),
                                _ => return Err(ProtocolError::InvalidValue("TileData", dk)),
                            };
                            tiles.push(EncodedTile { x, y, w, h, data });
                        }
                        FramePayload::Tiles(tiles)
                    }
                    2 => FramePayload::H264AnnexB(r.bytes_u32(MAX_PACKET_SIZE - 64)?),
                    _ => return Err(ProtocolError::InvalidValue("FramePayload", kind)),
                };
                Message::VideoFrame(EncodedFrame {
                    frame_id,
                    width,
                    height,
                    src_width,
                    src_height,
                    is_keyframe,
                    capture_us,
                    encode_us,
                    payload,
                })
            }
            4 => Message::FrameAck {
                frame_id: r.u32()?,
                decode_us: r.u32()?,
            },
            5 => Message::RequestKeyframe,
            6 => Message::SelectMonitor { index: r.u16()? },
            7 => Message::SetQuality {
                preset: QualityPreset::from_u8(r.u8()?)?,
                target_fps: r.u8()?,
                max_width: r.u16()?,
            },
            8 => {
                let x_norm = r.u16()?;
                let y_norm = r.u16()?;
                let visible = r.bool()?;
                let shape_id = r.u32()?;
                let shape = if r.bool()? {
                    let width = r.u16()?;
                    let height = r.u16()?;
                    let hotspot_x = r.u16()?;
                    let hotspot_y = r.u16()?;
                    let rgba = r.bytes_u32(1024 * 1024)?;
                    let expected = (width as usize) * (height as usize) * 4;
                    if rgba.len() != expected {
                        return Err(ProtocolError::InvalidValue("CursorShape.rgba", 0));
                    }
                    Some(CursorShape {
                        width,
                        height,
                        hotspot_x,
                        hotspot_y,
                        rgba,
                    })
                } else {
                    None
                };
                Message::CursorUpdate {
                    x_norm,
                    y_norm,
                    visible,
                    shape_id,
                    shape,
                }
            }
            9 => {
                let it = r.u8()?;
                let ev = match it {
                    0 => InputEvent::MouseMove {
                        x_norm: r.u16()?,
                        y_norm: r.u16()?,
                    },
                    1 => InputEvent::MouseButton {
                        button: MouseButtonKind::from_u8(r.u8()?)?,
                        down: r.bool()?,
                        x_norm: r.u16()?,
                        y_norm: r.u16()?,
                    },
                    2 => InputEvent::MouseWheel {
                        delta_x: r.i16()?,
                        delta_y: r.i16()?,
                    },
                    3 => InputEvent::Key {
                        vk: r.u16()?,
                        scan: r.u16()?,
                        extended: r.bool()?,
                        down: r.bool()?,
                    },
                    4 => InputEvent::ReleaseAll,
                    _ => return Err(ProtocolError::InvalidValue("InputEvent", it)),
                };
                Message::Input(ev)
            }
            10 => Message::ClipboardText {
                text: r.string(MAX_CLIPBOARD_BYTES)?,
            },
            11 => {
                let id = r.u64()?;
                let name = r.string(MAX_FILENAME_BYTES)?;
                let size = r.u64()?;
                let sha_slice = r.take(32)?;
                let mut sha256 = [0u8; 32];
                sha256.copy_from_slice(sha_slice);
                Message::FileOffer {
                    id,
                    name,
                    size,
                    sha256,
                }
            }
            12 => Message::FileChunk {
                id: r.u64()?,
                offset: r.u64()?,
                data: r.bytes_u32(MAX_FILE_CHUNK_BYTES)?,
            },
            13 => Message::FileComplete { id: r.u64()? },
            14 => Message::FileAck {
                id: r.u64()?,
                accepted: r.bool()?,
                saved_path: r.opt_string(1024)?,
                error: r.opt_string(1024)?,
            },
            15 => Message::PermissionsUpdate {
                allow_control: r.bool()?,
                allow_clipboard: r.bool()?,
                allow_files: r.bool()?,
            },
            16 => Message::Notice {
                text: r.string(1024)?,
            },
            17 => Message::Ping { ts_us: r.u64()? },
            18 => Message::Pong { ts_us: r.u64()? },
            19 => Message::Disconnect {
                reason: r.string(1024)?,
            },
            20 => Message::SetPrivacyCurtain { enabled: r.bool()? },
            21 => Message::PrivacyCurtainState {
                active: r.bool()?,
                error: r.opt_string(1024)?,
            },
            22 => Message::DisableH264,
            23 => Message::CodecChanged {
                codec_name: r.string(64)?,
            },
            _ => return Err(ProtocolError::UnknownTag(tag)),
        };
        r.finish()?;
        Ok(msg)
    }
}

/// Sanitizes a remote filename to prevent path traversal (`..`, slashes, reserved Windows chars).
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("file");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "received_file.bin".to_string()
    } else if trimmed.len() > 200 {
        trimmed.chars().take(200).collect()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_messages() {
        let msgs = vec![
            Message::SessionAccepted {
                monitors: vec![MonitorInfo {
                    index: 0,
                    name: "Primary".into(),
                    width: 1920,
                    height: 1080,
                    x: 0,
                    y: 0,
                    primary: true,
                }],
                active_monitor: 0,
                allow_control: true,
                allow_clipboard: true,
                allow_files: true,
                host_name: "DESKTOP".into(),
                codec_name: "LYD1 Hybrid".into(),
                elevated_warning: false,
            },
            Message::VideoFrame(EncodedFrame {
                frame_id: 42,
                width: 1920,
                height: 1080,
                src_width: 1920,
                src_height: 1080,
                is_keyframe: false,
                capture_us: 1200,
                encode_us: 800,
                payload: FramePayload::Tiles(vec![
                    EncodedTile {
                        x: 0,
                        y: 0,
                        w: 64,
                        h: 64,
                        data: TileData::Solid { r: 9, g: 9, b: 11 },
                    },
                    EncodedTile {
                        x: 64,
                        y: 0,
                        w: 64,
                        h: 64,
                        data: TileData::Lz4Rgb(vec![1, 2, 3, 4]),
                    },
                ]),
            }),
            Message::Input(InputEvent::Key {
                vk: 0x41,
                scan: 0x1E,
                extended: false,
                down: true,
            }),
            Message::ClipboardText {
                text: "hello world 🌍".into(),
            },
            Message::FileOffer {
                id: 7,
                name: "test.png".into(),
                size: 1234,
                sha256: [9u8; 32],
            },
            Message::Ping { ts_us: 999999 },
            Message::SetPrivacyCurtain { enabled: true },
            Message::PrivacyCurtainState {
                active: false,
                error: Some("unsupported".into()),
            },
            Message::VideoFrame(EncodedFrame {
                frame_id: 99,
                width: 1920,
                height: 1080,
                src_width: 1920,
                src_height: 1080,
                is_keyframe: true,
                capture_us: 400,
                encode_us: 1500,
                payload: FramePayload::H264AnnexB(vec![0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28]),
            }),
            Message::DisableH264,
            Message::CodecChanged {
                codec_name: "H.264 GPU".into(),
            },
        ];
        for m in msgs {
            let enc = m.encode().unwrap();
            let dec = Message::decode(&enc).unwrap();
            assert_eq!(m, dec);
        }
    }

    #[test]
    fn sanitize_blocks_traversal() {
        assert_eq!(sanitize_filename("../../evil.exe"), "evil.exe");
        assert_eq!(sanitize_filename("C:\\Windows\\System32\\a:b*.txt"), "ab.txt");
        assert_eq!(sanitize_filename(".."), "received_file.bin");
    }
}
