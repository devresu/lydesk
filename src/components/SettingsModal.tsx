import { invoke } from "@tauri-apps/api/core";
import {
  Cpu,
  Eye,
  EyeOff,
  FolderOpen,
  Gauge,
  Globe,
  RefreshCw,
  Shield,
  Sliders,
  X,
} from "lucide-react";
import { useEffect, useState } from "react";
import type {
  CaptureMode,
  HostStatus,
  MemoryStats,
  PreferredCodec,
  PublicConfig,
  RelayTestResult,
  SettingsPatch,
  StreamPreset,
  TargetFps,
  UpdateInfo,
} from "../types";

export type SettingsTab = "general" | "performance" | "security" | "network";

interface Props {
  config: PublicConfig;
  hostStatus: HostStatus | null;
  memory: MemoryStats | null;
  initialTab?: SettingsTab;
  onSave: (patch: SettingsPatch) => Promise<void>;
  onRefreshMemory: () => Promise<void>;
  onTrimMemory: () => Promise<void>;
  onUpdateFound: (info: UpdateInfo) => void;
  onClose: () => void;
}

export function SettingsModal({
  config,
  hostStatus,
  memory,
  initialTab = "general",
  onSave,
  onRefreshMemory,
  onTrimMemory,
  onUpdateFound,
  onClose,
}: Props) {
  const [tab, setTab] = useState<SettingsTab>(initialTab);
  const [deviceName, setDeviceName] = useState(config.device_name);
  const [relayServer, setRelayServer] = useState(config.relay_server);
  const [relayKey, setRelayKey] = useState(config.relay_key);
  const [showRelayKey, setShowRelayKey] = useState(false);
  const [passcode, setPasscode] = useState("");
  const [showPasscode, setShowPasscode] = useState(false);
  const [clearPasscode, setClearPasscode] = useState(false);
  const [enableUpnp, setEnableUpnp] = useState(config.enable_upnp);
  const [requireApproval, setRequireApproval] = useState(config.require_approval);
  const [allowControl, setAllowControl] = useState(config.default_allow_control);
  const [allowClipboard, setAllowClipboard] = useState(config.default_allow_clipboard);
  const [allowFiles, setAllowFiles] = useState(config.default_allow_files);
  const [theme, setTheme] = useState<"dark" | "light">(config.theme);
  const [reducedMotion, setReducedMotion] = useState(config.reduced_motion);
  const [preset, setPreset] = useState<StreamPreset>(config.default_preset);
  const [fps, setFps] = useState<TargetFps>(config.default_fps);
  const [resCap, setResCap] = useState<0 | 1920 | 1600 | 1280 | 960>(config.resolution_cap);
  const [captureMode, setCaptureMode] = useState<CaptureMode>(config.capture_mode);
  const [preferredCodec, setPreferredCodec] = useState<PreferredCodec>(config.preferred_codec);
  const [lowRamMode, setLowRamMode] = useState(config.low_ram_mode);
  const [adaptiveQuality, setAdaptiveQuality] = useState(config.adaptive_quality);
  const [showRemoteCursor, setShowRemoteCursor] = useState(config.show_remote_cursor);
  const [autoCheckUpdates, setAutoCheckUpdates] = useState(config.auto_check_updates);
  const [checkingUpdate, setCheckingUpdate] = useState(false);
  const [updateCheckMsg, setUpdateCheckMsg] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [trimming, setTrimming] = useState(false);
  const [relayTest, setRelayTest] = useState<RelayTestResult | null>(null);
  const [testingRelay, setTestingRelay] = useState(false);
  const [refreshingStun, setRefreshingStun] = useState(false);
  const [stunIpOverride, setStunIpOverride] = useState<string | null | undefined>(undefined);

  useEffect(() => {
    void onRefreshMemory();
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, onRefreshMemory]);

  async function handleTestRelay() {
    setTestingRelay(true);
    setRelayTest(null);
    try {
      const res = await invoke<RelayTestResult>("test_relay", { addr: relayServer });
      setRelayTest(res);
    } catch (e) {
      setRelayTest({ ok: false, rtt_ms: null, error: String(e) });
    } finally {
      setTestingRelay(false);
    }
  }

  async function handleRefreshStun() {
    setRefreshingStun(true);
    try {
      const ip = await invoke<string | null>("refresh_stun");
      setStunIpOverride(ip);
    } catch {
      setStunIpOverride(null);
    } finally {
      setRefreshingStun(false);
    }
  }

  async function handleCheckUpdate() {
    setCheckingUpdate(true);
    setUpdateCheckMsg(null);
    try {
      const info = await invoke<UpdateInfo>("check_for_updates");
      if (info.update_available) {
        setUpdateCheckMsg(`Update available: v${info.latest_version}`);
        onUpdateFound(info);
      } else {
        setUpdateCheckMsg(`Up to date · v${info.current_version} (latest v${info.latest_version})`);
      }
    } catch (e) {
      setUpdateCheckMsg(`Check failed: ${String(e)}`);
    } finally {
      setCheckingUpdate(false);
    }
  }

  async function handleTrim() {
    setTrimming(true);
    try {
      await onTrimMemory();
    } finally {
      window.setTimeout(() => setTrimming(false), 260);
    }
  }

  async function handleSave() {
    setSaving(true);
    try {
      const patch: SettingsPatch = {
        device_name: deviceName,
        relay_server: relayServer,
        relay_key: relayKey,
        enable_upnp: enableUpnp,
        require_approval: requireApproval,
        default_allow_control: allowControl,
        default_allow_clipboard: allowClipboard,
        default_allow_files: allowFiles,
        theme,
        reduced_motion: reducedMotion,
        default_preset: preset,
        default_fps: fps,
        resolution_cap: resCap,
        capture_mode: captureMode,
        preferred_codec: preferredCodec,
        low_ram_mode: lowRamMode,
        adaptive_quality: adaptiveQuality,
        show_remote_cursor: showRemoteCursor,
        auto_check_updates: autoCheckUpdates,
      };
      if (clearPasscode) {
        patch.passcode = "";
      } else if (passcode.trim().length > 0) {
        patch.passcode = passcode.trim();
      }
      await onSave(patch);
      onClose();
    } finally {
      setSaving(false);
    }
  }

  const tabs: { id: SettingsTab; label: string; icon: typeof Sliders }[] = [
    { id: "general", label: "General", icon: Sliders },
    { id: "performance", label: "Performance", icon: Gauge },
    { id: "security", label: "Security", icon: Shield },
    { id: "network", label: "Network", icon: Globe },
  ];

  const rustPrivate = memory?.rust_private_mb ?? 0;
  const totalPrivate = memory?.total_private_mb ?? 0;
  const totalWs = memory?.total_ws_mb ?? 0;
  const memScale = Math.max(512, totalPrivate);
  const memPct = Math.min(100, Math.round((totalPrivate / memScale) * 100));

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div
        className="settings-shell"
        role="dialog"
        aria-modal="true"
        aria-label="Settings"
        onClick={(e) => e.stopPropagation()}
      >
        <aside className="settings-nav">
          <div className="settings-nav-head">
            <h2>Settings</h2>
            <span>v3.1.0</span>
          </div>
          <nav className="settings-nav-list">
            {tabs.map((item) => {
              const Icon = item.icon;
              return (
                <button
                  key={item.id}
                  type="button"
                  className={`nav-item ${tab === item.id ? "active" : ""}`}
                  onClick={() => setTab(item.id)}
                >
                  <Icon size={14} strokeWidth={1.8} />
                  {item.label}
                </button>
              );
            })}
          </nav>

          <button
            type="button"
            className="btn-ghost sm"
            style={{ marginTop: "auto", width: "100%", justifyContent: "flex-start" }}
            onClick={() => void invoke("open_received_folder")}
          >
            <FolderOpen size={13} />
            Received Files
          </button>
        </aside>

        <div className="settings-body">
          <div className="settings-body-head">
            <div>
              <h3>{tabs.find((t) => t.id === tab)?.label}</h3>
              <p>
                {tab === "general" && "Identity, default stream style, and theme."}
                {tab === "performance" && "Frame pacing, encoder tuning, and live memory usage."}
                {tab === "security" && "Access prompts, permissions, and optional passcode."}
                {tab === "network" && "LAN discovery, direct endpoint, UPnP, and optional relay."}
              </p>
            </div>
            <button type="button" className="icon-btn sm" onClick={onClose} aria-label="Close settings">
              <X size={14} />
            </button>
          </div>

          <div className="settings-pane">
            {tab === "general" && (
              <>
                <div className="field">
                  <label className="field-label">Device Name</label>
                  <input
                    className="text-input"
                    value={deviceName}
                    onChange={(e) => setDeviceName(e.target.value)}
                    maxLength={48}
                    placeholder="My-PC"
                  />
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Default stream plan</strong>
                    <small>Fastest (lowest ping), Fast (22 Mbps), Balanced (32 Mbps), High Quality (50 Mbps)</small>
                  </div>
                  <div className="segmented">
                    {(
                      [
                        { id: "fastest", label: "Fastest" },
                        { id: "fast", label: "Fast" },
                        { id: "balanced", label: "Balanced" },
                        { id: "high_quality", label: "High Quality" },
                      ] as const
                    ).map((opt) => (
                      <button
                        key={opt.id}
                        type="button"
                        className={preset === opt.id ? "active" : ""}
                        onClick={() => setPreset(opt.id)}
                      >
                        {opt.label}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Target frame rate</strong>
                    <small>Max removes the software FPS cap and paces to monitor Hz</small>
                  </div>
                  <div className="segmented">
                    {(
                      [
                        { v: 60, l: "60" },
                        { v: 120, l: "120" },
                        { v: 144, l: "144" },
                        { v: 240, l: "240" },
                        { v: 0, l: "Max" },
                      ] as const
                    ).map((opt) => (
                      <button
                        key={opt.v}
                        type="button"
                        className={fps === opt.v ? "active" : ""}
                        onClick={() => setFps(opt.v)}
                      >
                        {opt.l}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Theme</strong>
                    <small>Minimalist monochrome palette</small>
                  </div>
                  <div className="segmented">
                    <button
                      type="button"
                      className={theme === "dark" ? "active" : ""}
                      onClick={() => setTheme("dark")}
                    >
                      Dark
                    </button>
                    <button
                      type="button"
                      className={theme === "light" ? "active" : ""}
                      onClick={() => setTheme("light")}
                    >
                      Light
                    </button>
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Startup animation & motion</strong>
                    <small>Disable for instant zero-animation transitions</small>
                  </div>
                  <div className="segmented">
                    <button
                      type="button"
                      className={!reducedMotion ? "active" : ""}
                      onClick={() => setReducedMotion(false)}
                    >
                      Smooth
                    </button>
                    <button
                      type="button"
                      className={reducedMotion ? "active" : ""}
                      onClick={() => setReducedMotion(true)}
                    >
                      Reduced
                    </button>
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Check for updates on launch</strong>
                    <small>
                      {updateCheckMsg ?? "Checks GitHub Releases and asks before updating"}
                    </small>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <button
                      type="button"
                      className="btn-chip"
                      onClick={() => void handleCheckUpdate()}
                      disabled={checkingUpdate}
                    >
                      <RefreshCw size={11.5} className={checkingUpdate ? "spinning" : ""} />
                      {checkingUpdate ? "Checking…" : "Check now"}
                    </button>
                    <button
                      type="button"
                      role="switch"
                      aria-checked={autoCheckUpdates}
                      className={`switch ${autoCheckUpdates ? "on" : ""}`}
                      onClick={() => setAutoCheckUpdates((v) => !v)}
                    />
                  </div>
                </div>
              </>
            )}

            {tab === "performance" && (
              <>
                <div className="mem-card">
                  <div className="mem-card-top">
                    <div className="row-with-icon">
                      <Cpu size={14} />
                      <strong>Live Memory Footprint</strong>
                    </div>
                    <button
                      type="button"
                      className="btn-chip"
                      onClick={() => void handleTrim()}
                      disabled={trimming}
                    >
                      <RefreshCw size={11.5} className={trimming ? "spinning" : ""} />
                      Trim RAM
                    </button>
                  </div>
                  <div className="mem-stats-grid">
                    <div>
                      <span className="mem-k">Rust Engine</span>
                      <span className="mem-v">{rustPrivate.toFixed(1)} MB</span>
                    </div>
                    <div>
                      <span className="mem-k">Private Total</span>
                      <span className="mem-v">{totalPrivate.toFixed(1)} MB</span>
                    </div>
                    <div>
                      <span className="mem-k">Working Set</span>
                      <span className="mem-v">{totalWs.toFixed(1)} MB</span>
                    </div>
                  </div>
                  <div className="progress-track" style={{ background: "var(--surface-3)" }}>
                    <div
                      className="progress-fill"
                      style={{
                        width: `${memPct}%`,
                        background: "var(--fg)",
                      }}
                    />
                  </div>
                  <small style={{ color: "var(--fg-subtle)", fontSize: 11 }}>
                    Native Rust backend stays well under 15 MB. Total reflects{" "}
                    {memory?.process_count ?? 1}{" "}
                    {(memory?.process_count ?? 1) === 1 ? "process" : "processes"} including the
                    embedded WebView2 UI.
                  </small>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Optional low-RAM mode</strong>
                    <small>Off by default for maximum speed &amp; larger high-FPS frame buffers</small>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={lowRamMode}
                    className={`switch ${lowRamMode ? "on" : ""}`}
                    onClick={() => setLowRamMode((v) => !v)}
                  />
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Video engine</strong>
                    <small>GPU H.264 (QuickSync/NVENC/AMF) with auto lossless fallback</small>
                  </div>
                  <div className="segmented">
                    <button
                      type="button"
                      className={preferredCodec === "auto" ? "active" : ""}
                      onClick={() => setPreferredCodec("auto")}
                    >
                      Auto GPU H.264
                    </button>
                    <button
                      type="button"
                      className={preferredCodec === "lyd1" ? "active" : ""}
                      onClick={() => setPreferredCodec("lyd1")}
                    >
                      Lossless Tiles
                    </button>
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Capture engine</strong>
                    <small>DXGI uses dirty-rect partial copies with automatic GDI fallback</small>
                  </div>
                  <div className="segmented">
                    <button
                      type="button"
                      className={captureMode === "auto" ? "active" : ""}
                      onClick={() => setCaptureMode("auto")}
                    >
                      Auto DXGI
                    </button>
                    <button
                      type="button"
                      className={captureMode === "gdi" ? "active" : ""}
                      onClick={() => setCaptureMode("gdi")}
                    >
                      GDI
                    </button>
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Max stream width</strong>
                    <small>Lower caps reduce encode latency and bandwidth on integrated GPUs</small>
                  </div>
                  <div className="segmented">
                    {(
                      [
                        { v: 0, l: "Native" },
                        { v: 1920, l: "1920" },
                        { v: 1600, l: "1600" },
                        { v: 1280, l: "1280" },
                        { v: 960, l: "960" },
                      ] as const
                    ).map((opt) => (
                      <button
                        key={opt.v}
                        type="button"
                        className={resCap === opt.v ? "active" : ""}
                        onClick={() => setResCap(opt.v)}
                      >
                        {opt.l}
                      </button>
                    ))}
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Adaptive quality & remote cursor</strong>
                    <small>Dynamically tunes JPEG quality to stay inside your target frame budget</small>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", gap: 12 }}>
                    <label className="switch-label">
                      <span>Adaptive</span>
                      <button
                        type="button"
                        role="switch"
                        aria-checked={adaptiveQuality}
                        className={`switch ${adaptiveQuality ? "on" : ""}`}
                        onClick={() => setAdaptiveQuality((v) => !v)}
                      />
                    </label>
                    <label className="switch-label">
                      <span>Cursor</span>
                      <button
                        type="button"
                        role="switch"
                        aria-checked={showRemoteCursor}
                        className={`switch ${showRemoteCursor ? "on" : ""}`}
                        onClick={() => setShowRemoteCursor((v) => !v)}
                      />
                    </label>
                  </div>
                </div>
              </>
            )}

            {tab === "security" && (
              <>
                <div className="field">
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                    <label className="field-label">Unattended Host Passcode</label>
                    <span className="micro-badge">
                      {config.has_passcode && !clearPasscode ? "CONFIGURED" : "NOT SET"}
                    </span>
                  </div>
                  <div className="field-row">
                    <div className="input-with-icon" style={{ flex: 1 }}>
                      <input
                        type={showPasscode ? "text" : "password"}
                        className="text-input"
                        placeholder={
                          config.has_passcode
                            ? "Enter new passcode to replace"
                            : "Optional second factor beyond 5-char code"
                        }
                        value={passcode}
                        onChange={(e) => {
                          setPasscode(e.target.value);
                          setClearPasscode(false);
                        }}
                      />
                      <button
                        type="button"
                        className="input-eye-btn"
                        onClick={() => setShowPasscode((v) => !v)}
                        aria-label="Toggle passcode visibility"
                      >
                        {showPasscode ? <EyeOff size={14} /> : <Eye size={14} />}
                      </button>
                    </div>
                    {config.has_passcode && (
                      <button
                        type="button"
                        className="btn-ghost"
                        onClick={() => {
                          setClearPasscode((c) => !c);
                          setPasscode("");
                        }}
                      >
                        {clearPasscode ? "Undo" : "Clear"}
                      </button>
                    )}
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Ask before connecting</strong>
                    <small>Prompt with Accept, View Only, and Decline on incoming requests</small>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={requireApproval}
                    className={`switch ${requireApproval ? "on" : ""}`}
                    onClick={() => setRequireApproval((v) => !v)}
                  />
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Allow mouse & keyboard control</strong>
                    <small>Turn off to default all incoming connections to View Only</small>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={allowControl}
                    className={`switch ${allowControl ? "on" : ""}`}
                    onClick={() => setAllowControl((v) => !v)}
                  />
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Allow clipboard sync</strong>
                    <small>Share copied text between host and viewer with echo protection</small>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={allowClipboard}
                    className={`switch ${allowClipboard ? "on" : ""}`}
                    onClick={() => setAllowClipboard((v) => !v)}
                  />
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Allow file transfer</strong>
                    <small>Save drag-and-drop files safely to Downloads/LyDesk Received</small>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={allowFiles}
                    className={`switch ${allowFiles ? "on" : ""}`}
                    onClick={() => setAllowFiles((v) => !v)}
                  />
                </div>

                <div className="setting-row">
                  <div>
                    <strong>Emergency disconnect hotkey</strong>
                    <small>Instantly terminates any active host session and releases held keys</small>
                  </div>
                  <div className="kbd-group">
                    <kbd>Ctrl</kbd>
                    <kbd>Alt</kbd>
                    <kbd>Shift</kbd>
                    <kbd>Q</kbd>
                  </div>
                </div>
              </>
            )}

            {tab === "network" && (
              <>
                <div className="mem-card" style={{ gap: 10 }}>
                  <div className="mem-card-top">
                    <div className="row-with-icon">
                      <Globe size={14} />
                      <strong>Reachability Paths</strong>
                    </div>
                    <button
                      type="button"
                      className="btn-chip"
                      onClick={() => void handleRefreshStun()}
                      disabled={refreshingStun}
                    >
                      <RefreshCw size={11.5} className={refreshingStun ? "spinning" : ""} />
                      Refresh STUN
                    </button>
                  </div>
                  <div className="reach-grid">
                    <div className="reach-item">
                      <div className="reach-item-top">
                        <span className="mem-k">LAN Discovery</span>
                        <span className={`status-dot ${hostStatus?.running ? "live" : ""}`} />
                      </div>
                      <span className="mem-v">
                        {hostStatus?.local_addrs?.[0] ?? "127.0.0.1"}:{hostStatus?.port ?? config.host_port}
                      </span>
                    </div>
                    <div className="reach-item">
                      <div className="reach-item-top">
                        <span className="mem-k">Global P2P (Iroh)</span>
                        <span className={`status-dot ${hostStatus?.p2p_status === "ready" ? "live" : ""}`} />
                      </div>
                      <span className="mem-v">
                        {hostStatus?.p2p_status === "ready"
                          ? "Ready · UDP + 443"
                          : hostStatus?.p2p_status?.startsWith("error:")
                          ? "Error"
                          : "Starting…"}
                      </span>
                    </div>
                    <div className="reach-item">
                      <div className="reach-item-top">
                        <span className="mem-k">Code Directory</span>
                        <span className={`status-dot ${hostStatus?.dir_status?.includes("/") ? "live" : ""}`} />
                      </div>
                      <span className="mem-v">
                        {hostStatus?.dir_status ?? "Starting…"}
                      </span>
                    </div>
                    <div className="reach-item">
                      <div className="reach-item-top">
                        <span className="mem-k">Public STUN</span>
                        <span className={`status-dot ${(stunIpOverride !== undefined ? stunIpOverride : hostStatus?.stun_public_ip) ? "live" : ""}`} />
                      </div>
                      <span className="mem-v">
                        {(stunIpOverride !== undefined ? stunIpOverride : hostStatus?.stun_public_ip) ?? "Not detected"}
                      </span>
                    </div>
                  </div>
                </div>

                <div className="field">
                  <label className="field-label">Relay / Rendezvous Server (optional)</label>
                  <div className="field-row">
                    <input
                      className="text-input mono"
                      placeholder="relay.yourdomain.com:47922"
                      value={relayServer}
                      onChange={(e) => {
                        setRelayServer(e.target.value);
                        setRelayTest(null);
                      }}
                    />
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => void handleTestRelay()}
                      disabled={testingRelay || !relayServer.trim()}
                    >
                      {testingRelay ? "Pinging…" : "Ping"}
                    </button>
                  </div>
                  <span className="field-hint">
                    Optional. Global P2P with automatic HTTPS/443 relay fallback works out of the box with no setup. Only enter a custom lydesk-relay address if you self-host a private server.
                  </span>
                  {relayTest && (
                    <div className="inline-alert" style={{ marginTop: 2 }}>
                      {relayTest.ok
                        ? `Relay reachable · ${relayTest.rtt_ms?.toFixed(1)} ms RTT`
                        : `Unable to reach relay: ${relayTest.error}`}
                    </div>
                  )}
                </div>

                <div className="field">
                  <label className="field-label">Relay Access Key (optional — for private relays)</label>
                  <div className="input-with-icon">
                    <input
                      type={showRelayKey ? "text" : "password"}
                      className="text-input mono"
                      placeholder="Matches LYDESK_RELAY_KEY / --auth-key on server"
                      value={relayKey}
                      onChange={(e) => setRelayKey(e.target.value)}
                    />
                    <button
                      type="button"
                      className="input-eye-btn"
                      onClick={() => setShowRelayKey((v) => !v)}
                      aria-label="Toggle relay key visibility"
                    >
                      {showRelayKey ? <EyeOff size={14} /> : <Eye size={14} />}
                    </button>
                  </div>
                </div>

                <div className="setting-row">
                  <div>
                    <strong>UPnP auto port-forward</strong>
                    <small>
                      {hostStatus?.upnp_status ?? "Automatically ask your router to forward the host port"}
                    </small>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={enableUpnp}
                    className={`switch ${enableUpnp ? "on" : ""}`}
                    onClick={() => setEnableUpnp((v) => !v)}
                  />
                </div>
              </>
            )}
          </div>

          <div className="settings-footer">
            <button type="button" className="btn-ghost" onClick={onClose}>
              Cancel
            </button>
            <button
              type="button"
              className="btn-primary sm-btn"
              onClick={() => void handleSave()}
              disabled={saving}
            >
              {saving ? "Saving…" : "Save changes"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
