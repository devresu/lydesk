//! Serverless global P2P transport powered by Iroh (QUIC + UDP hole punching + port-443 HTTPS relay fallback).
//!
//! When direct UDP succeeds (most home/office networks), packets fly directly PC-to-PC with minimal RTT.
//! When a strict firewall or symmetric NAT blocks direct UDP, Iroh automatically stays connected through
//! its TLS/HTTPS port-443 relays and keeps trying to upgrade to direct P2P in the background.

use iroh::endpoint::{
    presets, AckFrequencyConfig, Connection, IdleTimeout, MtuDiscoveryConfig,
    QuicTransportConfig, VarInt,
};
use iroh::{Endpoint, EndpointAddr};
use noq_proto::congestion::Bbr3Config;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite, Join};

pub const LYDESK_ALPN: &[u8] = b"lydesk/1";

pub type P2pBiStream = Join<iroh::endpoint::RecvStream, iroh::endpoint::SendStream>;

/// Creates a BBRv3 + low-ACK-delay tuned Iroh QUIC endpoint with NAT portmapper and
/// automatic port-443 HTTPS relay fallback for minimum ping and maximum sustained FPS.
pub async fn bind_p2p_endpoint() -> Result<Endpoint, String> {
    let mut ack_cfg = AckFrequencyConfig::default();
    ack_cfg
        .ack_eliciting_threshold(VarInt::from_u32(1))
        .max_ack_delay(Some(Duration::from_millis(2)));

    let mut cfg_builder = QuicTransportConfig::builder()
        // Google BBRv3 keeps ping flat (no Cubic bufferbloat) & maintains high FPS under loss
        .congestion_controller_factory(Arc::new(Bbr3Config::default()))
        // Fast ACK turnaround (2 ms vs 25 ms default) cuts QUIC RTT & jitter dramatically
        .ack_frequency_config(Some(ack_cfg))
        // Realistic initial RTT (20 ms vs 333 ms default) accelerates ramp-up & loss recovery
        .initial_rtt(Duration::from_millis(20))
        // Aggressive 2 s keepalive keeps NAT pinholes open so sessions stay on P2P Direct
        .keep_alive_interval(Duration::from_secs(2))
        // Path MTU discovery up to ~1452-byte packets lowers packets-per-second overhead
        .mtu_discovery_config(Some(MtuDiscoveryConfig::default()))
        .stream_receive_window(VarInt::from_u32(32 * 1024 * 1024))
        .receive_window(VarInt::from_u32(64 * 1024 * 1024))
        .send_window(64 * 1024 * 1024)
        .datagram_receive_buffer_size(Some(4 * 1024 * 1024));

    if let Ok(idle) = IdleTimeout::try_from(Duration::from_secs(30)) {
        cfg_builder = cfg_builder.max_idle_timeout(Some(idle));
    }

    let endpoint = Endpoint::builder(presets::N0)
        .alpns(vec![LYDESK_ALPN.to_vec()])
        .transport_config(cfg_builder.build())
        .bind()
        .await
        .map_err(|e| format!("Failed to start global P2P endpoint: {e}"))?;

    Ok(endpoint)
}

pub fn serialize_endpoint_addr(addr: &EndpointAddr) -> Result<String, String> {
    serde_json::to_string(addr).map_err(|e| format!("Failed encoding P2P addr: {e}"))
}

pub fn deserialize_endpoint_addr(raw: &str) -> Result<EndpointAddr, String> {
    serde_json::from_str(raw).map_err(|e| format!("Invalid P2P addr record: {e}"))
}

pub fn join_bi_stream(send: iroh::endpoint::SendStream, recv: iroh::endpoint::RecvStream) -> P2pBiStream {
    tokio::io::join(recv, send)
}

const STREAM_WAKE_BYTE: u8 = 0xA5;

/// Opens a bidirectional QUIC stream and immediately sends a 1-byte wake-up frame so the
/// peer's `accept_bi()` materializes before `client_handshake` waits for `ServerHello`.
pub async fn open_p2p_bi(conn: &Connection) -> Result<P2pBiStream, String> {
    let (mut send, recv) = tokio::time::timeout(Duration::from_secs(8), conn.open_bi())
        .await
        .map_err(|_| "Timed out opening P2P stream".to_string())?
        .map_err(|e| format!("Failed opening P2P stream: {e}"))?;
    use tokio::io::AsyncWriteExt;
    send.write_all(&[STREAM_WAKE_BYTE])
        .await
        .map_err(|e| format!("Failed waking P2P stream: {e}"))?;
    send.flush()
        .await
        .map_err(|e| format!("Failed flushing P2P stream: {e}"))?;
    Ok(join_bi_stream(send, recv))
}

/// Accepts a bidirectional QUIC stream and consumes the viewer's 1-byte wake-up frame.
pub async fn accept_p2p_bi(conn: &Connection) -> Result<P2pBiStream, String> {
    let (send, mut recv) = tokio::time::timeout(Duration::from_secs(8), conn.accept_bi())
        .await
        .map_err(|_| "Timed out waiting for P2P stream".to_string())?
        .map_err(|e| format!("Failed accepting P2P stream: {e}"))?;
    let mut b = [0u8; 1];
    tokio::time::timeout(Duration::from_secs(5), recv.read_exact(&mut b))
        .await
        .map_err(|_| "Timed out reading P2P stream wake byte".to_string())?
        .map_err(|e| format!("Failed reading P2P stream wake byte: {e}"))?;
    if b[0] != STREAM_WAKE_BYTE {
        return Err("Invalid P2P stream header".into());
    }
    Ok(join_bi_stream(send, recv))
}

/// Trait alias for unifying TCP and Iroh QUIC streams cleanly in host/viewer loops.
pub trait PeerStream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> PeerStream for T {}

/// Returns a concise honest label describing whether the current selected QUIC path is
/// direct UDP P2P or routed over HTTPS/443 relay fallback.
pub fn describe_connection_path(conn: &Connection) -> &'static str {
    let paths = conn.paths();
    for p in paths.iter() {
        if p.is_selected() {
            if p.is_ip() {
                return "P2P Direct";
            }
            if p.is_relay() {
                return "P2P Relay";
            }
        }
    }
    "P2P QUIC"
}
