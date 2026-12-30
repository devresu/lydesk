# LyDesk

Ultra-fast, end-to-end encrypted peer-to-peer remote desktop written in **Rust** (Tauri 2 + native Windows DXGI capture + **Hardware GPU H.264 MFT + WebCodecs** + lossless LYD1 tile fallback).

## Highlights

- **Instant 5-Character Code:** On launch, LyDesk automatically starts its built-in host server and issues a random unambiguous 5-character letter+digit code (e.g., `K7M4X`, excluding `0/O/1/I`).
- **Works on LAN & Across the Country — Zero Server Setup (v2.0.0):**
  - **Same Network (LAN):** Zero-config UDP multicast/broadcast discovery (`239.255.47.92:47921`) with <1 ms RTT.
  - **Global Serverless P2P (Iroh + Encrypted WSS 443 Directory):** Open LyDesk on both PCs, share the 5-character code, and connect anywhere in the world — **no server to host, no credit card, no router port-forwarding**. Uses encrypted NIP-78 replaceable events over port-443 WSS Nostr relays (`relay.damus.io`, `nos.lol`, `relay.primal.net`, `offchain.pub`) to resolve `code → EndpointAddr` (ciphertext only; relays never see the code or IPs), then dials via **Iroh QUIC** with **automatic UDP hole punching** and built-in **NAT-PMP/PCP/UPnP portmapper**.
  - **Strict Firewall / Symmetric NAT Fallback:** If a firewall or symmetric NAT blocks direct UDP, both signaling (WSS port 443) and Iroh's relay fallback (HTTPS/TLS port 443) keep the encrypted session connected seamlessly, and Iroh continuously tries to upgrade to direct P2P mid-session.
  - **Direct IP / Tailscale / Optional Self-Hosted Relay:** Still supports `CODE@IP:PORT` and optional custom `lydesk-relay` servers (`fly.toml`, `railway.json`, `render.yaml`) if you want your own private infrastructure.
- **Zero-Copy GPU-to-GPU H.264 + BBRv3 QUIC Engine (v3.1.0):**
  - **Zero-Copy GPU Capture → Encode:** DXGI Desktop Duplication shares its `ID3D11Device` directly with Windows Media Foundation Hardware H.264 MFTs (**Intel QuickSync**, **NVIDIA NVENC**, **AMD AMF**) and **D3D11 `ID3D11VideoProcessor`**, converting BGRA → BT.709 NV12 (plus GPU hardware scaling) entirely in VRAM with **zero CPU pixel copies** and boosted capture thread priority.
  - **4 Stream Plans:** **Fastest** (`12 Mbps`, ultra-low latency), **Fast** (`22 Mbps`, Native), **Balanced** (`32 Mbps`, Native High profile), and **High Quality** (`50 Mbps`, peak `80 Mbps`, `Q=97` near-native sharpness) — plus automatic fallback to Media Foundation SW H.264 or **LYD1 Lossless Hybrid Tiles**.
  - **Lower Ping & Stronger Server/P2P Engine:** Iroh QUIC powered by **Google BBRv3 congestion control** (no Cubic bufferbloat ping spikes), **2 ms ACK frequency**, **20 ms initial RTT**, **2 s NAT pinhole keepalive**, **PMTUD**, **single-syscall encrypted framing**, **priority-drained Pong/cursor lanes**, **500 Hz instant-edge mouse input**, **8 MB TCP buffers + DSCP EF QoS**, and an upgraded **`lydesk-relay`** server (256 KB concurrent idle-watched bridges with no 5-minute active kill, parallel `BridgeReady`, 4096 max connections).
  - **Viewer GPU Decoding:** Hardware-accelerated **WebCodecs `VideoDecoder`** (`prefer-hardware`, `optimizeForLatency: true`) renders `VideoFrame`s straight to `<canvas>` in `< 1 ms` with automatic live fallback (`0x17` → `LYD1`) so you never see a black screen.
- **Real End-to-End Security:** Ephemeral **X25519** key exchange, stretched code-bound mutual authentication, optional salted **unattended passcode**, **ChaCha20-Poly1305** AEAD encryption, per-IP brute-force rate limiting, interactive approval prompt, safe key/button auto-release, partial-file cleanup on disconnect, strict file-chunk offset verification, and global kill hotkey (`Ctrl+Alt+Shift+Q`).
- **Dual Cursors & Bottom Command Dock:** See **both** pointers while controlling—your zero-latency white controller cursor (`You`, 250 Hz coalescing, zero React re-renders / zero reflow) and the host user's real Windows cursor (`HostName`, pulsing when moved independently)—plus **Hide Screen** (local blur `Ctrl+Shift+B` or real Windows `WDA_EXCLUDEFROMCAPTURE` host monitor blanking), **Control / Pause**, **2 Cursors** switcher, **Display Switcher**, **Quality**, **Live FPS (`60/120/144/240/Max`)**, **Fit / 1:1**, **Shortcuts**, **Send File**, **Save Screenshot (PNG)**, **Stats HUD** (updates to `0 fps` when idle), **Fullscreen (`F11`)**, and **End**.
- **Built-In GitHub Auto-Updater (v1.6.0):** Checks `devresu/lydesk` latest GitHub Release on launch (or manually via **Settings → General → Check now**). Compares semantic versions, asks before updating with release notes, strictly validates HTTPS GitHub hosts, verifies **SHA-256** checksums, and updates both **portable `LyDesk.exe`** (atomic rename swap + rollback) and **NSIS installs** cleanly.

## Connecting Two Computers

1. **Same Network (LAN):** Both users open LyDesk. User A shares their 5-character code (`K7M4X`). User B enters `K7M4X` (or clicks the PC under *Nearby on LAN*) and connects.
2. **Direct IP / Tailscale / Port-Forward:** User B enters `CODE@HOST_IP:47920` (click **Copy invite** on the host card). Optional UPnP port mapping can be enabled in **Settings**.
3. **Across the Open Internet with Only a 5-Char Code:** Run the bundled `lydesk-relay` server on any small VPS or container host, then enter `your-relay:47922` (and optional access key) in **Settings → Network** on both PCs:
   ```bash
   # One-command cloud deploy configs included in the repo root:
   fly launch --copy-config   # uses fly.toml (TCP 47922 + HTTP /healthz 47923)
   # Or deploy Dockerfile.relay on Railway (railway.json) or Render (render.yaml)

   # Or self-host directly on any VPS:
   cargo run --release -p lydesk-relay -- \
     --bind 0.0.0.0:47922 \
     --health-bind 127.0.0.1:47923 \
     --auth-key your-private-secret \
     --max-conns 1024 \
     --max-hosts 10000
   # Or with Docker (includes /healthz check on :47923):
   docker build -f Dockerfile.relay -t lydesk-relay .
   docker run -p 47922:47922 -p 127.0.0.1:47923:47923 -e LYDESK_RELAY_KEY=your-private-secret lydesk-relay
   ```
   Optional compile-time default relay for your own builds: set `LYDESK_DEFAULT_RELAY=relay.yourdomain.com:47922` before running `cargo build --release` / `npm run tauri build`.

   Endpoints on `--health-bind`: `GET /healthz` (readiness probe) and `GET /stats` (JSON metrics: online hosts, active bridges, total sessions, relayed bytes, rate-limit/auth counters).

   Server hardening included out of the box: **2 MB** TCP send/recv tuning + keepalive, **128 KB** bidirectional relay copy buffers, constant-time optional shared access key, per-IP sliding-window rate limits, per-host pending bridge cap, automatic code-collision rotation, clean unregister on code rotation, exponential reconnect backoff, graceful `Ctrl+C` shutdown, and instant LAN discovery beacons.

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
