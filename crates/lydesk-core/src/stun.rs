use rand::rngs::OsRng;
use rand::RngCore;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::UdpSocket;

const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;
const STUN_BINDING_REQUEST: u16 = 0x0001;
const STUN_BINDING_RESPONSE: u16 = 0x0101;
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

pub const PUBLIC_STUN_SERVERS: &[&str] = &[
    "stun.cloudflare.com:3478",
    "stun.l.google.com:19302",
    "stun1.l.google.com:19302",
];

#[derive(Debug, Clone)]
pub struct StunResult {
    pub public_ip: String,
    pub mapped_port: u16,
    pub server: String,
}

/// Discovers the host's public IPv4 address using standard RFC 5389 STUN Binding Requests.
/// Queries public STUN servers with bounded timeouts and returns the first valid mapping.
pub async fn discover_public_addr() -> Result<StunResult, String> {
    let sock = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("STUN bind failed: {e}"))?;

    for server in PUBLIC_STUN_SERVERS {
        let Ok(Ok(mut addrs)) = tokio::time::timeout(
            Duration::from_secs(2),
            tokio::net::lookup_host(*server),
        )
        .await
        else {
            continue;
        };
        let Some(target) = addrs.find(|a| a.is_ipv4()) else {
            continue;
        };

        let mut tx_id = [0u8; 12];
        OsRng.fill_bytes(&mut tx_id);
        let req = build_binding_request(&tx_id);
        if sock.send_to(&req, target).await.is_err() {
            continue;
        }

        let mut buf = [0u8; 512];
        let Ok(Ok((n, _))) =
            tokio::time::timeout(Duration::from_millis(1200), sock.recv_from(&mut buf)).await
        else {
            continue;
        };
        if let Some(mapped) = parse_binding_response(&buf[..n], &tx_id) {
            return Ok(StunResult {
                public_ip: mapped.ip().to_string(),
                mapped_port: mapped.port(),
                server: (*server).to_string(),
            });
        }
    }

    Err("No STUN server responded (check internet access or UDP firewall)".into())
}

pub fn build_binding_request(tx_id: &[u8; 12]) -> [u8; 20] {
    let mut out = [0u8; 20];
    out[0..2].copy_from_slice(&STUN_BINDING_REQUEST.to_be_bytes());
    out[2..4].copy_from_slice(&0u16.to_be_bytes()); // message length
    out[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
    out[8..20].copy_from_slice(tx_id);
    out
}

pub fn parse_binding_response(buf: &[u8], expected_tx: &[u8; 12]) -> Option<SocketAddr> {
    if buf.len() < 20 {
        return None;
    }
    let msg_type = u16::from_be_bytes([buf[0], buf[1]]);
    let msg_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
    let cookie = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
    if msg_type != STUN_BINDING_RESPONSE || cookie != STUN_MAGIC_COOKIE {
        return None;
    }
    if &buf[8..20] != expected_tx {
        return None;
    }
    let end = (20 + msg_len).min(buf.len());
    let mut off = 20;
    let mut fallback: Option<SocketAddr> = None;

    while off + 4 <= end {
        let attr_type = u16::from_be_bytes([buf[off], buf[off + 1]]);
        let attr_len = u16::from_be_bytes([buf[off + 2], buf[off + 3]]) as usize;
        off += 4;
        if off + attr_len > end {
            break;
        }
        let val = &buf[off..off + attr_len];
        // Pad to 4-byte boundary
        let padded = (attr_len + 3) & !3;
        off = off.saturating_add(padded);

        if attr_type == ATTR_XOR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let xport = u16::from_be_bytes([val[2], val[3]]) ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
            let xip = u32::from_be_bytes([val[4], val[5], val[6], val[7]]) ^ STUN_MAGIC_COOKIE;
            return Some(SocketAddr::new(IpAddr::V4(Ipv4Addr::from(xip)), xport));
        }
        if attr_type == ATTR_MAPPED_ADDRESS && val.len() >= 8 && val[1] == 0x01 {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            fallback = Some(SocketAddr::new(IpAddr::V4(ip), port));
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_xor_mapped_ipv4_response() {
        let tx = [0x11u8; 12];
        let ip = Ipv4Addr::new(203, 0, 113, 42);
        let port = 54321u16;
        let xport = port ^ ((STUN_MAGIC_COOKIE >> 16) as u16);
        let xip = u32::from(ip) ^ STUN_MAGIC_COOKIE;

        let mut pkt = Vec::new();
        pkt.extend_from_slice(&STUN_BINDING_RESPONSE.to_be_bytes());
        pkt.extend_from_slice(&12u16.to_be_bytes()); // attr header (4) + value (8)
        pkt.extend_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
        pkt.extend_from_slice(&tx);
        // XOR-MAPPED-ADDRESS
        pkt.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        pkt.extend_from_slice(&8u16.to_be_bytes());
        pkt.push(0);
        pkt.push(0x01); // IPv4
        pkt.extend_from_slice(&xport.to_be_bytes());
        pkt.extend_from_slice(&xip.to_be_bytes());

        let parsed = parse_binding_response(&pkt, &tx).unwrap();
        assert_eq!(parsed, SocketAddr::new(IpAddr::V4(ip), port));

        // Mismatched tx id must return None
        let bad_tx = [0x22u8; 12];
        assert!(parse_binding_response(&pkt, &bad_tx).is_none());
    }
}
