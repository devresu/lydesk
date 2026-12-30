//! Serverless, encrypted 5-character code directory built on public Nostr WSS (port 443) relays.
//!
//! Why WSS port 443 + NIP-78 replaceable events (kind 30078)?
//! - Goes straight through strict corporate/school firewalls and symmetric NATs that block UDP.
//! - Zero developer-hosted servers and zero credit card required.
//! - Topics and payloads are hashed/AEAD-encrypted using a key derived from the normalized code +
//!   UTC hour bucket, so relay operators only see opaque ciphertext and an ephemeral pubkey.

use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use futures_util::{SinkExt, StreamExt};
use k256::schnorr::{Signature, SigningKey, VerifyingKey};
use lydesk_core::normalize_code;
use rand::rngs::OsRng;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::task::JoinSet;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tracing::debug;

const NOSTR_KIND_APP_DATA: u64 = 30078;
const MAX_RECORD_AGE_SECS: u64 = 1800; // 30 min freshness window
const EXPIRATION_SECS: u64 = 3600; // NIP-40 1h hint so relays auto-prune

/// Verified public Nostr WSS (port 443) relays used for redundant signaling.
pub const DEFAULT_NOSTR_RELAYS: &[&str] = &[
    "wss://relay.damus.io",
    "wss://nos.lol",
    "wss://relay.primal.net",
    "wss://offchain.pub",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirectoryRecord {
    pub code: String,
    pub host_name: String,
    pub endpoint_addr_json: String,
    pub ts: u64,
    pub requires_approval: bool,
    pub requires_passcode: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NostrEvent {
    pub id: String,
    pub pubkey: String,
    pub created_at: u64,
    pub kind: u64,
    pub tags: Vec<Vec<String>>,
    pub content: String,
    pub sig: String,
}

#[derive(Debug, Clone, Copy)]
pub struct PublishOutcome {
    pub ok_count: usize,
    pub total: usize,
}

/// Generates an ephemeral per-launch BIP-340 Schnorr signing key.
pub fn generate_signing_key() -> SigningKey {
    loop {
        let mut raw = [0u8; 32];
        OsRng.fill_bytes(&mut raw);
        if let Ok(sk) = SigningKey::from_slice(&raw) {
            return sk;
        }
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn hour_bucket(ts_secs: u64) -> u64 {
    ts_secs / 3600
}

pub fn topic_tag_for(code: &str, bucket: u64) -> String {
    let norm = normalize_code(code);
    let mut h = Sha256::new();
    h.update(b"lydesk-dir-v2-topic:");
    h.update(norm.as_bytes());
    h.update(b":");
    h.update(bucket.to_le_bytes());
    hex::encode(h.finalize())
}

fn aead_key_for(code: &str, bucket: u64) -> [u8; 32] {
    let norm = normalize_code(code);
    let mut h = Sha256::new();
    h.update(b"lydesk-dir-v2-key:");
    h.update(norm.as_bytes());
    h.update(b":");
    h.update(bucket.to_le_bytes());
    h.finalize().into()
}

pub fn encrypt_record(record: &DirectoryRecord, bucket: u64) -> Result<String, String> {
    let key = aead_key_for(&record.code, bucket);
    let cipher = ChaCha20Poly1305::new((&key).into());
    let mut nonce_bytes = [0u8; 12];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let pt = serde_json::to_vec(record).map_err(|e| e.to_string())?;
    let ct = cipher
        .encrypt(nonce, pt.as_ref())
        .map_err(|_| "Directory encrypt failed".to_string())?;
    let mut out = Vec::with_capacity(12 + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(hex::encode(out))
}

pub fn decrypt_record(code: &str, bucket: u64, hex_blob: &str) -> Option<DirectoryRecord> {
    let raw = hex::decode(hex_blob.trim()).ok()?;
    if raw.len() <= 12 {
        return None;
    }
    let (nonce_bytes, ct) = raw.split_at(12);
    let key = aead_key_for(code, bucket);
    let cipher = ChaCha20Poly1305::new((&key).into());
    let pt = cipher
        .decrypt(Nonce::from_slice(nonce_bytes), ct)
        .ok()?;
    let rec: DirectoryRecord = serde_json::from_slice(&pt).ok()?;
    if normalize_code(&rec.code) != normalize_code(code) {
        return None;
    }
    Some(rec)
}

fn event_id_bytes(
    pubkey_hex: &str,
    created_at: u64,
    kind: u64,
    tags: &[Vec<String>],
    content: &str,
) -> [u8; 32] {
    let serialized = serde_json::to_string(&serde_json::json!([
        0, pubkey_hex, created_at, kind, tags, content
    ]))
    .expect("json serialize event preimage");
    Sha256::digest(serialized.as_bytes()).into()
}

pub fn sign_directory_event(
    sk: &SigningKey,
    record: &DirectoryRecord,
    bucket: u64,
) -> Result<NostrEvent, String> {
    let pubkey_hex = hex::encode(sk.verifying_key().to_bytes());
    let topic = topic_tag_for(&record.code, bucket);
    let exp = record.ts.saturating_add(EXPIRATION_SECS).to_string();
    let tags = vec![vec!["d".to_string(), topic], vec!["expiration".to_string(), exp]];
    let content = encrypt_record(record, bucket)?;
    let id_bytes = event_id_bytes(&pubkey_hex, record.ts, NOSTR_KIND_APP_DATA, &tags, &content);
    let id_hex = hex::encode(id_bytes);
    let mut aux_rand = [0u8; 32];
    OsRng.fill_bytes(&mut aux_rand);
    let sig = sk
        .sign_raw(&id_bytes, &aux_rand)
        .map_err(|_| "Schnorr sign failed".to_string())?;
    Ok(NostrEvent {
        id: id_hex,
        pubkey: pubkey_hex,
        created_at: record.ts,
        kind: NOSTR_KIND_APP_DATA,
        tags,
        content,
        sig: hex::encode(sig.to_bytes()),
    })
}

pub fn verify_event_signature(ev: &NostrEvent) -> bool {
    let Ok(pk_bytes) = hex::decode(&ev.pubkey) else {
        return false;
    };
    let Ok(pk_arr) = <[u8; 32]>::try_from(pk_bytes.as_slice()) else {
        return false;
    };
    let Ok(vk) = VerifyingKey::from_bytes((&pk_arr).into()) else {
        return false;
    };
    let Ok(sig_bytes) = hex::decode(&ev.sig) else {
        return false;
    };
    let Ok(sig) = Signature::try_from(sig_bytes.as_slice()) else {
        return false;
    };
    let expected_id = event_id_bytes(&ev.pubkey, ev.created_at, ev.kind, &ev.tags, &ev.content);
    if hex::encode(expected_id) != ev.id {
        return false;
    }
    vk.verify_raw(&expected_id, &sig).is_ok()
}

/// Publishes the encrypted directory event in parallel across all WSS relays.
pub async fn publish_record(
    relays: &[&'static str],
    sk: &SigningKey,
    record: DirectoryRecord,
) -> PublishOutcome {
    let bucket = hour_bucket(record.ts);
    let Ok(event) = sign_directory_event(sk, &record, bucket) else {
        return PublishOutcome {
            ok_count: 0,
            total: relays.len(),
        };
    };
    let payload = serde_json::json!(["EVENT", event]).to_string();
    let expected_id = event.id.clone();

    let mut set = JoinSet::new();
    for &url in relays {
        let msg_txt = payload.clone();
        let eid = expected_id.clone();
        set.spawn(async move { publish_to_one(url, msg_txt, eid).await });
    }

    let mut ok_count = 0usize;
    let _ = tokio::time::timeout(Duration::from_millis(5000), async {
        while let Some(res) = set.join_next().await {
            if matches!(res, Ok(true)) {
                ok_count += 1;
            }
        }
    })
    .await;
    set.abort_all();

    PublishOutcome {
        ok_count,
        total: relays.len(),
    }
}

async fn publish_to_one(url: &str, payload: String, expected_id: String) -> bool {
    let Ok(Ok((mut ws, _))) = tokio::time::timeout(Duration::from_secs(3), connect_async(url)).await
    else {
        return false;
    };
    if ws.send(WsMessage::Text(payload.into())).await.is_err() {
        return false;
    }
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(msg))) =
            tokio::time::timeout_at(deadline, ws.next()).await
        else {
            break;
        };
        if let WsMessage::Text(txt) = msg {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
                if v.get(0).and_then(|x| x.as_str()) == Some("OK")
                    && v.get(1).and_then(|x| x.as_str()) == Some(expected_id.as_str())
                {
                    let accepted = v.get(2).and_then(|x| x.as_bool()).unwrap_or(false);
                    if !accepted {
                        debug!("Nostr relay {url} rejected event: {:?}", v.get(3));
                    }
                    let _ = ws.close(None).await;
                    return accepted;
                }
            }
        }
    }
    let _ = ws.close(None).await;
    false
}

/// Queries all WSS relays in parallel for the current and previous UTC hour bucket
/// and returns the first fresh, signature-verified, decrypted record matching `code`.
pub async fn lookup_record(
    relays: &[&'static str],
    code: &str,
) -> Result<DirectoryRecord, String> {
    let norm = normalize_code(code);
    if norm.len() != 5 {
        return Err("Invalid 5-character code".into());
    }
    let now = now_unix_secs();
    let cur_b = hour_bucket(now);
    let prev_b = cur_b.saturating_sub(1);
    let topics = vec![topic_tag_for(&norm, cur_b), topic_tag_for(&norm, prev_b)];
    let sub_id = format!("lyd-{:08x}", rand::random::<u32>());
    let req = serde_json::json!([
        "REQ",
        sub_id,
        {
            "kinds": [NOSTR_KIND_APP_DATA],
            "#d": topics,
            "since": now.saturating_sub(MAX_RECORD_AGE_SECS),
            "limit": 4
        }
    ])
    .to_string();

    let mut set = JoinSet::new();
    for &url in relays {
        let req_msg = req.clone();
        let code_c = norm.clone();
        let sid = sub_id.clone();
        set.spawn(async move { lookup_from_one(url, req_msg, sid, code_c, now, cur_b, prev_b).await });
    }

    let found = tokio::time::timeout(Duration::from_millis(4500), async {
        while let Some(res) = set.join_next().await {
            if let Ok(Some(rec)) = res {
                return Some(rec);
            }
        }
        None
    })
    .await;
    set.abort_all();

    match found {
        Ok(Some(rec)) => Ok(rec),
        _ => Err(format!(
            "Code {norm} was not found online. Make sure the host has LyDesk open and internet access."
        )),
    }
}

async fn lookup_from_one(
    url: &str,
    req_msg: String,
    sub_id: String,
    code: String,
    now: u64,
    cur_b: u64,
    prev_b: u64,
) -> Option<DirectoryRecord> {
    let Ok(Ok((mut ws, _))) = tokio::time::timeout(Duration::from_secs(3), connect_async(url)).await
    else {
        return None;
    };
    if ws.send(WsMessage::Text(req_msg.into())).await.is_err() {
        return None;
    }

    let mut best: Option<DirectoryRecord> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(3800);
    while tokio::time::Instant::now() < deadline {
        let Ok(Some(Ok(msg))) = tokio::time::timeout_at(deadline, ws.next()).await else {
            break;
        };
        let WsMessage::Text(txt) = msg else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) else {
            continue;
        };
        match v.get(0).and_then(|x| x.as_str()) {
            Some("EVENT") if v.get(1).and_then(|x| x.as_str()) == Some(sub_id.as_str()) => {
                let Some(ev_val) = v.get(2) else { continue };
                let Ok(ev) = serde_json::from_value::<NostrEvent>(ev_val.clone()) else {
                    continue;
                };
                if ev.kind != NOSTR_KIND_APP_DATA || !verify_event_signature(&ev) {
                    continue;
                }
                let rec_opt = decrypt_record(&code, cur_b, &ev.content)
                    .or_else(|| decrypt_record(&code, prev_b, &ev.content));
                let Some(rec) = rec_opt else {
                    continue;
                };
                if now.abs_diff(rec.ts) > MAX_RECORD_AGE_SECS {
                    continue;
                }
                if best.as_ref().map(|b| rec.ts > b.ts).unwrap_or(true) {
                    best = Some(rec);
                }
            }
            Some("EOSE") => break,
            _ => {}
        }
    }
    let _ = ws
        .send(WsMessage::Text(serde_json::json!(["CLOSE", sub_id]).to_string().into()))
        .await;
    let _ = ws.close(None).await;
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_encrypted_record_and_rejects_wrong_code() {
        let rec = DirectoryRecord {
            code: "K7M4X".into(),
            host_name: "Host-PC".into(),
            endpoint_addr_json: r#"{"id":"abc"}"#.into(),
            ts: 1_798_500_000,
            requires_approval: true,
            requires_passcode: false,
        };
        let b = hour_bucket(rec.ts);
        let ct = encrypt_record(&rec, b).unwrap();
        let dec = decrypt_record("k7m4x", b, &ct).expect("should decrypt");
        assert_eq!(dec.host_name, "Host-PC");
        assert_eq!(dec.endpoint_addr_json, r#"{"id":"abc"}"#);
        assert!(decrypt_record("Z9P2Q", b, &ct).is_none());
        assert!(decrypt_record("K7M4X", b + 1, &ct).is_none());
    }

    #[test]
    fn signs_and_verifies_nip01_event() {
        let sk = generate_signing_key();
        let rec = DirectoryRecord {
            code: "A2B3C".into(),
            host_name: "Desk".into(),
            endpoint_addr_json: "{}".into(),
            ts: 1_798_500_123,
            requires_approval: false,
            requires_passcode: false,
        };
        let ev = sign_directory_event(&sk, &rec, hour_bucket(rec.ts)).unwrap();
        assert_eq!(ev.kind, NOSTR_KIND_APP_DATA);
        assert!(verify_event_signature(&ev));

        let mut tampered = ev;
        tampered.content.push('a');
        assert!(!verify_event_signature(&tampered));
    }

    #[test]
    fn topic_tags_are_unique_per_code_and_hour() {
        let t1 = topic_tag_for("K7M4X", 100);
        let t2 = topic_tag_for("k7m4x", 100);
        let t3 = topic_tag_for("K7M4X", 101);
        let t4 = topic_tag_for("M8N5Y", 100);
        assert_eq!(t1, t2);
        assert_ne!(t1, t3);
        assert_ne!(t1, t4);
        assert_eq!(t1.len(), 64);
    }

    #[tokio::test]
    #[ignore]
    async fn live_nostr_directory_and_iroh_e2ee_round_trip() {
        use lydesk_core::{client_handshake, generate_code, host_handshake, ClientHello, Message};

        let host_ep = crate::p2p::bind_p2p_endpoint().await.expect("bind host iroh");
        let viewer_ep = crate::p2p::bind_p2p_endpoint().await.expect("bind viewer iroh");
        let _ = tokio::time::timeout(Duration::from_secs(8), host_ep.online()).await;
        let _ = tokio::time::timeout(Duration::from_secs(8), viewer_ep.online()).await;
        println!("Host Iroh addr: {:?}", host_ep.addr());

        let code = generate_code();
        let sk = generate_signing_key();
        let rec = DirectoryRecord {
            code: code.clone(),
            host_name: "LiveTestHost".into(),
            endpoint_addr_json: crate::p2p::serialize_endpoint_addr(&host_ep.addr()).unwrap(),
            ts: now_unix_secs(),
            requires_approval: false,
            requires_passcode: false,
        };

        // Check each relay individually so we know exactly which relays accept kind 30078!
        let bucket = hour_bucket(rec.ts);
        let ev = sign_directory_event(&sk, &rec, bucket).unwrap();
        let payload = serde_json::json!(["EVENT", ev]).to_string();
        for &relay in DEFAULT_NOSTR_RELAYS {
            let ok = publish_to_one(relay, payload.clone(), ev.id.clone()).await;
            println!("Relay publish {relay}: ok={ok}");
        }

        let found = lookup_record(DEFAULT_NOSTR_RELAYS, &code)
            .await
            .expect("live Nostr lookup must find published record");
        assert_eq!(found.host_name, "LiveTestHost");
        println!("Live Nostr lookup OK for code={code}");

        let target = crate::p2p::deserialize_endpoint_addr(&found.endpoint_addr_json).unwrap();
        let h_ep = host_ep.clone();
        let h_code = code.clone();
        let accept_task = tokio::spawn(async move {
            let incoming = h_ep.accept().await.expect("incoming conn");
            let conn = incoming.await.expect("accept conn");
            let via = crate::p2p::describe_connection_path(&conn);
            println!("Host accepted Iroh path: {via}");
            let stream = crate::p2p::accept_p2p_bi(&conn).await.expect("accept bi");
            let mut hs = host_handshake(stream, &h_code, None, None).await.expect("host hs");
            assert_eq!(hs.reader.recv().await.unwrap(), Message::Ping { ts_us: 4242 });
            hs.writer.send(&Message::Pong { ts_us: 4242 }).await.unwrap();
            tokio::time::sleep(Duration::from_millis(80)).await;
            conn.close(0u32.into(), b"done");
        });

        let conn = tokio::time::timeout(
            Duration::from_secs(15),
            viewer_ep.connect(target, crate::p2p::LYDESK_ALPN),
        )
        .await
        .expect("viewer connect timeout")
        .expect("viewer connect iroh");
        let via = crate::p2p::describe_connection_path(&conn);
        println!("Viewer connected Iroh path: {via}");
        let stream = crate::p2p::open_p2p_bi(&conn).await.expect("open bi");
        let hello = ClientHello {
            client_name: "LiveTestViewer".into(),
            view_only: false,
            supports_h264: true,
        };
        let mut cs = tokio::time::timeout(
            Duration::from_secs(10),
            client_handshake(stream, &code, None, &hello),
        )
        .await
        .expect("client hs timeout")
        .expect("client hs");
        cs.writer.send(&Message::Ping { ts_us: 4242 }).await.unwrap();
        let pong = tokio::time::timeout(Duration::from_secs(5), cs.reader.recv())
            .await
            .expect("pong timeout")
            .unwrap();
        assert_eq!(pong, Message::Pong { ts_us: 4242 });
        conn.close(0u32.into(), b"done");
        let _ = tokio::time::timeout(Duration::from_secs(5), accept_task).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), host_ep.close()).await;
        let _ = tokio::time::timeout(Duration::from_secs(5), viewer_ep.close()).await;
        println!("FULL LIVE NOSTR + IROH + E2EE ROUND-TRIP PASSED!");
    }
}
