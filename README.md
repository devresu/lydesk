# LyDesk

Ultra-fast, end-to-end encrypted peer-to-peer remote desktop written in **Rust** (Tauri 2 + native Windows DXGI capture + adaptive 60 FPS hybrid tile codec).

## Highlights

- **Instant 5-Character Code:** On launch, LyDesk automatically starts its built-in host server and issues a random unambiguous 5-character letter+digit code (e.g., `K7M4X`, excluding `0/O/1/I`).
- **Zero-Config LAN Discovery:** Two PCs on the same Wi-Fi/Ethernet discover each other instantly via UDP multicast/broadcast — just type the 5-character code and connect.
- **Direct IP & VPN Support:** Connect across VPNs, Tailscale, or port-forwarded routers using `CODE@IP:PORT`.
- **Internet-Wide Relay (`lydesk-relay`):** Includes a tiny self-hostable Rust rendezvous & encrypted byte-relay server so 5-character codes work across NATs worldwide without ever exposing plaintext screen contents.
- **60 FPS LYD1 Hybrid Codec:** Native **DXGI Desktop Duplication** with hardware dirty-rect partial copies (+ zero-copy GDI fallback), 1 ms Windows timer pacing (`timeBeginPeriod(1)`), 1-slot latest-frame mailboxes (zero queue lag), adaptive JPEG quality steering inside the 16.6 ms budget, and 64×64 dirty-tile diffing:
  - Uniform regions compress to **3 bytes** (`Solid`)
  - Text, code, and UI tiles compress losslessly with **LZ4** (razor sharp, zero blur)
  - Full-screen motion/video switches seamlessly to adaptive **JPEG** decoded off-main-thread
  - Zero-JSON authenticated loopback binary WebSocket bridge to the `<canvas>`
- **Real End-to-End Security:** Ephemeral **X25519** key exchange, stretched code-bound mutual authentication, optional salted **unattended passcode**, **ChaCha20-Poly1305** AEAD encryption, per-IP brute-force rate limiting, interactive approval prompt, safe key/button auto-release on disconnect, and global kill hotkey (`Ctrl+Alt+Shift+Q`).
- **Dual Cursors & Bottom Command Dock (v1.3.0):** See **both** pointers while controlling—your zero-latency white controller cursor (`You`) and the host user's real Windows cursor (`HostName`, pulsing when moved independently)—plus a sleek floating bottom command dock with **Hide Screen** (local blur `Ctrl+Shift+B` or real Windows `WDA_EXCLUDEFROMCAPTURE` host monitor blanking), **Control / Pause**, **2 Cursors** switcher & name tags, **Display Switcher**, **Quality**, **Fit / 1:1**, **Shortcuts**, **Send File**, **Save Screenshot (PNG)**, **Stats HUD** (top-left), **Fullscreen (`F11`)**, and **End**.
- **Measured Performance (v1.4.0, Windows 11, Intel HD 620, 1600×900):** Parallel AVX2 BGRA strip encoding hits **13.67 ms** on Fast/Low-Latency keyframes (2.8× faster than v1.3.0) and **1.83 ms** on dirty-rect deltas; DXGI uses `CopySubresourceRegion` GPU partial copies; viewer dual cursors run with zero React re-renders and zero layout reflows.

## Connecting Two Computers

1. **Same Network (LAN):** Both users open LyDesk. User A shares their 5-character code (`K7M4X`). User B enters `K7M4X` (or clicks the PC under *Nearby on LAN*) and connects.
2. **Direct IP / Tailscale / Port-Forward:** User B enters `CODE@HOST_IP:47920` (click **Copy invite** on the host card). Optional UPnP port mapping can be enabled in **Settings**.
3. **Across the Open Internet with Only a 5-Char Code:** Run the bundled `lydesk-relay` server on any small VPS or container host, then enter `your-relay:47922` (and optional access key) in **Settings → Network** on both PCs:
   ```bash
   cargo run --release -p lydesk-relay -- \
     --bind 0.0.0.0:47922 \
     --health-bind 127.0.0.1:47923 \
     --auth-key your-private-secret \
     --max-conns 1024 \
     --max-hosts 10000
   # or with Docker (includes /healthz check on :47923):
   docker build -f Dockerfile.relay -t lydesk-relay .
   docker run -p 47922:47922 -p 127.0.0.1:47923:47923 -e LYDESK_RELAY_KEY=your-private-secret lydesk-relay
   ```
   Endpoints on `--health-bind`: `GET /healthz` (readiness probe) and `GET /stats` (JSON metrics: online hosts, active bridges, total sessions, relayed bytes, rate-limit/auth counters).

   Server hardening included out of the box: 512 KB TCP send/recv tuning + keepalive, 64 KB bidirectional relay copy buffers, constant-time optional shared access key, per-IP sliding-window rate limits, per-host pending bridge cap, automatic code-collision rotation, clean unregister on code rotation, exponential reconnect backoff, graceful `Ctrl+C` shutdown, and instant LAN discovery beacons.

> **Note on Windows UAC:** Run LyDesk as Administrator on the host machine if you need to interact with elevated/admin windows or Task Manager.

## Building From Source

Prerequisites: Windows 10/11, Rust (`x86_64-pc-windows-msvc`), Node.js 20+, WebView2 Runtime (built into Windows 11).

Double-click `start.bat` or run:

```bash
npm install
npm run tauri build
cargo build --release -p lydesk-relay
```

Outputs:
- Portable desktop binary: `target/release/lydesk.exe`
- Windows NSIS installer: `target/release/bundle/nsis/`
- Standalone relay binary: `target/release/lydesk-relay.exe`

## Running Tests

```bash
cargo test --workspace
npx tsc --noEmit
```

## License

MIT
