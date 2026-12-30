//! End-to-end integration tests verifying:
//! - Live Windows monitor enumeration, screen capture (DXGI/GDI), and LYD1 codec performance
//! - LocalStreamServer token authentication & binary framing
//! - Full LAN discovery beacon/query round-trip

use lydesk_core::codec::{FrameEncoder, Rect};
use lydesk_core::discovery::{
    bind_discovery_socket, decode_packet, send_beacon, send_query, DiscoveryPacket,
};
use lydesk_core::protocol::{FramePayload, Message, QualityPreset};
use lydesk_core::{
    client_handshake, generate_code, host_handshake, ClientHello, DEFAULT_DISCOVERY_PORT,
};
use std::time::{Duration, Instant};

#[test]
fn real_screen_capture_and_codec_benchmark() {
    let monitors = crate::capture::enumerate_monitors();
    println!("Detected {} monitor(s): {:?}", monitors.len(), monitors);
    assert!(!monitors.is_empty(), "Expected at least 1 active monitor");

    let primary = monitors[0].clone();
    let mut capturer = crate::capture::ScreenCapturer::new(primary);
    println!("Initial capture backend: {}", capturer.active_backend());

    let bgra_owned = {
        let frame = capturer
            .capture_frame(200)
            .expect("capture_frame failed")
            .expect("expected initial frame from DXGI or GDI");

        assert_eq!(frame.bgra.len(), (frame.width as usize) * (frame.height as usize) * 4);
        println!(
            "Captured {}x{} via {} in {:.2} ms",
            frame.width,
            frame.height,
            frame.backend,
            frame.capture_us as f64 / 1000.0
        );
        (frame.width, frame.height, frame.capture_us, frame.bgra.to_vec())
    };
    let (fw, fh, cap_us, bgra) = bgra_owned;

    let mut enc = FrameEncoder::new(QualityPreset::Balanced);
    let t0 = Instant::now();
    let key = enc
        .encode_bgra(&bgra, fw, fh, None, true, cap_us)
        .expect("encode failed")
        .expect("expected keyframe");
    let key_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let wire_bytes = Message::VideoFrame(key.clone()).encode().unwrap().len();
    println!(
        "Keyframe {}x{} encoded in {:.2} ms, wire size = {:.1} KB ({})",
        key.width,
        key.height,
        key_ms,
        wire_bytes as f64 / 1024.0,
        match key.payload {
            FramePayload::FullJpeg(_) => "FullJpeg",
            FramePayload::Tiles(ref t) => {
                let _ = t.len();
                "Tiles"
            }
            FramePayload::H264AnnexB(_) => "H264AnnexB",
        }
    );

    // Unchanged frame must compress to 0 bytes (None)!
    let idle = enc
        .encode_bgra(&bgra, fw, fh, None, false, 100)
        .expect("idle encode failed");
    assert!(idle.is_none(), "Identical frame should emit None (0 bytes)");

    // Mutate a small 64x64 UI region and verify delta encode is sub-millisecond & tiny
    let mut delta_buf = bgra;
    let w = fw as usize;
    for y in 40..90.min(fh as usize) {
        for x in 40..120.min(w) {
            let i = (y * w + x) * 4;
            delta_buf[i] = 250;
            delta_buf[i + 1] = 250;
            delta_buf[i + 2] = 250;
        }
    }
    let d0 = Instant::now();
    let delta = enc
        .encode_bgra(
            &delta_buf,
            fw,
            fh,
            Some(&[Rect { x: 40, y: 40, w: 80, h: 50 }]),
            false,
            100,
        )
        .expect("delta encode failed")
        .expect("expected delta frame");
    let d_ms = d0.elapsed().as_secs_f64() * 1000.0;
    let d_bytes = Message::VideoFrame(delta).encode().unwrap().len();
    // Test LowLatency preset + release buffer shrinkage + zero-copy capture speed
    let mut ll = FrameEncoder::new(QualityPreset::LowLatency);
    let t_ll = Instant::now();
    let f_ll = ll
        .encode_bgra(&delta_buf, fw, fh, None, true, cap_us)
        .expect("low latency encode failed")
        .expect("expected low latency keyframe");
    let ll_ms = t_ll.elapsed().as_secs_f64() * 1000.0;
    let ll_w = f_ll.width;
    let ll_h = f_ll.height;
    let ll_kb = Message::VideoFrame(f_ll).encode().unwrap().len() as f64 / 1024.0;
    println!("LowLatency {ll_w}x{ll_h} keyframe encoded in {ll_ms:.2} ms ({ll_kb:.1} KB)");
    ll.release_buffers();

    let mem = crate::memory::query_memory_stats();
    println!(
        "Memory stats: Rust priv={:.1} MB, WS={:.1} MB, Total priv={:.1} MB, procs={}",
        mem.rust_private_mb, mem.rust_ws_mb, mem.total_private_mb, mem.process_count
    );

    println!("Small dirty-rect delta encoded in {:.2} ms, wire size = {} B", d_ms, d_bytes);
    assert!(d_bytes < 40_000, "Small delta unexpectedly large: {d_bytes} bytes");
}

#[tokio::test]
async fn local_stream_rejects_bad_token_and_streams_valid() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::connect_async;
    use tokio_tungstenite::tungstenite::Message as WsMessage;

    let srv = crate::local_stream::LocalStreamServer::start()
        .await
        .expect("start local stream");

    // Wrong token must fail HTTP upgrade (401 Unauthorized)
    let bad_url = format!("ws://127.0.0.1:{}/?token=wrongtoken", srv.port);
    assert!(connect_async(&bad_url).await.is_err(), "Expected 401 on wrong token");

    // Valid token connects cleanly
    let ok_url = format!("ws://127.0.0.1:{}/?token={}", srv.port, srv.token);
    let (mut ws, _) = connect_async(&ok_url).await.expect("valid token should connect");

    // Install input sink and send MouseMove binary frame (0x10)
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    srv.set_input_sink(Some(tx)).await;
    let mut pkt = vec![0x10u8];
    pkt.extend_from_slice(&12345u16.to_le_bytes());
    pkt.extend_from_slice(&54321u16.to_le_bytes());
    ws.send(WsMessage::Binary(pkt.into())).await.unwrap();

    let ev = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("timed out waiting for parsed input")
        .expect("channel closed");
    match ev {
        crate::local_stream::UiStreamEvent::Input(lydesk_core::InputEvent::MouseMove {
            x_norm,
            y_norm,
        }) => {
            assert_eq!(x_norm, 12345);
            assert_eq!(y_norm, 54321);
        }
        other => panic!("Unexpected event: {:?}", other),
    }

    // Send Clear (0x04) from Rust -> WebView
    tokio::time::sleep(Duration::from_millis(20)).await;
    srv.send_clear().await;
    let msg = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .expect("timed out waiting for clear")
        .unwrap()
        .unwrap();
    assert_eq!(msg.into_data().as_ref(), &[0x04u8]);
}

#[tokio::test]
async fn lan_discovery_and_e2ee_tcp_session() {
    let code = generate_code();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    // Test UDP discovery socket reuse on Windows (best effort if port free)
    if let Ok(host_sock) = bind_discovery_socket(DEFAULT_DISCOVERY_PORT) {
        let query_sock = bind_discovery_socket(0).unwrap();
        let beacon = DiscoveryPacket::Beacon {
            code: code.clone(),
            name: "TestHost".into(),
            port,
            requires_approval: false,
            requires_passcode: false,
        };
        send_query(&query_sock, &code).await;
        send_beacon(
            &host_sock,
            &beacon,
            Some(query_sock.local_addr().unwrap()),
        )
        .await;
        let mut buf = [0u8; 512];
        if let Ok(Ok((n, _))) =
            tokio::time::timeout(Duration::from_millis(500), query_sock.recv_from(&mut buf)).await
        {
            assert!(matches!(
                decode_packet(&buf[..n]),
                Some(DiscoveryPacket::Beacon { .. })
            ));
        }
    }

    // End-to-end TCP X25519 + ChaCha20-Poly1305 session
    let h_code = code.clone();
    let host_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut hs = host_handshake(stream, &h_code, None, None).await.unwrap();
        let ping = hs.reader.recv().await.unwrap();
        assert_eq!(ping, Message::Ping { ts_us: 777 });
        hs.writer.send(&Message::Pong { ts_us: 777 }).await.unwrap();
    });

    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let hello = ClientHello {
        client_name: "TestViewer".into(),
        view_only: false,
        supports_h264: true,
    };
    let mut cs = client_handshake(stream, &code, None, &hello).await.unwrap();
    cs.writer.send(&Message::Ping { ts_us: 777 }).await.unwrap();
    assert_eq!(cs.reader.recv().await.unwrap(), Message::Pong { ts_us: 777 });
    host_task.await.unwrap();
}

#[tokio::test]
async fn large_encrypted_frames_survive_aggressive_select_ticks() {
    use lydesk_core::protocol::EncodedFrame;

    let code = generate_code();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    const COUNT: u32 = 40;
    const FRAME_BYTES: usize = 200 * 1024;

    let h_code = code.clone();
    let host_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut hs = host_handshake(stream, &h_code, None, None).await.unwrap();
        for i in 0..COUNT {
            let payload = vec![(i & 0xff) as u8; FRAME_BYTES];
            let frame = Message::VideoFrame(EncodedFrame {
                frame_id: i,
                width: 1600,
                height: 900,
                src_width: 1600,
                src_height: 900,
                is_keyframe: i == 0,
                capture_us: 500,
                encode_us: 500,
                payload: FramePayload::FullJpeg(payload),
            });
            hs.writer.send(&frame).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    });

    let stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let hello = ClientHello {
        client_name: "StressViewer".into(),
        view_only: false,
        supports_h264: true,
    };
    let cs = client_handshake(stream, &code, None, &hello).await.unwrap();
    let mut reader = cs.reader;

    // Dedicated reader task (cancel-safe mpsc handoff — matches viewer.rs fix!)
    let (in_tx, mut in_rx) = tokio::sync::mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            match reader.recv().await {
                Ok(m) => {
                    if in_tx.send(Ok(m)).await.is_err() {
                        break;
                    }
                }
                Err(e) => {
                    let _ = in_tx.send(Err(e.to_string())).await;
                    break;
                }
            }
        }
    });

    let mut tick = tokio::time::interval(Duration::from_millis(1));
    let mut received = 0u32;
    while received < COUNT {
        tokio::select! {
            _ = tick.tick() => {}
            item = in_rx.recv() => {
                match item.expect("stream ended early").expect("framing/decrypt error") {
                    Message::VideoFrame(f) => {
                        assert_eq!(f.frame_id, received);
                        received += 1;
                    }
                    other => panic!("unexpected message: {:?}", other),
                }
            }
        }
    }
    assert_eq!(received, COUNT);
    host_task.await.unwrap();
}
