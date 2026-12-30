use crate::code::normalize_code;
use crate::protocol::{Message, ProtocolError, LYDESK_PROTO_VERSION, MAX_PACKET_SIZE};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use x25519_dalek::{EphemeralSecret, PublicKey};

type HmacSha256 = Hmac<Sha256>;

const HANDSHAKE_MAGIC: &[u8; 4] = b"LYD1";
const MAX_HANDSHAKE_META: usize = 4096;
const CODE_STRETCH_ROUNDS: u32 = 12_000;
const PASSCODE_STRETCH_ROUNDS: u32 = 40_000;

pub const HANDSHAKE_OK: u8 = 0;
pub const HANDSHAKE_INVALID_CODE: u8 = 1;
pub const HANDSHAKE_VERSION_MISMATCH: u8 = 2;
pub const HANDSHAKE_RATE_LIMITED: u8 = 3;
pub const HANDSHAKE_BUSY: u8 = 4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientHello {
    pub client_name: String,
    pub view_only: bool,
    #[serde(default)]
    pub supports_h264: bool,
}

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Protocol error: {0}")]
    Protocol(#[from] ProtocolError),
    #[error("Invalid handshake header")]
    BadMagic,
    #[error("Protocol version mismatch (remote v{0}, local v{1})")]
    VersionMismatch(u16, u16),
    #[error("Invalid session code or passcode")]
    InvalidCredentials,
    #[error("Host rejected handshake: too many failed attempts, try again shortly")]
    RateLimited,
    #[error("Host already has an active session")]
    HostBusy,
    #[error("Handshake authentication failed")]
    AuthFailed,
    #[error("Encryption error")]
    Encrypt,
    #[error("Decryption failed (corrupted or tampered packet)")]
    Decrypt,
    #[error("Nonce counter exhausted")]
    NonceExhausted,
    #[error("Packet exceeds maximum allowed size ({0} bytes)")]
    TooLarge(usize),
}

/// Computes a salted, iterated HMAC-SHA256 hash of an optional user passcode.
pub fn hash_passcode(passcode: &str, salt: &[u8; 16]) -> [u8; 32] {
    if passcode.is_empty() {
        return [0u8; 32];
    }
    let mut mac = <HmacSha256 as Mac>::new_from_slice(salt).expect("HMAC key");
    mac.update(passcode.as_bytes());
    let mut out: [u8; 32] = mac.finalize().into_bytes().into();
    for round in 1..PASSCODE_STRETCH_ROUNDS {
        let mut h = <HmacSha256 as Mac>::new_from_slice(&out).expect("HMAC key");
        h.update(salt);
        h.update(&round.to_le_bytes());
        out = h.finalize().into_bytes().into();
    }
    out
}

/// Constant-time check of a passcode against a stored salt + hash.
pub fn verify_passcode(passcode: &str, salt: &[u8; 16], expected: &[u8; 32]) -> bool {
    let actual = hash_passcode(passcode, salt);
    actual.ct_eq(expected).into()
}

/// Stretches the 5-char session code with the ephemeral handshake salt so passive
/// transcripts are substantially harder to brute-force offline.
fn stretch_code(code: &str, salt: &[u8; 16]) -> [u8; 32] {
    let norm = normalize_code(code);
    let mut mac = <HmacSha256 as Mac>::new_from_slice(salt).expect("HMAC key");
    mac.update(b"lydesk-code-v1:");
    mac.update(norm.as_bytes());
    let mut out: [u8; 32] = mac.finalize().into_bytes().into();
    for round in 1..CODE_STRETCH_ROUNDS {
        let mut h = <HmacSha256 as Mac>::new_from_slice(&out).expect("HMAC key");
        h.update(salt);
        h.update(&round.to_le_bytes());
        out = h.finalize().into_bytes().into();
    }
    out
}

fn derive_keys(
    shared_dh: &[u8; 32],
    stretched_code: &[u8; 32],
    passcode_hash: &[u8; 32],
    salt: &[u8; 16],
    host_pub: &[u8; 32],
    client_pub: &[u8; 32],
) -> ([u8; 32], [u8; 32], [u8; 32]) {
    let mut hkdf_salt = Vec::with_capacity(16 + 64);
    hkdf_salt.extend_from_slice(salt);
    hkdf_salt.extend_from_slice(host_pub);
    hkdf_salt.extend_from_slice(client_pub);

    let mut ikm = Vec::with_capacity(96);
    ikm.extend_from_slice(shared_dh);
    ikm.extend_from_slice(stretched_code);
    ikm.extend_from_slice(passcode_hash);

    let hk = Hkdf::<Sha256>::new(Some(&hkdf_salt), &ikm);
    let mut master = [0u8; 32];
    let mut h2c = [0u8; 32];
    let mut c2h = [0u8; 32];
    hk.expand(b"lydesk-v1-master", &mut master).expect("hkdf");
    hk.expand(b"lydesk-v1-h2c", &mut h2c).expect("hkdf");
    hk.expand(b"lydesk-v1-c2h", &mut c2h).expect("hkdf");
    (master, h2c, c2h)
}

fn transcript_digest(
    salt: &[u8; 16],
    requires_passcode: bool,
    passcode_salt: &[u8; 16],
    host_pub: &[u8; 32],
    client_pub: &[u8; 32],
    meta_bytes: &[u8],
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(HANDSHAKE_MAGIC);
    h.update(LYDESK_PROTO_VERSION.to_le_bytes());
    h.update(salt);
    h.update([u8::from(requires_passcode)]);
    h.update(passcode_salt);
    h.update(host_pub);
    h.update(client_pub);
    h.update((meta_bytes.len() as u16).to_le_bytes());
    h.update(meta_bytes);
    h.finalize().into()
}

fn compute_proof(master: &[u8; 32], label: &[u8], transcript: &[u8; 32]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(master).expect("HMAC key");
    mac.update(label);
    mac.update(transcript);
    mac.finalize().into_bytes().into()
}

fn make_nonce(counter: u64) -> Nonce {
    let mut n = [0u8; 12];
    n[4..12].copy_from_slice(&counter.to_le_bytes());
    *Nonce::from_slice(&n)
}

pub struct EncryptedReader<R> {
    reader: R,
    cipher: ChaCha20Poly1305,
    nonce: u64,
}

impl<R: AsyncRead + Unpin> EncryptedReader<R> {
    pub fn new(reader: R, key: [u8; 32]) -> Self {
        Self {
            reader,
            cipher: ChaCha20Poly1305::new((&key).into()),
            nonce: 0,
        }
    }

    pub async fn recv(&mut self) -> Result<Message, CryptoError> {
        let mut len_buf = [0u8; 4];
        self.reader.read_exact(&mut len_buf).await?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_PACKET_SIZE + 64 {
            return Err(CryptoError::TooLarge(len));
        }
        let mut ct = vec![0u8; len];
        self.reader.read_exact(&mut ct).await?;
        if self.nonce == u64::MAX {
            return Err(CryptoError::NonceExhausted);
        }
        let nonce = make_nonce(self.nonce);
        self.nonce += 1;
        let pt = self
            .cipher
            .decrypt(&nonce, ct.as_ref())
            .map_err(|_| CryptoError::Decrypt)?;
        Ok(Message::decode(&pt)?)
    }
}

pub struct EncryptedWriter<W> {
    writer: W,
    cipher: ChaCha20Poly1305,
    nonce: u64,
    wire_buf: Vec<u8>,
}

impl<W: AsyncWrite + Unpin> EncryptedWriter<W> {
    pub fn new(writer: W, key: [u8; 32]) -> Self {
        Self {
            writer,
            cipher: ChaCha20Poly1305::new((&key).into()),
            nonce: 0,
            wire_buf: Vec::with_capacity(64 * 1024),
        }
    }

    pub async fn send(&mut self, msg: &Message) -> Result<(), CryptoError> {
        let pt = msg.encode()?;
        if self.nonce == u64::MAX {
            return Err(CryptoError::NonceExhausted);
        }
        let nonce = make_nonce(self.nonce);
        self.nonce += 1;
        let ct = self
            .cipher
            .encrypt(&nonce, pt.as_ref())
            .map_err(|_| CryptoError::Encrypt)?;
        let len = ct.len() as u32;
        // Combine 4-byte length prefix + ciphertext into ONE single atomic write syscall
        // so TCP/QUIC never emits split 4-byte packets or triggers Delayed ACK latency!
        self.wire_buf.clear();
        self.wire_buf.reserve(4 + ct.len());
        self.wire_buf.extend_from_slice(&len.to_le_bytes());
        self.wire_buf.extend_from_slice(&ct);
        self.writer.write_all(&self.wire_buf).await?;
        self.writer.flush().await?;
        Ok(())
    }
}

pub struct HostHandshakeResult<S> {
    pub reader: EncryptedReader<tokio::io::ReadHalf<S>>,
    pub writer: EncryptedWriter<tokio::io::WriteHalf<S>>,
    pub client: ClientHello,
}

/// Performs the server/host side of the LyDesk authenticated X25519 handshake.
pub async fn host_handshake<S>(
    mut stream: S,
    expected_code: &str,
    passcode_auth: Option<(&[u8; 16], &[u8; 32])>,
    reject_reason: Option<u8>,
) -> Result<HostHandshakeResult<S>, CryptoError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);

    let (requires_passcode, passcode_salt, expected_pass_hash) = match passcode_auth {
        Some((ps, ph)) => (true, *ps, *ph),
        None => (false, [0u8; 16], [0u8; 32]),
    };

    let host_secret = EphemeralSecret::random_from_rng(OsRng);
    let host_pub = PublicKey::from(&host_secret);
    let host_pub_bytes = host_pub.to_bytes();

    // Send ServerHello
    let mut s_hello = Vec::with_capacity(4 + 2 + 16 + 1 + 16 + 32);
    s_hello.extend_from_slice(HANDSHAKE_MAGIC);
    s_hello.extend_from_slice(&LYDESK_PROTO_VERSION.to_le_bytes());
    s_hello.extend_from_slice(&salt);
    s_hello.push(u8::from(requires_passcode));
    s_hello.extend_from_slice(&passcode_salt);
    s_hello.extend_from_slice(&host_pub_bytes);
    stream.write_all(&s_hello).await?;
    stream.flush().await?;

    if let Some(code) = reject_reason {
        let mut hdr = [0u8; 4 + 2 + 32 + 32 + 2];
        // Wait briefly for client hello if already in flight, or reply directly with status
        let _ = tokio::time::timeout(
            std::time::Duration::from_millis(500),
            stream.read_exact(&mut hdr),
        )
        .await;
        stream.write_all(&[code]).await?;
        let _ = stream.flush().await;
        return Err(match code {
            HANDSHAKE_RATE_LIMITED => CryptoError::RateLimited,
            HANDSHAKE_BUSY => CryptoError::HostBusy,
            _ => CryptoError::AuthFailed,
        });
    }

    // Read ClientHello
    let mut magic = [0u8; 4];
    stream.read_exact(&mut magic).await?;
    if &magic != HANDSHAKE_MAGIC {
        return Err(CryptoError::BadMagic);
    }
    let mut ver_buf = [0u8; 2];
    stream.read_exact(&mut ver_buf).await?;
    let client_ver = u16::from_le_bytes(ver_buf);
    if client_ver != LYDESK_PROTO_VERSION {
        stream.write_all(&[HANDSHAKE_VERSION_MISMATCH]).await?;
        let _ = stream.flush().await;
        return Err(CryptoError::VersionMismatch(client_ver, LYDESK_PROTO_VERSION));
    }
    let mut client_pub_bytes = [0u8; 32];
    stream.read_exact(&mut client_pub_bytes).await?;
    let mut client_proof = [0u8; 32];
    stream.read_exact(&mut client_proof).await?;
    let mut meta_len_buf = [0u8; 2];
    stream.read_exact(&mut meta_len_buf).await?;
    let meta_len = u16::from_le_bytes(meta_len_buf) as usize;
    if meta_len > MAX_HANDSHAKE_META {
        return Err(CryptoError::TooLarge(meta_len));
    }
    let mut meta_bytes = vec![0u8; meta_len];
    stream.read_exact(&mut meta_bytes).await?;
    let client_hello: ClientHello =
        serde_json::from_slice(&meta_bytes).map_err(|e| CryptoError::Protocol(ProtocolError::Json(e)))?;

    let client_pub = PublicKey::from(client_pub_bytes);
    let shared_dh = host_secret.diffie_hellman(&client_pub).to_bytes();
    let stretched = stretch_code(expected_code, &salt);
    let (master, h2c, c2h) = derive_keys(
        &shared_dh,
        &stretched,
        &expected_pass_hash,
        &salt,
        &host_pub_bytes,
        &client_pub_bytes,
    );
    let transcript = transcript_digest(
        &salt,
        requires_passcode,
        &passcode_salt,
        &host_pub_bytes,
        &client_pub_bytes,
        &meta_bytes,
    );
    let expected_proof = compute_proof(&master, b"client-auth", &transcript);
    if expected_proof.ct_eq(&client_proof).unwrap_u8() != 1 {
        stream.write_all(&[HANDSHAKE_INVALID_CODE]).await?;
        let _ = stream.flush().await;
        return Err(CryptoError::InvalidCredentials);
    }

    let host_proof = compute_proof(&master, b"host-auth", &transcript);
    let mut resp = [0u8; 33];
    resp[0] = HANDSHAKE_OK;
    resp[1..33].copy_from_slice(&host_proof);
    stream.write_all(&resp).await?;
    stream.flush().await?;

    let (r, w) = tokio::io::split(stream);
    Ok(HostHandshakeResult {
        reader: EncryptedReader::new(r, c2h),
        writer: EncryptedWriter::new(w, h2c),
        client: client_hello,
    })
}

pub struct ClientHandshakeResult<S> {
    pub reader: EncryptedReader<tokio::io::ReadHalf<S>>,
    pub writer: EncryptedWriter<tokio::io::WriteHalf<S>>,
    pub used_passcode: bool,
}

/// Performs the viewer/client side of the LyDesk authenticated X25519 handshake.
pub async fn client_handshake<S>(
    mut stream: S,
    code: &str,
    passcode: Option<&str>,
    hello: &ClientHello,
) -> Result<ClientHandshakeResult<S>, CryptoError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut magic = [0u8; 4];
    stream.read_exact(&mut magic).await?;
    if &magic != HANDSHAKE_MAGIC {
        return Err(CryptoError::BadMagic);
    }
    let mut ver_buf = [0u8; 2];
    stream.read_exact(&mut ver_buf).await?;
    let host_ver = u16::from_le_bytes(ver_buf);
    if host_ver != LYDESK_PROTO_VERSION {
        return Err(CryptoError::VersionMismatch(host_ver, LYDESK_PROTO_VERSION));
    }
    let mut salt = [0u8; 16];
    stream.read_exact(&mut salt).await?;
    let mut req_buf = [0u8; 1];
    stream.read_exact(&mut req_buf).await?;
    let requires_passcode = req_buf[0] != 0;
    let mut passcode_salt = [0u8; 16];
    stream.read_exact(&mut passcode_salt).await?;
    let mut host_pub_bytes = [0u8; 32];
    stream.read_exact(&mut host_pub_bytes).await?;

    let client_secret = EphemeralSecret::random_from_rng(OsRng);
    let client_pub = PublicKey::from(&client_secret);
    let client_pub_bytes = client_pub.to_bytes();
    let host_pub = PublicKey::from(host_pub_bytes);

    let shared_dh = client_secret.diffie_hellman(&host_pub).to_bytes();
    let stretched = stretch_code(code, &salt);
    let passcode_hash = if requires_passcode {
        hash_passcode(passcode.unwrap_or(""), &passcode_salt)
    } else {
        [0u8; 32]
    };

    let meta_bytes =
        serde_json::to_vec(hello).map_err(|e| CryptoError::Protocol(ProtocolError::Json(e)))?;
    if meta_bytes.len() > MAX_HANDSHAKE_META {
        return Err(CryptoError::TooLarge(meta_bytes.len()));
    }

    let (master, h2c, c2h) = derive_keys(
        &shared_dh,
        &stretched,
        &passcode_hash,
        &salt,
        &host_pub_bytes,
        &client_pub_bytes,
    );
    let transcript = transcript_digest(
        &salt,
        requires_passcode,
        &passcode_salt,
        &host_pub_bytes,
        &client_pub_bytes,
        &meta_bytes,
    );
    let client_proof = compute_proof(&master, b"client-auth", &transcript);

    let mut msg = Vec::with_capacity(4 + 2 + 32 + 32 + 2 + meta_bytes.len());
    msg.extend_from_slice(HANDSHAKE_MAGIC);
    msg.extend_from_slice(&LYDESK_PROTO_VERSION.to_le_bytes());
    msg.extend_from_slice(&client_pub_bytes);
    msg.extend_from_slice(&client_proof);
    msg.extend_from_slice(&(meta_bytes.len() as u16).to_le_bytes());
    msg.extend_from_slice(&meta_bytes);
    stream.write_all(&msg).await?;
    stream.flush().await?;

    let mut status = [0u8; 1];
    stream.read_exact(&mut status).await?;
    match status[0] {
        HANDSHAKE_OK => {}
        HANDSHAKE_INVALID_CODE => return Err(CryptoError::InvalidCredentials),
        HANDSHAKE_VERSION_MISMATCH => return Err(CryptoError::VersionMismatch(host_ver, LYDESK_PROTO_VERSION)),
        HANDSHAKE_RATE_LIMITED => return Err(CryptoError::RateLimited),
        HANDSHAKE_BUSY => return Err(CryptoError::HostBusy),
        _ => return Err(CryptoError::AuthFailed),
    }
    let mut host_proof = [0u8; 32];
    stream.read_exact(&mut host_proof).await?;
    let expected_host_proof = compute_proof(&master, b"host-auth", &transcript);
    if expected_host_proof.ct_eq(&host_proof).unwrap_u8() != 1 {
        return Err(CryptoError::AuthFailed);
    }

    let (r, w) = tokio::io::split(stream);
    Ok(ClientHandshakeResult {
        reader: EncryptedReader::new(r, h2c),
        writer: EncryptedWriter::new(w, c2h),
        used_passcode: requires_passcode,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn handshake_and_encrypted_exchange() {
        let (a, b) = tokio::io::duplex(64 * 1024);
        let salt = [7u8; 16];
        let hash = hash_passcode("secret123", &salt);

        let host_task = tokio::spawn(async move {
            host_handshake(a, "K7M4X", Some((&salt, &hash)), None)
                .await
                .unwrap()
        });
        let client_task = tokio::spawn(async move {
            let hello = ClientHello {
                client_name: "Laptop".into(),
                view_only: false,
                supports_h264: true,
            };
            client_handshake(b, "k7-m4x", Some("secret123"), &hello)
                .await
                .unwrap()
        });

        let (mut host, mut client) = (host_task.await.unwrap(), client_task.await.unwrap());
        assert_eq!(host.client.client_name, "Laptop");
        assert!(client.used_passcode);

        host.writer.send(&Message::Ping { ts_us: 12345 }).await.unwrap();
        assert_eq!(client.reader.recv().await.unwrap(), Message::Ping { ts_us: 12345 });

        client.writer.send(&Message::Pong { ts_us: 12345 }).await.unwrap();
        assert_eq!(host.reader.recv().await.unwrap(), Message::Pong { ts_us: 12345 });
    }

    #[tokio::test]
    async fn wrong_code_fails_handshake() {
        let (a, b) = tokio::io::duplex(64 * 1024);
        let host_task = tokio::spawn(async move {
            host_handshake(a, "K7M4X", None, None).await
        });
        let client_task = tokio::spawn(async move {
            let hello = ClientHello {
                client_name: "Attacker".into(),
                view_only: false,
                supports_h264: false,
            };
            client_handshake(b, "Z9P2Q", None, &hello).await
        });
        assert!(matches!(host_task.await.unwrap(), Err(CryptoError::InvalidCredentials)));
        assert!(matches!(client_task.await.unwrap(), Err(CryptoError::InvalidCredentials)));
    }
}
