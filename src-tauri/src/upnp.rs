use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

/// Attempts to map TCP `local_port` on the LAN router via UPnP IGD SSDP/SOAP.
/// Returns `Ok(external_ip)` if the router accepts the mapping.
pub async fn map_port(local_ip: Ipv4Addr, local_port: u16) -> Result<String, String> {
    let location = discover_igd_location().await?;
    let (host, port, path) = parse_http_url(&location)?;
    let desc = http_request(&host, port, "GET", &path, None, None).await?;
    let (service_type, control_url) = extract_wan_service(&desc)?;

    let ctrl_path = if control_url.starts_with("http://") {
        let (_, _, p) = parse_http_url(&control_url)?;
        p
    } else if control_url.starts_with('/') {
        control_url
    } else {
        format!("/{control_url}")
    };

    let body = format!(
        "<?xml version=\"1.0\"?>\
        <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
        <s:Body>\
        <u:AddPortMapping xmlns:u=\"{service_type}\">\
        <NewRemoteHost></NewRemoteHost>\
        <NewExternalPort>{local_port}</NewExternalPort>\
        <NewProtocol>TCP</NewProtocol>\
        <NewInternalPort>{local_port}</NewInternalPort>\
        <NewInternalClient>{local_ip}</NewInternalClient>\
        <NewEnabled>1</NewEnabled>\
        <NewPortMappingDescription>LyDesk Remote Desktop</NewPortMappingDescription>\
        <NewLeaseDuration>3600</NewLeaseDuration>\
        </u:AddPortMapping>\
        </s:Body></s:Envelope>"
    );

    let action = format!("\"{service_type}#AddPortMapping\"");
    let _ = http_request(&host, port, "POST", &ctrl_path, Some(&action), Some(&body)).await?;

    // Query external IP
    let ip_body = format!(
        "<?xml version=\"1.0\"?>\
        <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
        <s:Body><u:GetExternalIPAddress xmlns:u=\"{service_type}\"></u:GetExternalIPAddress></s:Body></s:Envelope>"
    );
    let ip_action = format!("\"{service_type}#GetExternalIPAddress\"");
    let ip_resp =
        http_request(&host, port, "POST", &ctrl_path, Some(&ip_action), Some(&ip_body)).await?;
    extract_xml_tag(&ip_resp, "NewExternalIPAddress")
        .ok_or_else(|| "Router mapped port but did not return external IP".to_string())
}

async fn discover_igd_location() -> Result<String, String> {
    let sock = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("UPnP socket bind failed: {e}"))?;
    let mcast = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::new(239, 255, 255, 250), 1900));

    for st in [
        "urn:schemas-upnp-org:service:WANIPConnection:1",
        "urn:schemas-upnp-org:service:WANPPPConnection:1",
        "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    ] {
        let req = format!(
            "M-SEARCH * HTTP/1.1\r\n\
             HOST: 239.255.255.250:1900\r\n\
             MAN: \"ssdp:discover\"\r\n\
             MX: 2\r\n\
             ST: {st}\r\n\r\n"
        );
        let _ = sock.send_to(req.as_bytes(), mcast).await;
    }

    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return Err("No UPnP router responded on this network".into());
        }
        let Ok(Ok((n, _))) = tokio::time::timeout(rem, sock.recv_from(&mut buf)).await else {
            return Err("No UPnP router responded on this network".into());
        };
        let text = String::from_utf8_lossy(&buf[..n]);
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("LOCATION:").or_else(|| line.strip_prefix("Location:")).or_else(|| line.strip_prefix("location:")) {
                return Ok(rest.trim().to_string());
            }
        }
    }
}

fn parse_http_url(url: &str) -> Result<(String, u16, String), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "Unsupported UPnP URL scheme".to_string())?;
    let (authority, path) = match rest.split_once('/') {
        Some((a, p)) => (a, format!("/{p}")),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (
            h.to_string(),
            p.parse::<u16>().map_err(|_| "Invalid UPnP port".to_string())?,
        ),
        None => (authority.to_string(), 80),
    };
    Ok((host, port, path))
}

async fn http_request(
    host: &str,
    port: u16,
    method: &str,
    path: &str,
    soap_action: Option<&str>,
    body: Option<&str>,
) -> Result<String, String> {
    let mut stream = tokio::time::timeout(
        Duration::from_secs(3),
        TcpStream::connect((host, port)),
    )
    .await
    .map_err(|_| "UPnP router timed out".to_string())?
    .map_err(|e| format!("UPnP router connect failed: {e}"))?;

    let mut req = format!("{method} {path} HTTP/1.0\r\nHost: {host}:{port}\r\n");
    if let Some(act) = soap_action {
        req.push_str(&format!("SOAPAction: {act}\r\n"));
        req.push_str("Content-Type: text/xml; charset=\"utf-8\"\r\n");
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n\r\n{b}", b.len()));
    } else {
        req.push_str("\r\n");
    }
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let mut resp = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(4), stream.read_to_end(&mut resp)).await;
    Ok(String::from_utf8_lossy(&resp).into_owned())
}

fn extract_wan_service(xml: &str) -> Result<(String, String), String> {
    for target in [
        "urn:schemas-upnp-org:service:WANIPConnection:1",
        "urn:schemas-upnp-org:service:WANPPPConnection:1",
    ] {
        if let Some(pos) = xml.find(target) {
            let tail = &xml[pos..];
            if let Some(ctrl) = extract_xml_tag(tail, "controlURL") {
                return Ok((target.to_string(), ctrl));
            }
        }
    }
    Err("Router IGD XML missing WANIPConnection/WANPPPConnection service".into())
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_string())
}

/// Discovers the best local non-loopback IPv4 address for display & LAN sharing.
pub fn local_ipv4_addrs() -> Vec<String> {
    let mut addrs = Vec::new();
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        // Connect UDP socket (sends zero packets) to learn OS default outbound interface IP.
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(SocketAddr::V4(local)) = sock.local_addr() {
                if !local.ip().is_loopback() && !local.ip().is_unspecified() {
                    addrs.push(local.ip().to_string());
                }
            }
        }
    }
    if addrs.is_empty() {
        addrs.push("127.0.0.1".to_string());
    }
    addrs
}
