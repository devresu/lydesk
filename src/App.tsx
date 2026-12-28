import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Moon, Settings, Sun, X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { ActiveHostBar } from "./components/ActiveHostBar";
import { ConnectCard } from "./components/ConnectCard";
import { HostCard } from "./components/HostCard";
import { IncomingModal } from "./components/IncomingModal";
import { SettingsModal } from "./components/SettingsModal";
import { StartupVfx } from "./components/StartupVfx";
import { ViewerSessionView } from "./components/ViewerSession";
import type {
  BootstrapDto,
  DiscoveredPeer,
  FileTransferProgress,
  HostStatus,
  PublicConfig,
  SettingsPatch,
  ViewerSession,
  ViewerStats,
} from "./types";

const DEFAULT_CONFIG: PublicConfig = {
  device_name: "LyDesk",
  host_port: 47920,
  auto_start_host: true,
  require_approval: true,
  default_allow_control: true,
  default_allow_clipboard: true,
  default_allow_files: true,
  has_passcode: false,
  relay_server: "",
  enable_upnp: false,
  theme: "dark",
  reduced_motion: false,
  recent_connections: [],
};

export default function App() {
  const [config, setConfig] = useState<PublicConfig>(DEFAULT_CONFIG);
  const [hostStatus, setHostStatus] = useState<HostStatus | null>(null);
  const [streamInfo, setStreamInfo] = useState<{ port: number; token: string } | null>(null);
  const [nearbyPeers, setNearbyPeers] = useState<DiscoveredPeer[]>([]);
  const [viewer, setViewer] = useState<ViewerSession | null>(null);
  const [stats, setStats] = useState<ViewerStats | null>(null);
  const [fileProgress, setFileProgress] = useState<FileTransferProgress | null>(null);
  const [showSettings, setShowSettings] = useState(false);
  const [showVfx, setShowVfx] = useState(true);
  const [toast, setToast] = useState<string | null>(null);
  const [bannerError, setBannerError] = useState<string | null>(null);

  const pushToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((cur) => (cur === msg ? null : cur));
    }, 2000);
  }, []);

  useEffect(() => {
    document.documentElement.setAttribute("data-theme", config.theme);
  }, [config.theme]);

  useEffect(() => {
    let mounted = true;
    const unlisteners: (() => void)[] = [];

    (async () => {
      try {
        const boot = await invoke<BootstrapDto>("get_bootstrap");
        if (!mounted) return;
        setConfig(boot.config);
        setHostStatus(boot.host_status);
        setStreamInfo({ port: boot.stream_port, token: boot.stream_token });
        setNearbyPeers(boot.nearby_peers);
      } catch (e) {
        if (mounted) setBannerError(`Failed to initialize LyDesk: ${String(e)}`);
      }

      const u1 = await listen<HostStatus>("host-status", (ev) => {
        if (mounted) setHostStatus(ev.payload);
      });
      const u2 = await listen<ViewerSession>("viewer-state", (ev) => {
        if (!mounted) return;
        setViewer(ev.payload);
        if (ev.payload.state === "error" || (ev.payload.state === "idle" && ev.payload.error)) {
          setBannerError(ev.payload.error);
          setStats(null);
        }
        if (ev.payload.state === "connected") {
          setBannerError(null);
        }
      });
      const u3 = await listen<ViewerStats>("viewer-stats", (ev) => {
        if (mounted) setStats(ev.payload);
      });
      const u4 = await listen<FileTransferProgress>("file-progress", (ev) => {
        if (!mounted) return;
        setFileProgress(ev.payload);
        if (ev.payload.status === "done" || ev.payload.status === "error") {
          window.setTimeout(() => setFileProgress(null), 4000);
        }
      });
      const u5 = await listen<string>("file-received", (ev) => {
        if (mounted) pushToast(`File received: ${ev.payload.split(/[\\/]/).pop()}`);
      });
      unlisteners.push(u1, u2, u3, u4, u5);
    })();

    // Refresh LAN peer discovery list every 2.5s
    const peerTimer = window.setInterval(async () => {
      try {
        const peers = await invoke<DiscoveredPeer[]>("get_nearby_peers");
        if (mounted) setNearbyPeers(peers);
      } catch {
        // ignore transient errors
      }
    }, 2500);

    return () => {
      mounted = false;
      window.clearInterval(peerTimer);
      for (const fn of unlisteners) fn();
    };
  }, [pushToast]);

  const handleCopy = useCallback(
    async (text: string, label: string) => {
      try {
        await navigator.clipboard.writeText(text);
        pushToast(label);
      } catch {
        pushToast("Copy failed");
      }
    },
    [pushToast]
  );

  const handleRotate = useCallback(async () => {
    await invoke<string>("rotate_code");
    pushToast("Session code rotated");
  }, [pushToast]);

  const handleSaveSettings = useCallback(
    async (patch: SettingsPatch) => {
      const updated = await invoke<PublicConfig>("save_settings", { patch });
      setConfig(updated);
      pushToast("Settings saved");
    },
    [pushToast]
  );

  const handleToggleTheme = useCallback(async () => {
    const next = config.theme === "dark" ? "light" : "dark";
    const updated = await invoke<PublicConfig>("save_settings", {
      patch: { theme: next },
    });
    setConfig(updated);
  }, [config.theme]);

  const handleConnect = useCallback(
    async (
      target: string,
      passcode?: string,
      directCodeFallback?: string,
      viewOnly = false
    ) => {
      setBannerError(null);
      try {
        await invoke("connect_remote", {
          target,
          passcode: passcode ?? null,
          directCodeFallback: directCodeFallback ?? null,
          viewOnly,
        });
        // Refresh recents after connect
        const boot = await invoke<BootstrapDto>("get_bootstrap");
        setConfig(boot.config);
      } catch (e) {
        setBannerError(String(e));
      }
    },
    []
  );

  const handleDisconnectViewer = useCallback(async () => {
    await invoke("disconnect_remote");
    setViewer(null);
    setStats(null);
  }, []);

  const handleRespondApproval = useCallback(
    async (requestId: number, accept: boolean, allowControl: boolean) => {
      await invoke("respond_approval", { requestId, accept, allowControl });
    },
    []
  );

  const handleRemoveRecent = useCallback(async (target: string) => {
    const updated = await invoke<PublicConfig>("remove_recent", { target });
    setConfig(updated);
  }, []);

  const activeSession = hostStatus?.active_session ?? null;

  return (
    <div className="app-shell">
      <div className="app-grid-bg" />

      {showVfx && (
        <StartupVfx
          reducedMotion={config.reduced_motion}
          onDone={() => setShowVfx(false)}
        />
      )}

      {activeSession && (
        <ActiveHostBar
          session={activeSession}
          onToggleControl={() =>
            void invoke("host_update_permissions", {
              allowControl: !activeSession.allow_control,
              allowClipboard: activeSession.allow_clipboard,
              allowFiles: activeSession.allow_files,
            })
          }
          onToggleClipboard={() =>
            void invoke("host_update_permissions", {
              allowControl: activeSession.allow_control,
              allowClipboard: !activeSession.allow_clipboard,
              allowFiles: activeSession.allow_files,
            })
          }
          onDisconnect={() => void invoke("host_disconnect")}
        />
      )}

      <header className="topbar">
        <div className="brand">
          <div className="brand-mark">
            <svg width="26" height="26" viewBox="0 0 76 76" fill="none">
              <rect
                x="26"
                y="14"
                width="38"
                height="32"
                rx="7"
                stroke="currentColor"
                strokeOpacity="0.45"
                strokeWidth="5"
              />
              <rect
                x="12"
                y="30"
                width="38"
                height="32"
                rx="7"
                stroke="currentColor"
                strokeWidth="5"
                fill="var(--bg)"
              />
              <circle cx="38" cy="38" r="4" fill="currentColor" />
            </svg>
          </div>
          <span className="brand-name">LyDesk</span>
          <span className="brand-tag">P2P · 60FPS</span>
        </div>

        <div className="topbar-actions">
          <span className="mono" style={{ fontSize: 11.5, color: "var(--fg-subtle)", marginRight: 6 }}>
            {config.device_name}
          </span>
          <button
            type="button"
            className="icon-btn"
            onClick={() => void handleToggleTheme()}
            title="Toggle dark/light monochrome theme"
          >
            {config.theme === "dark" ? <Sun size={15} /> : <Moon size={15} />}
          </button>
          <button
            type="button"
            className="icon-btn"
            onClick={() => setShowSettings(true)}
            title="Settings"
          >
            <Settings size={15} />
            Settings
          </button>
        </div>
      </header>

      <main className="main-content">
        <div className="hero-header">
          <div>
            <h1 className="hero-title">Direct remote desktop.</h1>
            <p className="hero-sub">
              Share your 5-character code or enter a peer&apos;s address for encrypted 60 FPS control.
            </p>
          </div>
        </div>

        {bannerError && (
          <div className="banner">
            <span>{bannerError}</span>
            <button
              type="button"
              className="icon-btn"
              style={{ height: 28, minWidth: 28 }}
              onClick={() => setBannerError(null)}
            >
              <X size={13} />
            </button>
          </div>
        )}

        <div className="workspace-grid">
          <HostCard
            status={hostStatus}
            config={config}
            onRotate={handleRotate}
            onToggleApproval={(next) => handleSaveSettings({ require_approval: next })}
            onOpenSettings={() => setShowSettings(true)}
            onCopy={handleCopy}
          />
          <ConnectCard
            viewer={viewer}
            nearbyPeers={nearbyPeers}
            recents={config.recent_connections}
            onConnect={handleConnect}
            onCancel={handleDisconnectViewer}
            onRemoveRecent={handleRemoveRecent}
          />
        </div>
      </main>

      <footer className="app-footer">
        <span>E2EE · X25519 + ChaCha20-Poly1305</span>
        <span>DXGI / GDI · LYD1 Hybrid (LZ4 + JPEG) · v1.0.0</span>
      </footer>

      {hostStatus?.pending_request && (
        <IncomingModal
          request={hostStatus.pending_request}
          onRespond={handleRespondApproval}
        />
      )}

      {showSettings && (
        <SettingsModal
          config={config}
          hostStatus={hostStatus}
          onSave={handleSaveSettings}
          onClose={() => setShowSettings(false)}
        />
      )}

      {viewer?.state === "connected" && streamInfo && (
        <ViewerSessionView
          session={viewer}
          streamPort={streamInfo.port}
          streamToken={streamInfo.token}
          stats={stats}
          fileProgress={fileProgress}
          onDisconnect={handleDisconnectViewer}
        />
      )}

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
