use serde::{Deserialize, Serialize};
use socket2::{SockRef, TcpKeepalive};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub const MAX_RELAY_CTRL_BYTES: usize = 16 * 1024;
/// 8 MB TCP socket buffers saturate high-bitrate, high-FPS streams across cross-country WAN links.
pub const RELAY_TCP_BUFFER_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_RELAY_HEALTH_PORT: u16 = 47923;

/// Tunes a TCP stream for minimal ping and maximum throughput during remote desktop streaming.
pub fn tune_tcp_socket(stream: &TcpStream) {
    let _ = stream.set_nodelay(true);
    let sock = SockRef::from(stream);
    let _ = sock.set_send_buffer_size(RELAY_TCP_BUFFER_BYTES);
    let _ = sock.set_recv_buffer_size(RELAY_TCP_BUFFER_BYTES);
    // Mark interactive low-latency traffic with DSCP EF (0xB8 = 46 << 2) for QoS prioritization
    let _ = sock.set_tos(0xB8);
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(15))
        .with_interval(Duration::from_secs(5));
    let _ = sock.set_tcp_keepalive(&keepalive);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelayStats {
    pub version: String,
    pub uptime_secs: u64,
    pub online_hosts: usize,
    pub pending_bridges: usize,
    pub active_bridges: u64,
    pub total_sessions: u64,
    pub total_bytes_relayed: u64,
    pub rejected_rate_limited: u64,
    pub rejected_auth: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum RelayMessage {
    HostRegister {
        code: String,
        token: String,
        name: String,
        host_port: u16,
        local_addrs: Vec<String>,
        #[serde(default)]
        access_key: Option<String>,
    },
    HostRegisterAck {
        ok: bool,
        public_addr: String,
        error: Option<String>,
        #[serde(default)]
        code_collision: bool,
    },
    HostUnregister {
        code: String,
        token: String,
    },
    HostHeartbeat {
        code: String,
        token: String,
    },
    HostHeartbeatAck {
        ok: bool,
    },
    ViewerLookup {
        code: String,
        #[serde(default)]
        access_key: Option<String>,
    },
    ViewerLookupAck {
        ok: bool,
        host_name: Option<String>,
        host_public_addr: Option<String>,
        host_local_addrs: Vec<String>,
        bridge_id: Option<String>,
        error: Option<String>,
    },
    HostBridgeRequest {
        bridge_id: String,
        viewer_public_addr: String,
    },
    BridgeAttach {
        role: String,
        bridge_id: String,
        token: Option<String>,
    },
    BridgeReady {
        bridge_id: String,
    },
    BridgeError {
        bridge_id: String,
        error: String,
    },
    StatsRequest,
    StatsResponse(RelayStats),
    Ping,
    Pong,
}

pub async fn write_ctrl<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &RelayMessage,
) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(msg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if bytes.len() > MAX_RELAY_CTRL_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "relay control message too large",
        ));
    }
    let mut wire = Vec::with_capacity(4 + bytes.len());
    wire.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    wire.extend_from_slice(&bytes);
    writer.write_all(&wire).await?;
    writer.flush().await
}

pub async fn read_ctrl<R: AsyncRead + Unpin>(reader: &mut R) -> std::io::Result<RelayMessage> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > MAX_RELAY_CTRL_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid relay control frame size",
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    serde_json::from_slice(&buf)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}
