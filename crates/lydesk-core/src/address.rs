use crate::code::{is_valid_code, normalize_code};
use thiserror::Error;

pub const DEFAULT_HOST_PORT: u16 = 47920;
pub const DEFAULT_DISCOVERY_PORT: u16 = 47921;
pub const DEFAULT_RELAY_PORT: u16 = 47922;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedTarget {
    /// A 5-character session code resolved via relay, LAN discovery, or loopback.
    Code(String),
    /// A direct IP/hostname endpoint with an optional session code (`CODE@host:port`).
    Direct {
        host: String,
        port: u16,
        code: Option<String>,
    },
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AddressError {
    #[error("Enter a 5-character code or host address")]
    Empty,
    #[error("Invalid port number")]
    InvalidPort,
    #[error("Invalid session code before '@' (expected 5 letters/digits)")]
    InvalidCode,
    #[error("Invalid host address")]
    InvalidHost,
}

/// Parses a user-entered address into either a 5-character session code or a direct host endpoint.
///
/// Supported formats:
/// - `K7M4X` / `k7-m4x` / `lydesk://K7M4X`
/// - `192.168.1.42` / `192.168.1.42:47920`
/// - `[::1]:47920` / `::1`
/// - `K7M4X@192.168.1.42:47920` / `K7M4X@my-pc.local`
pub fn parse_target(raw: &str) -> Result<ParsedTarget, AddressError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AddressError::Empty);
    }

    let stripped = trimmed
        .strip_prefix("lydesk://")
        .or_else(|| trimmed.strip_prefix("LYDESK://"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');

    if stripped.is_empty() {
        return Err(AddressError::Empty);
    }

    // Check for CODE@host[:port]
    if let Some((code_part, host_part)) = stripped.split_once('@') {
        let code = normalize_code(code_part);
        if !is_valid_code(&code) {
            return Err(AddressError::InvalidCode);
        }
        let (host, port) = parse_host_port(host_part)?;
        return Ok(ParsedTarget::Direct {
            host,
            port,
            code: Some(code),
        });
    }

    // If it contains no dots/colons/brackets and normalizes to a valid 5-char code, treat as Code.
    if !stripped.contains('.') && !stripped.contains(':') && !stripped.contains('[') {
        let norm = normalize_code(stripped);
        if is_valid_code(&norm) {
            return Ok(ParsedTarget::Code(norm));
        }
    }

    // Otherwise parse as direct host[:port].
    let (host, port) = parse_host_port(stripped)?;
    Ok(ParsedTarget::Direct {
        host,
        port,
        code: None,
    })
}

fn parse_host_port(input: &str) -> Result<(String, u16), AddressError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(AddressError::InvalidHost);
    }

    // Bracketed IPv6: [addr] or [addr]:port
    if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']').ok_or(AddressError::InvalidHost)?;
        if host.is_empty() {
            return Err(AddressError::InvalidHost);
        }
        if after.is_empty() {
            return Ok((host.to_string(), DEFAULT_HOST_PORT));
        }
        let port_str = after.strip_prefix(':').ok_or(AddressError::InvalidPort)?;
        let port: u16 = port_str.parse().map_err(|_| AddressError::InvalidPort)?;
        if port == 0 {
            return Err(AddressError::InvalidPort);
        }
        return Ok((host.to_string(), port));
    }

    // If there are multiple colons without brackets, treat as bare IPv6 literal.
    let colon_count = s.matches(':').count();
    if colon_count > 1 {
        return Ok((s.to_string(), DEFAULT_HOST_PORT));
    }

    if let Some((host, port_str)) = s.split_once(':') {
        let h = host.trim();
        if h.is_empty() || h.contains(char::is_whitespace) {
            return Err(AddressError::InvalidHost);
        }
        let port: u16 = port_str
            .trim()
            .parse()
            .map_err(|_| AddressError::InvalidPort)?;
        if port == 0 {
            return Err(AddressError::InvalidPort);
        }
        return Ok((h.to_string(), port));
    }

    if s.contains(char::is_whitespace) {
        return Err(AddressError::InvalidHost);
    }

    // Reject obvious nonsense single tokens without dots that aren't localhost
    if !s.contains('.') && !s.eq_ignore_ascii_case("localhost") && s.len() < 2 {
        return Err(AddressError::InvalidHost);
    }

    Ok((s.to_string(), DEFAULT_HOST_PORT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codes_and_direct_targets() {
        assert_eq!(parse_target("k7m4x").unwrap(), ParsedTarget::Code("K7M4X".into()));
        assert_eq!(parse_target("lydesk://K7-M4X/").unwrap(), ParsedTarget::Code("K7M4X".into()));
        assert_eq!(
            parse_target("192.168.1.42").unwrap(),
            ParsedTarget::Direct {
                host: "192.168.1.42".into(),
                port: DEFAULT_HOST_PORT,
                code: None,
            }
        );
        assert_eq!(
            parse_target("K7M4X@10.0.0.5:48000").unwrap(),
            ParsedTarget::Direct {
                host: "10.0.0.5".into(),
                port: 48000,
                code: Some("K7M4X".into()),
            }
        );
        assert_eq!(
            parse_target("[::1]:47920").unwrap(),
            ParsedTarget::Direct {
                host: "::1".into(),
                port: 47920,
                code: None,
            }
        );
        assert_eq!(parse_target("192.168.1.42:0").unwrap_err(), AddressError::InvalidPort);
        assert_eq!(parse_target("bad@127.0.0.1").unwrap_err(), AddressError::InvalidCode);
        assert_eq!(parse_target("   ").unwrap_err(), AddressError::Empty);
    }
}
