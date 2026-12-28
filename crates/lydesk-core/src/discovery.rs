use crate::address::DEFAULT_DISCOVERY_PORT;
use crate::code::normalize_code;
use serde::{Deserialize, Serialize};
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;

pub const DISCOVERY_MAGIC: &[u8; 4] = b"LYDD";
pub const MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 47, 92);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum DiscoveryPacket {
    Beacon {
        code: String,
        name: String,
        port: u16,
        requires_approval: bool,
        requires_passcode: bool,
    },
    Query {
        code: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredPeer {
    pub code: String,
    pub name: String,
    pub addr: String,
    pub port: u16,
    pub requires_approval: bool,
    pub requires_passcode: bool,
    #[serde(skip)]
    pub last_seen: Option<Instant>,
}

/// Creates a reusable UDP socket bound for LAN discovery (broadcast + multicast).
pub fn bind_discovery_socket(port: u16) -> std::io::Result<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    sock.set_broadcast(true)?;
    let bind_addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port);
    sock.bind(&bind_addr.into())?;
    let _ = sock.join_multicast_v4(&MULTICAST_ADDR, &Ipv4Addr::UNSPECIFIED);
    let _ = sock.set_multicast_loop_v4(true);
    sock.set_nonblocking(true)?;
    UdpSocket::from_std(sock.into())
}

pub fn encode_packet(pkt: &DiscoveryPacket) -> Option<Vec<u8>> {
    let json = serde_json::to_vec(pkt).ok()?;
    if json.len() > 500 {
        return None;
    }
    let mut out = Vec::with_capacity(4 + json.len());
    out.extend_from_slice(DISCOVERY_MAGIC);
    out.extend_from_slice(&json);
    Some(out)
}

pub fn decode_packet(buf: &[u8]) -> Option<DiscoveryPacket> {
    if buf.len() <= 4 || &buf[..4] != DISCOVERY_MAGIC {
        return None;
    }
    serde_json::from_slice(&buf[4..]).ok()
}

/// Thread-safe table of live LAN peers discovered via UDP beacon/query.
#[derive(Clone, Default)]
pub struct PeerRegistry {
    inner: Arc<Mutex<HashMap<String, DiscoveredPeer>>>,
}

impl PeerRegistry {
    pub fn upsert(&self, mut peer: DiscoveredPeer) {
        let key = normalize_code(&peer.code);
        peer.code = key.clone();
        peer.last_seen = Some(Instant::now());
        if let Ok(mut map) = self.inner.lock() {
            map.insert(key, peer);
        }
    }

    pub fn lookup(&self, code: &str) -> Option<DiscoveredPeer> {
        let key = normalize_code(code);
        let now = Instant::now();
        let mut map = self.inner.lock().ok()?;
        map.retain(|_, p| {
            p.last_seen
                .map(|t| now.duration_since(t) < Duration::from_secs(12))
                .unwrap_or(false)
        });
        map.get(&key).cloned()
    }

    pub fn list(&self, exclude_code: Option<&str>) -> Vec<DiscoveredPeer> {
        let now = Instant::now();
        let ex = exclude_code.map(normalize_code);
        let Ok(mut map) = self.inner.lock() else {
            return Vec::new();
        };
        map.retain(|_, p| {
            p.last_seen
                .map(|t| now.duration_since(t) < Duration::from_secs(12))
                .unwrap_or(false)
        });
        let mut out: Vec<DiscoveredPeer> = map
            .values()
            .filter(|p| ex.as_deref() != Some(p.code.as_str()))
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    }
}

/// Sends a LAN discovery query for `code` over both multicast and broadcast.
pub async fn send_query(sock: &UdpSocket, code: &str) {
    let pkt = DiscoveryPacket::Query {
        code: normalize_code(code),
    };
    if let Some(bytes) = encode_packet(&pkt) {
        let mcast = SocketAddr::V4(SocketAddrV4::new(MULTICAST_ADDR, DEFAULT_DISCOVERY_PORT));
        let bcast = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, DEFAULT_DISCOVERY_PORT));
        let _ = sock.send_to(&bytes, mcast).await;
        let _ = sock.send_to(&bytes, bcast).await;
    }
}

/// Broadcasts a host beacon packet over multicast and broadcast.
pub async fn send_beacon(sock: &UdpSocket, pkt: &DiscoveryPacket, target: Option<SocketAddr>) {
    if let Some(bytes) = encode_packet(pkt) {
        if let Some(addr) = target {
            let _ = sock.send_to(&bytes, addr).await;
        } else {
            let mcast = SocketAddr::V4(SocketAddrV4::new(MULTICAST_ADDR, DEFAULT_DISCOVERY_PORT));
            let bcast = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::BROADCAST, DEFAULT_DISCOVERY_PORT));
            let _ = sock.send_to(&bytes, mcast).await;
            let _ = sock.send_to(&bytes, bcast).await;
        }
    }
}
