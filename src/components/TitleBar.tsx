import { getCurrentWindow } from "@tauri-apps/api/window";
import { Copy, Minus, Moon, Settings, Square, Sun, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { HostStatus } from "../types";

interface Props {
  deviceName: string;
  hostStatus: HostStatus | null;
  theme: "dark" | "light";
  onToggleTheme: () => void;
  onOpenSettings: () => void;
}

export function TitleBar({
  deviceName,
  hostStatus,
  theme,
  onToggleTheme,
  onOpenSettings,
}: Props) {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    try {
      const win = getCurrentWindow();
      void win.isMaximized().then(setMaximized).catch(() => {});
      const unlisten = win.onResized(() => {
        void win.isMaximized().then(setMaximized).catch(() => {});
      });
      return () => {
        void unlisten.then((fn) => fn()).catch(() => {});
      };
    } catch {
      return undefined;
    }
  }, []);

  const isLive = Boolean(hostStatus?.running && !hostStatus?.error);
  const statusLabel = (() => {
    if (!hostStatus) return "Starting";
    if (hostStatus.error) return "Error";
    if (hostStatus.active_session) return "Live session";
    if (hostStatus.relay_status === "online") return "Relay connected";
    if (hostStatus.p2p_status === "ready") return "Global P2P";
    if (hostStatus.running) return "Ready";
    return "Offline";
  })();

  async function handleMinimize() {
    await getCurrentWindow().minimize();
  }

  async function handleToggleMax() {
    const win = getCurrentWindow();
    await win.toggleMaximize();
    setMaximized(await win.isMaximized());
  }

  async function handleClose() {
    await getCurrentWindow().close();
  }

  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="tb-left" data-tauri-drag-region>
        <div className="brand-mark" data-tauri-drag-region>
          <svg width="20" height="20" viewBox="0 0 76 76" fill="none">
            <rect
              x="26"
              y="14"
              width="38"
              height="32"
              rx="8"
              stroke="currentColor"
              strokeOpacity="0.45"
              strokeWidth="6"
            />
            <rect
              x="12"
              y="30"
              width="38"
              height="32"
              rx="8"
              stroke="currentColor"
              strokeWidth="6"
              fill="var(--bg)"
            />
            <rect x="21" y="42" width="20" height="5" rx="2.5" fill="currentColor" />
            <circle cx="55" cy="27" r="4" fill="currentColor" />
          </svg>
        </div>
        <span className="tb-brand" data-tauri-drag-region>
          LyDesk
        </span>
        <span className="tb-sep" />
        <span className="tb-status" data-tauri-drag-region>
          <span className={`status-dot ${isLive ? "live" : ""}`} />
          {statusLabel}
        </span>
      </div>

      <div className="tb-drag-fill" data-tauri-drag-region />

      <div className="tb-right">
        <span className="tb-device" title="This device name">
          {deviceName}
        </span>
        <button
          type="button"
          className="tb-action-btn"
          onClick={onToggleTheme}
          title={theme === "dark" ? "Switch to light mode" : "Switch to dark mode"}
          aria-label="Toggle theme"
        >
          {theme === "dark" ? <Sun size={14} strokeWidth={1.8} /> : <Moon size={14} strokeWidth={1.8} />}
        </button>
        <button
          type="button"
          className="tb-action-btn wide"
          onClick={onOpenSettings}
          title="Settings"
        >
          <Settings size={13.5} strokeWidth={1.8} />
          <span>Settings</span>
        </button>

        <span className="tb-sep" />

        <div className="tb-win-controls">
          <button
            type="button"
            className="win-btn"
            onClick={() => void handleMinimize()}
            aria-label="Minimize"
            title="Minimize"
          >
            <Minus size={13} strokeWidth={1.8} />
          </button>
          <button
            type="button"
            className="win-btn"
            onClick={() => void handleToggleMax()}
            aria-label={maximized ? "Restore" : "Maximize"}
            title={maximized ? "Restore" : "Maximize"}
          >
            {maximized ? (
              <Copy size={11} strokeWidth={1.9} />
            ) : (
              <Square size={11} strokeWidth={1.9} />
            )}
          </button>
          <button
            type="button"
            className="win-btn close"
            onClick={() => void handleClose()}
            aria-label="Close"
            title="Close"
          >
            <X size={14} strokeWidth={1.8} />
          </button>
        </div>
      </div>
    </header>
  );
}
