import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { AlertCircle, ShieldCheck, X } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { ActiveHostBar } from "./components/ActiveHostBar";
import { ConnectCard } from "./components/ConnectCard";
import { HostCard } from "./components/HostCard";
import { IncomingModal } from "./components/IncomingModal";
import { SettingsModal, SettingsTab } from "./components/SettingsModal";
import { StartupVfx } from "./components/StartupVfx";
import { TitleBar } from "./components/TitleBar";
import { UpdateModal } from "./components/UpdateModal";
import { ViewerSessionView } from "./components/ViewerSession";
import type {
  BootstrapDto,
  DiscoveredPeer,
  FileTransferProgress,
  HostStatus,
  MemoryStats,
  PublicConfig,
  SettingsPatch,
  UpdateInfo,
  UpdateProgress,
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
  relay_key: "",
  enable_upnp: false,
  theme: "dark",
  reduced_motion: false,
  default_preset: "low_latency",
  default_fps: 120,
  resolution_cap: 0,
  capture_mode: "auto",
  preferred_codec: "auto",
  low_ram_mode: false,
  adaptive_quality: true,
  show_remote_cursor: true,
  auto_check_updates: true,
  recent_connections: [],
};

export default function App() {
  const [config, setConfig] = useState<PublicConfig>(DEFAULT_CONFIG);
  const [hostStatus, setHostStatus] = useState<HostStatus | null>(null);
  const [memory, setMemory] = useState<MemoryStats | null>(null);
  const [streamInfo, setStreamInfo] = useState<{ port: number; token: string } | null>(null);
  const [nearbyPeers, setNearbyPeers] = useState<DiscoveredPeer[]>([]);
  const [viewer, setViewer] = useState<ViewerSession | null>(null);
  const [stats, setStats] = useState<ViewerStats | null>(null);
  const [fileProgress, setFileProgress] = useState<FileTransferProgress | null>(null);
  const [settingsTab, setSettingsTab] = useState<SettingsTab | null>(null);
  const [showVfx, setShowVfx] = useState(true);
  const [toast, setToast] = useState<string | null>(null);
  const [bannerError, setBannerError] = useState<string | null>(null);
  const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
  const [updateModalOpen, setUpdateModalOpen] = useState(false);
  const [updateProgress, setUpdateProgress] = useState<UpdateProgress | null>(null);
  const [updateInstalling, setUpdateInstalling] = useState(false);
  const [updateError, setUpdateError] = useState<string | null>(null);

  const pushToast = useCallback((msg: string) => {
    setToast(msg);
    window.setTimeout(() => {
      setToast((cur) => (cur === msg ? null : cur));
    }, 1800);
  }, []);

  const refreshMemory = useCallback(async () => {
    try {
      const m = await invoke<MemoryStats>("get_memory_stats");
      setMemory(m);
    } catch {
      // ignore transient errors
    }
  }, []);

  const trimMemory = useCallback(async () => {
    try {
      const m = await invoke<MemoryStats>("trim_memory");
      setMemory(m);
      pushToast(`Trimmed to ${m.total_ws_mb.toFixed(0)} MB working set`);
    } catch (e) {
      pushToast(`Trim failed: ${String(e)}`);
    }
  }, [pushToast]);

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
        void refreshMemory();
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
      const u6 = await listen<UpdateInfo>("update-available", (ev) => {
        if (!mounted) return;
        setUpdateInfo(ev.payload);
        setUpdateError(null);
        setUpdateProgress(null);
        setUpdateModalOpen(true);
      });
      const u7 = await listen<UpdateProgress>("update-progress", (ev) => {
        if (!mounted) return;
        setUpdateProgress(ev.payload);
        if (ev.payload.status === "error" && ev.payload.message) {
          setUpdateError(ev.payload.message);
          setUpdateInstalling(false);
        }
      });
      unlisteners.push(u1, u2, u3, u4, u5, u6, u7);
    })();

    const pollTimer = window.setInterval(async () => {
      try {
        const peers = await invoke<DiscoveredPeer[]>("get_nearby_peers");
        if (mounted) setNearbyPeers(peers);
        const m = await invoke<MemoryStats>("get_memory_stats");
        if (mounted) setMemory(m);
      } catch {
        // ignore transient errors
      }
    }, 3000);

    return () => {
      mounted = false;
      window.clearInterval(pollTimer);
      for (const fn of unlisteners) fn();
    };
  }, [pushToast, refreshMemory]);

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
    setConfig((prev) => ({ ...prev, theme: next }));
    try {
      const updated = await invoke<PublicConfig>("save_settings", {
        patch: { theme: next },
      });
      setConfig(updated);
    } catch {
      // Keep optimistic theme locally when IPC isn't available
    }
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
          supportsH264:
            typeof VideoDecoder !== "undefined" && typeof EncodedVideoChunk !== "undefined",
        });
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
    window.setTimeout(() => void refreshMemory(), 250);
  }, [refreshMemory]);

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

  const handleInstallUpdate = useCallback(async () => {
    setUpdateInstalling(true);
    setUpdateError(null);
    setUpdateProgress(null);
    try {
      await invoke("install_update");
    } catch (e) {
      setUpdateError(String(e));
      setUpdateInstalling(false);
    }
  }, []);

  const activeSession = hostStatus?.active_session ?? null;
  const memLabel = memory
    ? `RAM ${memory.total_private_mb.toFixed(0)} MB`
    : "RAM —";

  return (
    <div className="app-shell">
      <div className="app-grid-bg" />

      {showVfx && (
        <StartupVfx
          reducedMotion={config.reduced_motion}
          onDone={() => setShowVfx(false)}
        />
      )}

      <TitleBar
        deviceName={config.device_name}
        hostStatus={hostStatus}
        theme={config.theme}
        onToggleTheme={() => void handleToggleTheme()}
        onOpenSettings={() => setSettingsTab("general")}
      />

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
          onShowScreen={() => void invoke("host_set_curtain", { enabled: false })}
          onDisconnect={() => void invoke("host_disconnect")}
        />
      )}

      <main className="main-content">
        <div className="hero-header">
          <h1 className="hero-title">Direct remote desktop.</h1>
          <p className="hero-sub">
            Open on both PCs, share your 5-character code, and connect anywhere.
          </p>
        </div>

        {bannerError && (
          <div className="banner" role="alert">
            <div className="banner-left">
              <AlertCircle size={15} style={{ flexShrink: 0 }} />
              <span>{bannerError}</span>
            </div>
            <button
              type="button"
              className="icon-btn sm"
              onClick={() => setBannerError(null)}
              aria-label="Dismiss"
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
            onOpenSecurity={() => setSettingsTab("security")}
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
        <div className="footer-left">
          <ShieldCheck size={12.5} />
          <span>E2EE · X25519 + ChaCha20-Poly1305</span>
        </div>
        <div className="footer-right">
          <button
            type="button"
            className="footer-mem-btn"
            onClick={() => setSettingsTab("performance")}
            title="View memory usage & performance settings"
          >
            {memLabel}
          </button>
          <span className="footer-dot">·</span>
          {updateInfo?.update_available ? (
            <button
              type="button"
              className="footer-mem-btn update-pill"
              onClick={() => setUpdateModalOpen(true)}
              title="Open update prompt"
            >
              Update v{updateInfo.latest_version}
            </button>
          ) : (
            <span>v3.0.0</span>
          )}
        </div>
      </footer>

      {hostStatus?.pending_request && (
        <IncomingModal
          request={hostStatus.pending_request}
          onRespond={handleRespondApproval}
        />
      )}

      {settingsTab && (
        <SettingsModal
          config={config}
          hostStatus={hostStatus}
          memory={memory}
          initialTab={settingsTab}
          onSave={handleSaveSettings}
          onRefreshMemory={refreshMemory}
          onTrimMemory={trimMemory}
          onUpdateFound={(info) => {
            setUpdateInfo(info);
            setUpdateError(null);
            setUpdateProgress(null);
            setSettingsTab(null);
            setUpdateModalOpen(true);
          }}
          onClose={() => setSettingsTab(null)}
        />
      )}

      {updateModalOpen && updateInfo && (
        <UpdateModal
          info={updateInfo}
          progress={updateProgress}
          installing={updateInstalling}
          error={updateError}
          onInstall={handleInstallUpdate}
          onClose={() => setUpdateModalOpen(false)}
        />
      )}

      {viewer?.state === "connected" && streamInfo && (
        <ViewerSessionView
          session={viewer}
          defaultPreset={config.default_preset}
          defaultFps={config.default_fps}
          defaultCap={config.resolution_cap}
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
