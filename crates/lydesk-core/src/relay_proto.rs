use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_RELAY_CTRL_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum RelayMessage {
    HostRegister {
        code: String,
        token: String,
        name: String,
        host_port: u16,
        local_addrs: Vec<String>,
    },
    HostRegisterAck {
        ok: bool,
        public_addr: String,
        error: Option<String>,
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
    Ping,
    Pong,
}

pub async fn write_ctrl<W: AsyncWrite + Unpin>(writer: &mut W, msg: &RelayMessage) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(msg)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if bytes.len() > MAX_RELAY_CTRL_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "relay control message too large",
        ));
    }
    writer.write_all(&(bytes.len() as u32).to_le_bytes()).await?;
    writer.write_all(&bytes).await?;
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
