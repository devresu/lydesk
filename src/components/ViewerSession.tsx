import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  Activity,
  Command,
  Maximize2,
  Minimize2,
  Paperclip,
  Pin,
  Power,
  RefreshCw,
  Scaling,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { domKeyToWinVk, RemoteCursorState, StreamClient } from "../lib/streamClient";
import type {
  FileTransferProgress,
  StreamPreset,
  ViewerSession,
  ViewerStats,
} from "../types";

interface Props {
  session: ViewerSession;
  defaultPreset: StreamPreset;
  defaultFps: 30 | 60;
  defaultCap: 0 | 1920 | 1600 | 1280 | 960;
  streamPort: number;
  streamToken: string;
  stats: ViewerStats | null;
  fileProgress: FileTransferProgress | null;
  onDisconnect: () => Promise<void>;
}

export function ViewerSessionView({
  session,
  defaultPreset,
  defaultFps,
  defaultCap,
  streamPort,
  streamToken,
  stats,
  fileProgress,
  onDisconnect,
}: Props) {
  const rootRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const streamRef = useRef<StreamClient | null>(null);

  const [fitMode, setFitMode] = useState<"fit" | "actual">("fit");
  const [preset, setPreset] = useState<StreamPreset>(defaultPreset);
  const [dockVisible, setDockVisible] = useState(true);
  const [dockPinned, setDockPinned] = useState(false);
  const [showStats, setShowStats] = useState(true);
  const [showShortcuts, setShowShortcuts] = useState(false);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [canvasRes, setCanvasRes] = useState<{ w: number; h: number }>({ w: 0, h: 0 });
  const [cursor, setCursor] = useState<RemoteCursorState | null>(null);
  const [dropActive, setDropActive] = useState(false);

  const hideTimerRef = useRef<number | null>(null);

  // Connect zero-JSON binary WebSocket bridge
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const client = new StreamClient(
      canvas,
      (w, h) => setCanvasRes({ w, h }),
      (c) => setCursor(c)
    );
    client.connect(streamPort, streamToken, () => {
      void invoke("request_keyframe");
    });
    streamRef.current = client;

    // Auto-hide dock after 3s unless pinned
    hideTimerRef.current = window.setTimeout(() => {
      setDockVisible(false);
    }, 3200);

    rootRef.current?.focus();

    // Listen for OS drag-and-drop file transfer onto viewer window
    let unlistenDrop: (() => void) | null = null;
    void getCurrentWindow()
      .onDragDropEvent((event) => {
        if (event.payload.type === "enter" || event.payload.type === "over") {
          setDropActive(true);
        } else if (event.payload.type === "leave") {
          setDropActive(false);
        } else if (event.payload.type === "drop") {
          setDropActive(false);
          for (const p of event.payload.paths) {
            void invoke("send_file", { filePath: p });
          }
        }
      })
      .then((fn) => {
        unlistenDrop = fn;
      })
      .catch(() => {});

    return () => {
      if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
      if (unlistenDrop) unlistenDrop();
      client.sendReleaseAll();
      client.close();
      streamRef.current = null;
    };
  }, [streamPort, streamToken]);

  function revealDockTemporarily() {
    setDockVisible(true);
    if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
    if (!dockPinned) {
      hideTimerRef.current = window.setTimeout(() => {
        setShowShortcuts(false);
        setDockVisible(false);
      }, 2800);
    }
  }

  function normalizedCoords(clientX: number, clientY: number): [number, number] | null {
    const canvas = canvasRef.current;
    if (!canvas) return null;
    const rect = canvas.getBoundingClientRect();
    if (rect.width <= 0 || rect.height <= 0) return null;
    const nx = Math.max(0, Math.min(1, (clientX - rect.left) / rect.width));
    const ny = Math.max(0, Math.min(1, (clientY - rect.top) / rect.height));
    return [Math.round(nx * 65535), Math.round(ny * 65535)];
  }

  function mapDomButton(btn: number): number {
    switch (btn) {
      case 0: return 0; // Left
      case 2: return 1; // Right
      case 1: return 2; // Middle
      case 3: return 3; // X1
      case 4: return 4; // X2
      default: return 0;
    }
  }

  function handleMouseMove(e: React.MouseEvent<HTMLCanvasElement>) {
    if (!session.allow_control) return;
    const c = normalizedCoords(e.clientX, e.clientY);
    if (c) streamRef.current?.sendMouseMove(c[0], c[1]);
  }

  function handleMouseDown(e: React.MouseEvent<HTMLCanvasElement>) {
    rootRef.current?.focus();
    setShowShortcuts(false);
    if (!session.allow_control) return;
    e.preventDefault();
    const c = normalizedCoords(e.clientX, e.clientY);
    if (c) streamRef.current?.sendMouseButton(mapDomButton(e.button), true, c[0], c[1]);
  }

  function handleMouseUp(e: React.MouseEvent<HTMLCanvasElement>) {
    if (!session.allow_control) return;
    e.preventDefault();
    const c = normalizedCoords(e.clientX, e.clientY);
    if (c) streamRef.current?.sendMouseButton(mapDomButton(e.button), false, c[0], c[1]);
  }

  function handleWheel(e: React.WheelEvent<HTMLCanvasElement>) {
    if (!session.allow_control) return;
    e.preventDefault();
    // Standard Windows WHEEL_DELTA is 120 per notch
    const dy = Math.round(-e.deltaY * 1.2);
    const dx = Math.round(e.deltaX * 1.2);
    if (dx !== 0 || dy !== 0) {
      streamRef.current?.sendWheel(dx, dy);
    }
  }

  function handleKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    if (!session.allow_control) return;
    // Allow local Ctrl+Alt+Shift+Q emergency escape
    if (e.ctrlKey && e.altKey && e.shiftKey && e.code === "KeyQ") {
      return;
    }
    e.preventDefault();
    e.stopPropagation();
    const mapped = domKeyToWinVk(e.nativeEvent);
    if (mapped) {
      streamRef.current?.sendKey(mapped.vk, 0, mapped.extended, true);
    }
  }

  function handleKeyUp(e: React.KeyboardEvent<HTMLDivElement>) {
    if (!session.allow_control) return;
    e.preventDefault();
    e.stopPropagation();
    const mapped = domKeyToWinVk(e.nativeEvent);
    if (mapped) {
      streamRef.current?.sendKey(mapped.vk, 0, mapped.extended, false);
    }
  }

  async function handleQualityChange(next: StreamPreset) {
    setPreset(next);
    const cfg =
      next === "ultra"
        ? { preset: "ultra", targetFps: 60, maxWidth: 0 }
        : next === "low_latency"
        ? { preset: "low_latency", targetFps: 60, maxWidth: Math.min(defaultCap || 1600, 1600) }
        : next === "bandwidth"
        ? { preset: "bandwidth", targetFps: 30, maxWidth: 1280 }
        : { preset: "balanced", targetFps: defaultFps, maxWidth: defaultCap || 1920 };
    await invoke("set_quality", cfg);
  }

  async function handleMonitorChange(idx: number) {
    await invoke("select_monitor", { index: idx });
  }

  async function handleSendFile() {
    const selected = await openDialog({ multiple: false, directory: false });
    if (typeof selected === "string") {
      await invoke("send_file", { filePath: selected });
    }
  }

  async function toggleFullscreen() {
    const win = getCurrentWindow();
    const next = !isFullscreen;
    await win.setFullscreen(next);
    setIsFullscreen(next);
  }

  async function handleDisconnectClick() {
    if (isFullscreen) {
      await getCurrentWindow().setFullscreen(false).catch(() => {});
    }
    await onDisconnect();
  }

  // Compute cursor overlay position relative to the actual rendered canvas rect
  const cursorStyle = (() => {
    if (!cursor || !cursor.visible || !canvasRef.current || !cursor.dataUrl) return null;
    const rect = canvasRef.current.getBoundingClientRect();
    const wrap = canvasRef.current.parentElement?.getBoundingClientRect();
    if (!wrap || rect.width <= 0 || rect.height <= 0) return null;
    const x = rect.left - wrap.left + (cursor.xNorm / 65535) * rect.width - cursor.hotspotX;
    const y = rect.top - wrap.top + (cursor.yNorm / 65535) * rect.height - cursor.hotspotY;
    return {
      left: `${x}px`,
      top: `${y}px`,
      width: `${cursor.width}px`,
      height: `${cursor.height}px`,
    };
  })();

  const isDockShown = dockPinned || dockVisible;
  const mbps = stats ? (stats.bitrate_kbps / 1000).toFixed(2) : "0.00";

  return (
    <div
      ref={rootRef}
      className="viewer-root"
      tabIndex={0}
      onKeyDown={handleKeyDown}
      onKeyUp={handleKeyUp}
      onBlur={() => streamRef.current?.sendReleaseAll()}
      onContextMenu={(e) => e.preventDefault()}
    >
      <div
        className="viewer-dock-hotspot"
        onMouseEnter={revealDockTemporarily}
      />

      <div
        className={`viewer-dock ${isDockShown ? "visible" : ""}`}
        onMouseEnter={() => {
          if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
          setDockVisible(true);
        }}
        onMouseLeave={() => {
          if (!dockPinned && !showShortcuts) {
            hideTimerRef.current = window.setTimeout(() => setDockVisible(false), 1200);
          }
        }}
      >
        <span className="dock-label">
          <span className="status-dot live" />
          {session.host_name || session.target}
        </span>

        <div className="dock-sep" />

        {session.monitors.length > 1 && (
          <select
            className="dock-select"
            value={session.active_monitor}
            onChange={(e) => void handleMonitorChange(Number(e.target.value))}
            title="Switch display"
          >
            {session.monitors.map((m) => (
              <option key={m.index} value={m.index}>
                {m.name} ({m.width}×{m.height})
              </option>
            ))}
          </select>
        )}

        <select
          className="dock-select"
          value={preset}
          onChange={(e) => void handleQualityChange(e.target.value as StreamPreset)}
          title="Stream quality"
        >
          <option value="low_latency">Fast · Low Latency</option>
          <option value="balanced">Balanced · 60</option>
          <option value="ultra">Ultra · Native</option>
          <option value="bandwidth">Saver · 30</option>
        </select>

        <button
          type="button"
          className={`dock-btn ${fitMode === "actual" ? "active" : ""}`}
          onClick={() => setFitMode((m) => (m === "fit" ? "actual" : "fit"))}
          title="Toggle Fit / 1:1 scale"
        >
          <Scaling size={13} />
          {fitMode === "fit" ? "Fit" : "1:1"}
        </button>

        <button
          type="button"
          className="dock-btn"
          onClick={() => setShowShortcuts((v) => !v)}
          title="Send Windows shortcut"
        >
          <Command size={13} />
          Keys
        </button>

        {session.allow_files && (
          <button
            type="button"
            className="dock-btn"
            onClick={() => void handleSendFile()}
            title="Send file (or drag & drop)"
          >
            <Paperclip size={13} />
          </button>
        )}

        <button
          type="button"
          className="dock-btn"
          onClick={() => void invoke("request_keyframe")}
          title="Force full refresh"
        >
          <RefreshCw size={13} />
        </button>

        <button
          type="button"
          className={`dock-btn ${showStats ? "active" : ""}`}
          onClick={() => setShowStats((v) => !v)}
          title="Toggle performance stats"
        >
          <Activity size={13} />
        </button>

        <button
          type="button"
          className={`dock-btn ${dockPinned ? "active" : ""}`}
          onClick={() => setDockPinned((v) => !v)}
          title={dockPinned ? "Unpin toolbar" : "Pin toolbar"}
        >
          <Pin size={13} />
        </button>

        <button
          type="button"
          className="dock-btn"
          onClick={() => void toggleFullscreen()}
          title="Toggle fullscreen"
        >
          {isFullscreen ? <Minimize2 size={13} /> : <Maximize2 size={13} />}
        </button>

        <div className="dock-sep" />

        <button
          type="button"
          className="dock-btn active"
          onClick={() => void handleDisconnectClick()}
        >
          <Power size={13} />
          Exit
        </button>
      </div>

      {showShortcuts && (
        <div className="dock-menu">
          {[
            { id: "win", label: "Start Menu", keys: "Win" },
            { id: "alt_tab", label: "Switch App", keys: "Alt+Tab" },
            { id: "task_mgr", label: "Task Manager", keys: "Ctrl+Shift+Esc" },
            { id: "desktop", label: "Show Desktop", keys: "Win+D" },
            { id: "run", label: "Run Dialog", keys: "Win+R" },
            { id: "lock", label: "Lock PC", keys: "Win+L" },
          ].map((s) => (
            <button
              key={s.id}
              type="button"
              onClick={() => {
                void invoke("send_shortcut", { shortcut: s.id });
                setShowShortcuts(false);
                rootRef.current?.focus();
              }}
            >
              <span>{s.label}</span>
              <span className="mono" style={{ color: "#71717a", fontSize: 11 }}>
                {s.keys}
              </span>
            </button>
          ))}
        </div>
      )}

      <div className="viewer-canvas-wrap">
        <canvas
          ref={canvasRef}
          className={`viewer-canvas ${fitMode === "fit" ? "fit" : ""} ${
            cursor?.visible && cursor.dataUrl && session.allow_control
              ? "hide-local-cursor"
              : ""
          }`}
          onMouseMove={handleMouseMove}
          onMouseDown={handleMouseDown}
          onMouseUp={handleMouseUp}
          onWheel={handleWheel}
        />
        {cursorStyle && cursor?.dataUrl && (
          <img
            src={cursor.dataUrl}
            alt=""
            style={{
              position: "absolute",
              pointerEvents: "none",
              userSelect: "none",
              ...cursorStyle,
            }}
          />
        )}
      </div>

      {dropActive && (
        <div
          style={{
            position: "fixed",
            inset: 24,
            zIndex: 55,
            borderRadius: 18,
            border: "2px dashed rgba(255,255,255,0.65)",
            background: "rgba(9,9,11,0.72)",
            backdropFilter: "blur(6px)",
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            fontSize: 18,
            fontWeight: 600,
            color: "#fafafa",
            pointerEvents: "none",
          }}
        >
          Drop file to send to {session.host_name || "host"}
        </div>
      )}

      {showStats && stats && (
        <div className="stats-hud">
          <div>
            <span>FPS</span>
            {stats.fps.toFixed(1)}
          </div>
          <div>
            <span>RTT</span>
            {stats.rtt_ms.toFixed(1)} ms
          </div>
          <div>
            <span>BW</span>
            {mbps} Mbps
          </div>
          <div>
            <span>CAP</span>
            {stats.capture_ms.toFixed(1)} ms
          </div>
          <div>
            <span>ENC</span>
            {stats.encode_ms.toFixed(1)} ms
          </div>
          <div>
            <span>DEC</span>
            {stats.decode_ms.toFixed(1)} ms
          </div>
          <div style={{ gridColumn: "1 / -1", color: "#a1a1aa", fontSize: 10.5 }}>
            {canvasRes.w > 0 ? `${canvasRes.w}×${canvasRes.h}` : `${stats.width}×${stats.height}`} · {stats.transport_mode} · {stats.codec_name}
            {!session.allow_control ? " · View Only" : ""}
            {session.elevated_warning ? " · Host non-admin" : ""}
          </div>
        </div>
      )}

      {fileProgress && (
        <div className="file-pill">
          <div style={{ display: "flex", justifyContent: "space-between", gap: 10 }}>
            <span style={{ fontWeight: 500, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {fileProgress.name || "File transfer"}
            </span>
            <span className="mono" style={{ fontSize: 11, color: "#a1a1aa" }}>
              {fileProgress.status}
            </span>
          </div>
          {fileProgress.total > 0 && (
            <div className="progress-track">
              <div
                className="progress-fill"
                style={{
                  width: `${Math.min(100, Math.round((fileProgress.sent / fileProgress.total) * 100))}%`,
                }}
              />
            </div>
          )}
          {fileProgress.message && (
            <span style={{ fontSize: 11, color: "#a1a1aa" }}>{fileProgress.message}</span>
          )}
        </div>
      )}

      {session.notice && (
        <div className="toast" style={{ bottom: 68 }}>
          {session.notice}
        </div>
      )}
    </div>
  );
}
