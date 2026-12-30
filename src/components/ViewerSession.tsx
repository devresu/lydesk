import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import {
  Activity,
  Camera,
  Command,
  Eye,
  EyeOff,
  Hand,
  Maximize2,
  Minimize2,
  Monitor,
  MoreHorizontal,
  MousePointer,
  MousePointer2,
  Paperclip,
  Pin,
  Power,
  RefreshCw,
  Scaling,
  Shield,
} from "lucide-react";
import { useEffect, useRef, useState } from "react";
import {
  domKeyToWinVk,
  RemoteCursorMove,
  RemoteCursorShape,
  StreamClient,
} from "../lib/streamClient";
import type {
  FileTransferProgress,
  StreamPreset,
  TargetFps,
  ViewerSession,
  ViewerStats,
} from "../types";

type CursorMode = "both" | "host" | "local";
type OpenMenu = "none" | "privacy" | "cursors" | "more" | "shortcuts";

interface Props {
  session: ViewerSession;
  defaultPreset: StreamPreset;
  defaultFps: TargetFps;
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
  const wrapRef = useRef<HTMLDivElement>(null);
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const streamRef = useRef<StreamClient | null>(null);
  const localCursorRef = useRef<HTMLDivElement>(null);
  const hostCursorRef = useRef<HTMLDivElement>(null);
  const lastLocalMoveAtRef = useRef<number>(0);
  const lastSentMoveAtRef = useRef<number>(0);
  const lastSentCoordsRef = useRef<[number, number]>([-1, -1]);
  const lastHostMoveRef = useRef<RemoteCursorMove | null>(null);
  const cachedRectsRef = useRef<{
    cw: number;
    ch: number;
    cl: number;
    ct: number;
    wl: number;
    wt: number;
  }>({ cw: 0, ch: 0, cl: 0, ct: 0, wl: 0, wt: 0 });
  const hideTimerRef = useRef<number | null>(null);

  const [fitMode, setFitMode] = useState<"fit" | "actual">("fit");
  const [preset, setPreset] = useState<StreamPreset>(defaultPreset);
  const [targetFps, setTargetFps] = useState<TargetFps>(defaultFps);
  const [dockVisible, setDockVisible] = useState(true);
  const [dockPinned, setDockPinned] = useState(true);
  const [showStats, setShowStats] = useState(true);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [canvasRes, setCanvasRes] = useState<{ w: number; h: number }>({ w: 0, h: 0 });
  const [hostShape, setHostShape] = useState<RemoteCursorShape | null>(null);
  const [localInside, setLocalInside] = useState(false);
  const [cursorMode, setCursorMode] = useState<CursorMode>("both");
  const [showCursorLabels, setShowCursorLabels] = useState(true);
  const [controlPaused, setControlPaused] = useState(false);
  const [localHidden, setLocalHidden] = useState(false);
  const [openMenu, setOpenMenu] = useState<OpenMenu>("none");
  const [dropActive, setDropActive] = useState(false);
  const [viewerToast, setViewerToast] = useState<string | null>(null);

  const canSendInput = session.allow_control && !controlPaused && !localHidden;

  function flashToast(msg: string) {
    setViewerToast(msg);
    window.setTimeout(() => {
      setViewerToast((cur) => (cur === msg ? null : cur));
    }, 2400);
  }

  // Recompute cached DOM rects ONLY on resize/layout change (zero reflow during mouse moves!)
  function refreshCachedRects() {
    const canvas = canvasRef.current;
    const wrap = wrapRef.current;
    if (!canvas || !wrap) return;
    const c = canvas.getBoundingClientRect();
    const w = wrap.getBoundingClientRect();
    cachedRectsRef.current = {
      cw: c.width,
      ch: c.height,
      cl: c.left,
      ct: c.top,
      wl: w.left,
      wt: w.top,
    };
  }

  // Update host cursor DOM transform directly from cached rects (0 React re-renders, 0 reflow!)
  function positionHostCursor(cur: RemoteCursorMove | null) {
    const el = hostCursorRef.current;
    if (!el || !cur || !cur.visible) {
      if (el) el.style.opacity = "0";
      return;
    }
    const r = cachedRectsRef.current;
    if (r.cw <= 0 || r.ch <= 0) {
      refreshCachedRects();
    }
    const rc = cachedRectsRef.current;
    if (rc.cw <= 0 || rc.ch <= 0) return;

    const x = rc.cl - rc.wl + (cur.xNorm / 65535) * rc.cw - cur.hotspotX;
    const y = rc.ct - rc.wt + (cur.yNorm / 65535) * rc.ch - cur.hotspotY;
    el.style.transform = `translate3d(${x.toFixed(1)}px, ${y.toFixed(1)}px, 0)`;
    el.style.opacity = "1";
  }

  useEffect(() => {
    refreshCachedRects();
    const ro = new ResizeObserver(() => {
      refreshCachedRects();
      positionHostCursor(lastHostMoveRef.current);
    });
    if (canvasRef.current) ro.observe(canvasRef.current);
    if (wrapRef.current) ro.observe(wrapRef.current);
    const onWinResize = () => {
      refreshCachedRects();
      positionHostCursor(lastHostMoveRef.current);
    };
    window.addEventListener("resize", onWinResize);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", onWinResize);
    };
  }, [canvasRes, fitMode, isFullscreen, cursorMode]);

  useEffect(() => {
    if (session.curtain_error) {
      flashToast(session.curtain_error);
    }
  }, [session.curtain_error]);

  // Connect zero-JSON binary WebSocket bridge
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let hostPulseTimer: number | null = null;

    const client = new StreamClient(
      canvas,
      (w, h) => {
        setCanvasRes({ w, h });
        window.requestAnimationFrame(() => refreshCachedRects());
      },
      (shape) => {
        setHostShape(shape);
      },
      (move) => {
        lastHostMoveRef.current = move;
        positionHostCursor(move);
        // Pulse host cursor ring purely via classList (zero React re-renders!)
        if (performance.now() - lastLocalMoveAtRef.current > 180) {
          hostCursorRef.current?.classList.add("active-pulse");
          if (hostPulseTimer) window.clearTimeout(hostPulseTimer);
          hostPulseTimer = window.setTimeout(() => {
            hostCursorRef.current?.classList.remove("active-pulse");
          }, 650);
        }
      }
    );
    client.connect(streamPort, streamToken, () => {
      void invoke("request_keyframe");
    });
    streamRef.current = client;

    rootRef.current?.focus();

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
      if (hostPulseTimer) window.clearTimeout(hostPulseTimer);
      if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
      if (unlistenDrop) unlistenDrop();
      client.sendReleaseAll();
      client.close();
      streamRef.current = null;
    };
  }, [streamPort, streamToken]);

  function scheduleHideDock() {
    if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
    if (!dockPinned && openMenu === "none") {
      hideTimerRef.current = window.setTimeout(() => {
        setDockVisible(false);
      }, 2200);
    }
  }

  function revealDock() {
    if (hideTimerRef.current) window.clearTimeout(hideTimerRef.current);
    setDockVisible(true);
  }

  function normalizedCoords(clientX: number, clientY: number): [number, number] | null {
    const r = cachedRectsRef.current;
    if (r.cw <= 0 || r.ch <= 0) {
      refreshCachedRects();
    }
    const rc = cachedRectsRef.current;
    if (rc.cw <= 0 || rc.ch <= 0) return null;
    const nx = Math.max(0, Math.min(1, (clientX - rc.cl) / rc.cw));
    const ny = Math.max(0, Math.min(1, (clientY - rc.ct) / rc.ch));
    return [Math.round(nx * 65535), Math.round(ny * 65535)];
  }

  function mapDomButton(btn: number): number {
    switch (btn) {
      case 0: return 0;
      case 2: return 1;
      case 1: return 2;
      case 3: return 3;
      case 4: return 4;
      default: return 0;
    }
  }

  function handleCanvasMouseMove(e: React.MouseEvent<HTMLCanvasElement>) {
    // Move our zero-latency local cursor directly via GPU transform (0 ms lag, 0 reflow!)
    const rc = cachedRectsRef.current;
    const lc = localCursorRef.current;
    if (lc) {
      const lx = e.clientX - rc.wl;
      const ly = e.clientY - rc.wt;
      lc.style.transform = `translate3d(${lx.toFixed(1)}px, ${ly.toFixed(1)}px, 0)`;
    }
    if (!canSendInput) return;
    const now = performance.now();
    lastLocalMoveAtRef.current = now;
    // Coalesce outgoing network mouse packets to ~500 Hz (2 ms) for zero-lag cursor tracking
    if (now - lastSentMoveAtRef.current < 2) return;
    const c = normalizedCoords(e.clientX, e.clientY);
    if (!c) return;
    const prev = lastSentCoordsRef.current;
    if (c[0] === prev[0] && c[1] === prev[1]) return;
    lastSentMoveAtRef.current = now;
    lastSentCoordsRef.current = c;
    streamRef.current?.sendMouseMove(c[0], c[1]);
  }

  function handleCanvasMouseDown(e: React.MouseEvent<HTMLCanvasElement>) {
    rootRef.current?.focus();
    setOpenMenu("none");
    if (!canSendInput) return;
    e.preventDefault();
    lastLocalMoveAtRef.current = performance.now();
    const c = normalizedCoords(e.clientX, e.clientY);
    if (c) streamRef.current?.sendMouseButton(mapDomButton(e.button), true, c[0], c[1]);
  }

  function handleCanvasMouseUp(e: React.MouseEvent<HTMLCanvasElement>) {
    if (!canSendInput) return;
    e.preventDefault();
    const c = normalizedCoords(e.clientX, e.clientY);
    if (c) streamRef.current?.sendMouseButton(mapDomButton(e.button), false, c[0], c[1]);
  }

  function handleCanvasWheel(e: React.WheelEvent<HTMLCanvasElement>) {
    if (!canSendInput) return;
    e.preventDefault();
    const dy = Math.round(-e.deltaY * 1.2);
    const dx = Math.round(e.deltaX * 1.2);
    if (dx !== 0 || dy !== 0) {
      streamRef.current?.sendWheel(dx, dy);
    }
  }

  function handleKeyDown(e: React.KeyboardEvent<HTMLDivElement>) {
    // Ctrl+Shift+B toggles local Hide Screen immediately
    if (e.ctrlKey && e.shiftKey && e.code === "KeyB") {
      e.preventDefault();
      setLocalHidden((v) => !v);
      return;
    }
    // F11 toggles fullscreen cleanly
    if (e.code === "F11") {
      e.preventDefault();
      void toggleFullscreen();
      return;
    }
    if (!canSendInput) return;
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
    if (!canSendInput) return;
    e.preventDefault();
    e.stopPropagation();
    const mapped = domKeyToWinVk(e.nativeEvent);
    if (mapped) {
      streamRef.current?.sendKey(mapped.vk, 0, mapped.extended, false);
    }
  }

  async function handleQualityChange(next: StreamPreset, nextFps?: TargetFps) {
    const fpsToUse: TargetFps = nextFps ?? targetFps;
    setPreset(next);
    setTargetFps(fpsToUse);
    const maxWidth =
      next === "fastest"
        ? defaultCap > 0
          ? Math.min(defaultCap, 1600)
          : 1600
        : defaultCap;
    await invoke("set_quality", {
      preset: next,
      targetFps: fpsToUse,
      maxWidth,
    });
    const labelMap: Record<StreamPreset, string> = {
      fastest: "Fastest",
      fast: "Fast",
      balanced: "Balanced",
      high_quality: "High Quality",
    };
    const fpsLabel = fpsToUse === 0 ? "Max Hz" : `${fpsToUse} FPS`;
    flashToast(`Plan: ${labelMap[next]} · ${fpsLabel}`);
  }

  async function handleMonitorChange(idx: number) {
    await invoke("select_monitor", { index: idx });
  }

  async function handleSendFile() {
    setOpenMenu("none");
    const selected = await openDialog({ multiple: false, directory: false });
    if (typeof selected === "string") {
      await invoke("send_file", { filePath: selected });
    }
  }

  async function handleScreenshot() {
    setOpenMenu("none");
    const canvas = canvasRef.current;
    if (!canvas || canvas.width === 0 || canvas.height === 0) {
      flashToast("No frame available yet");
      return;
    }
    canvas.toBlob(async (blob) => {
      if (!blob) {
        flashToast("Screenshot failed");
        return;
      }
      try {
        const bytes = Array.from(new Uint8Array(await blob.arrayBuffer()));
        const saved = await invoke<string>("save_screenshot", { pngBytes: bytes });
        flashToast(`Saved ${saved.split(/[\\/]/).pop()}`);
      } catch (e) {
        flashToast(`Screenshot failed: ${String(e)}`);
      }
    }, "image/png");
  }

  async function handleToggleHostCurtain() {
    const next = !session.privacy_curtain;
    try {
      await invoke("set_privacy_curtain", { enabled: next });
    } catch (e) {
      flashToast(String(e));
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

  const showHostCursorEl = cursorMode !== "local" && Boolean(hostShape?.visible) && !localHidden;
  const showLocalCursorEl =
    cursorMode !== "host" && localInside && canSendInput && !localHidden;
  const hideBrowserCursor =
    !localHidden && canSendInput && (cursorMode === "both" || cursorMode === "local");
  const isDockShown = dockPinned || dockVisible || openMenu !== "none";
  const mbps = stats ? (stats.bitrate_kbps / 1000).toFixed(2) : "0.00";

  return (
    <div
      ref={rootRef}
      className="viewer-root"
      tabIndex={0}
      onKeyDown={handleKeyDown}
      onKeyUp={handleKeyUp}
      onBlur={() => {
        setLocalInside(false);
        streamRef.current?.sendReleaseAll();
      }}
      onContextMenu={(e) => e.preventDefault()}
    >
      {/* Remote Screen Canvas + Dual Cursor Layer */}
      <div
        ref={wrapRef}
        className="viewer-canvas-wrap"
        onMouseDown={() => setOpenMenu("none")}
      >
        <canvas
          ref={canvasRef}
          className={`viewer-canvas ${fitMode === "fit" ? "fit" : ""} ${
            hideBrowserCursor ? "hide-local-cursor" : ""
          } ${localHidden ? "viewer-blurred" : ""}`}
          onMouseEnter={() => setLocalInside(true)}
          onMouseLeave={() => setLocalInside(false)}
          onMouseMove={handleCanvasMouseMove}
          onMouseDown={handleCanvasMouseDown}
          onMouseUp={handleCanvasMouseUp}
          onWheel={handleCanvasWheel}
        />

        {/* Cursor #1: Main user (Host sharing their screen) */}
        <div
          ref={hostCursorRef}
          className="dual-cursor host-cursor"
          style={{
            opacity: showHostCursorEl ? 1 : 0,
            display: cursorMode === "local" || localHidden ? "none" : "block",
          }}
        >
          {hostShape?.dataUrl ? (
            <img
              src={hostShape.dataUrl}
              alt=""
              width={hostShape.width}
              height={hostShape.height}
              draggable={false}
            />
          ) : (
            <svg width="20" height="22" viewBox="0 0 20 22" fill="none">
              <path
                d="M2.5 2L17 11.2L10.2 12.6L7.4 19.2L2.5 2Z"
                fill="#18181B"
                stroke="#E4E4E7"
                strokeWidth="1.7"
                strokeLinejoin="round"
              />
            </svg>
          )}
          {showCursorLabels && (
            <span className="cursor-tag host-tag">
              {session.host_name || "Host"}
            </span>
          )}
        </div>

        {/* Cursor #2: Your controller cursor (0 ms instant local tracking) */}
        <div
          ref={localCursorRef}
          className="dual-cursor local-cursor"
          style={{
            opacity: showLocalCursorEl ? 1 : 0,
            display: showLocalCursorEl ? "block" : "none",
          }}
        >
          <svg width="20" height="22" viewBox="0 0 20 22" fill="none">
            <path
              d="M2.5 2L17 11.2L10.2 12.6L7.4 19.2L2.5 2Z"
              fill="#FAFAFA"
              stroke="#09090B"
              strokeWidth="1.7"
              strokeLinejoin="round"
            />
          </svg>
          {showCursorLabels && <span className="cursor-tag local-tag">You</span>}
        </div>
      </div>

      {/* Local Hide Screen Privacy Shield */}
      {localHidden && (
        <div className="privacy-shield" onClick={() => setLocalHidden(false)}>
          <div className="privacy-shield-card">
            <EyeOff size={24} />
            <h2>Screen hidden</h2>
            <p>
              Remote video is hidden locally. Click anywhere or press{" "}
              <kbd>Ctrl</kbd> <kbd>Shift</kbd> <kbd>B</kbd> to show it again.
            </p>
            <button type="button" className="btn-primary sm-btn" onClick={() => setLocalHidden(false)}>
              <Eye size={14} />
              Show screen
            </button>
          </div>
        </div>
      )}

      {/* Drag & drop overlay */}
      {dropActive && (
        <div className="drop-overlay">
          Drop file to send to {session.host_name || "host"}
        </div>
      )}

      {/* Top-left subtle Stats HUD */}
      {showStats && stats && !localHidden && (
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
          <div className="stats-foot">
            {canvasRes.w > 0 ? `${canvasRes.w}×${canvasRes.h}` : `${stats.width}×${stats.height}`} ·{" "}
            {stats.codec_name || session.codec_name} ·{" "}
            Cap {targetFps === 0 ? "Max" : `${targetFps} Hz`} · {stats.transport_mode} · Dual cursor ({cursorMode})
            {session.privacy_curtain ? " · Host blanked" : ""}
            {!session.allow_control ? " · View Only" : controlPaused ? " · Paused" : ""}
          </div>
        </div>
      )}

      {/* Bottom Dock Reveal Hotspot & Handle */}
      <div
        className="viewer-bottom-hotspot"
        onMouseEnter={revealDock}
      />
      {!isDockShown && (
        <button
          type="button"
          className="dock-handle"
          onClick={revealDock}
          title="Show toolbar"
          aria-label="Show toolbar"
        />
      )}

      {/* Popovers floating cleanly above the Bottom Command Dock */}
      {openMenu === "privacy" && (
        <div className="bottom-popover" onClick={(e) => e.stopPropagation()}>
          <div className="popover-title">Hide Screen & Privacy</div>
          <button
            type="button"
            className="popover-row"
            onClick={() => {
              setLocalHidden((v) => !v);
              setOpenMenu("none");
            }}
          >
            <div>
              <strong>Hide on my screen</strong>
              <small>Blur & cover stream locally (Ctrl+Shift+B)</small>
            </div>
            <span className={`switch ${localHidden ? "on" : ""}`} />
          </button>
          <button
            type="button"
            className="popover-row"
            onClick={() => void handleToggleHostCurtain()}
            disabled={!session.allow_control}
          >
            <div>
              <strong>Blank host monitor</strong>
              <small>
                {session.allow_control
                  ? "Black out physical screen while keeping capture live"
                  : "Requires full control permission"}
              </small>
            </div>
            <span className={`switch ${session.privacy_curtain ? "on" : ""}`} />
          </button>
        </div>
      )}

      {openMenu === "cursors" && (
        <div className="bottom-popover" onClick={(e) => e.stopPropagation()}>
          <div className="popover-title">Dual Cursors</div>
          <div className="popover-seg-wrap">
            <div className="segmented" style={{ width: "100%" }}>
              {(
                [
                  { id: "both", label: "Both (2)" },
                  { id: "host", label: "Host only" },
                  { id: "local", label: "You only" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  style={{ flex: 1 }}
                  className={cursorMode === opt.id ? "active" : ""}
                  onClick={() => setCursorMode(opt.id)}
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>
          <button
            type="button"
            className="popover-row"
            onClick={() => setShowCursorLabels((v) => !v)}
          >
            <div>
              <strong>Cursor name tags</strong>
              <small>Show “You” and “{session.host_name || "Host"}” labels</small>
            </div>
            <span className={`switch ${showCursorLabels ? "on" : ""}`} />
          </button>
        </div>
      )}

      {openMenu === "shortcuts" && (
        <div className="bottom-popover narrow" onClick={(e) => e.stopPropagation()}>
          <div className="popover-title">Send Windows Shortcut</div>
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
              className="popover-action"
              onClick={() => {
                void invoke("send_shortcut", { shortcut: s.id });
                setOpenMenu("none");
                rootRef.current?.focus();
              }}
            >
              <span>{s.label}</span>
              <kbd>{s.keys}</kbd>
            </button>
          ))}
        </div>
      )}

      {openMenu === "more" && (
        <div className="bottom-popover narrow" onClick={(e) => e.stopPropagation()}>
          <div className="popover-title">Session Tools</div>
          <button
            type="button"
            className="popover-action"
            onClick={() => setOpenMenu("shortcuts")}
          >
            <span className="popover-icon-label">
              <Command size={13.5} />
              Shortcuts
            </span>
            <kbd>Win…</kbd>
          </button>
          {session.allow_files && (
            <button
              type="button"
              className="popover-action"
              onClick={() => void handleSendFile()}
            >
              <span className="popover-icon-label">
                <Paperclip size={13.5} />
                Send file
              </span>
              <span className="popover-hint">or drop</span>
            </button>
          )}
          <button
            type="button"
            className="popover-action"
            onClick={() => void handleScreenshot()}
          >
            <span className="popover-icon-label">
              <Camera size={13.5} />
              Save screenshot
            </span>
            <span className="popover-hint">PNG</span>
          </button>
          <button
            type="button"
            className="popover-action"
            onClick={() => {
              void invoke("request_keyframe");
              setOpenMenu("none");
              flashToast("Requested full refresh");
            }}
          >
            <span className="popover-icon-label">
              <RefreshCw size={13.5} />
              Force refresh
            </span>
          </button>
          <div className="popover-divider" />
          <button
            type="button"
            className="popover-row compact"
            onClick={() => setShowStats((v) => !v)}
          >
            <span className="popover-icon-label">
              <Activity size={13.5} />
              Stats HUD
            </span>
            <span className={`switch ${showStats ? "on" : ""}`} />
          </button>
          <button
            type="button"
            className="popover-row compact"
            onClick={() => setDockPinned((v) => !v)}
          >
            <span className="popover-icon-label">
              <Pin size={13.5} />
              Pin bottom bar
            </span>
            <span className={`switch ${dockPinned ? "on" : ""}`} />
          </button>
        </div>
      )}

      {/* Redesigned Sleek Bottom Command Dock */}
      <div
        className={`viewer-bottom-dock ${isDockShown ? "visible" : ""}`}
        onMouseEnter={revealDock}
        onMouseLeave={scheduleHideDock}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="dock-identity">
          <span className="status-dot live" />
          <span className="dock-host-name">{session.host_name || session.target}</span>
          {stats && (
            <span className="dock-metric">
              {stats.fps.toFixed(0)} fps · {stats.rtt_ms.toFixed(0)} ms
            </span>
          )}
        </div>

        <div className="dock-sep" />

        <button
          type="button"
          className={`dock-btn ${localHidden || session.privacy_curtain ? "active" : ""}`}
          onClick={() => setOpenMenu((m) => (m === "privacy" ? "none" : "privacy"))}
          title="Hide screen (local or blank host monitor)"
        >
          {localHidden || session.privacy_curtain ? <Shield size={13.5} /> : <EyeOff size={13.5} />}
          <span className="dock-label">Hide Screen</span>
        </button>

        <button
          type="button"
          className={`dock-btn ${!canSendInput ? "active" : ""}`}
          onClick={() => {
            if (session.allow_control) {
              setControlPaused((v) => !v);
              streamRef.current?.sendReleaseAll();
            }
          }}
          disabled={!session.allow_control}
          title={controlPaused ? "Resume mouse & keyboard control" : "Pause input control"}
        >
          {canSendInput ? <MousePointer2 size={13.5} /> : <Hand size={13.5} />}
          <span className="dock-label">{!session.allow_control ? "View Only" : controlPaused ? "Paused" : "Control"}</span>
        </button>

        <button
          type="button"
          className={`dock-btn ${openMenu === "cursors" ? "active" : ""}`}
          onClick={() => setOpenMenu((m) => (m === "cursors" ? "none" : "cursors"))}
          title="Dual cursor options"
        >
          <MousePointer size={13.5} />
          <span className="dock-label">{cursorMode === "both" ? "2 Cursors" : cursorMode === "host" ? "Host" : "You"}</span>
        </button>

        {session.monitors.length > 1 && (
          <div className="dock-select-wrap" title="Switch host display">
            <Monitor size={12.5} />
            <select
              className="dock-select"
              value={session.active_monitor}
              onChange={(e) => void handleMonitorChange(Number(e.target.value))}
            >
              {session.monitors.map((m) => (
                <option key={m.index} value={m.index}>
                  {m.name}
                </option>
              ))}
            </select>
          </div>
        )}

        <div className="dock-sep" />

        <select
          className="dock-select"
          value={preset}
          onChange={(e) => void handleQualityChange(e.target.value as StreamPreset)}
          title="Stream plan (Fastest / Fast / Balanced / High Quality)"
        >
          <option value="fastest">Fastest</option>
          <option value="fast">Fast</option>
          <option value="balanced">Balanced</option>
          <option value="high_quality">High Quality</option>
        </select>

        <select
          className="dock-select"
          value={targetFps}
          onChange={(e) => void handleQualityChange(preset, Number(e.target.value) as TargetFps)}
          title="Target frame rate (Max = uncapped monitor Hz)"
        >
          <option value={60}>60 fps</option>
          <option value={120}>120 fps</option>
          <option value={144}>144 fps</option>
          <option value={240}>240 fps</option>
          <option value={0}>Max</option>
        </select>

        <button
          type="button"
          className={`dock-btn icon-sm ${fitMode === "actual" ? "active" : ""}`}
          onClick={() => setFitMode((m) => (m === "fit" ? "actual" : "fit"))}
          title={fitMode === "fit" ? "Switch to 1:1 native pixels" : "Fit screen"}
        >
          <Scaling size={13.5} />
        </button>

        <button
          type="button"
          className={`dock-btn icon-sm ${openMenu === "more" || openMenu === "shortcuts" ? "active" : ""}`}
          onClick={() =>
            setOpenMenu((m) => (m === "more" || m === "shortcuts" ? "none" : "more"))
          }
          title="More tools (shortcuts, screenshot, files, stats)"
        >
          <MoreHorizontal size={15} />
        </button>

        <button
          type="button"
          className="dock-btn icon-sm"
          onClick={() => void toggleFullscreen()}
          title={isFullscreen ? "Exit fullscreen (F11)" : "Fullscreen (F11)"}
        >
          {isFullscreen ? <Minimize2 size={13.5} /> : <Maximize2 size={13.5} />}
        </button>

        <div className="dock-sep" />

        <button
          type="button"
          className="dock-btn exit"
          onClick={() => void handleDisconnectClick()}
          title="Disconnect"
        >
          <Power size={13.5} />
          <span>End</span>
        </button>
      </div>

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

      {(viewerToast || session.notice) && (
        <div className="toast" style={{ bottom: isDockShown ? 84 : 34 }}>
          {viewerToast ?? session.notice}
        </div>
      )}
    </div>
  );
}
