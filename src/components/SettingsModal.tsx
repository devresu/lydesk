import { invoke } from "@tauri-apps/api/core";
import { FolderOpen, X } from "lucide-react";
import { useState } from "react";
import type { HostStatus, PublicConfig, RelayTestResult, SettingsPatch } from "../types";

interface Props {
  config: PublicConfig;
  hostStatus: HostStatus | null;
  onSave: (patch: SettingsPatch) => Promise<void>;
  onClose: () => void;
}

export function SettingsModal({ config, hostStatus, onSave, onClose }: Props) {
  const [deviceName, setDeviceName] = useState(config.device_name);
  const [relayServer, setRelayServer] = useState(config.relay_server);
  const [passcode, setPasscode] = useState("");
  const [clearPasscode, setClearPasscode] = useState(false);
  const [enableUpnp, setEnableUpnp] = useState(config.enable_upnp);
  const [requireApproval, setRequireApproval] = useState(config.require_approval);
  const [allowControl, setAllowControl] = useState(config.default_allow_control);
  const [allowClipboard, setAllowClipboard] = useState(config.default_allow_clipboard);
  const [allowFiles, setAllowFiles] = useState(config.default_allow_files);
  const [theme, setTheme] = useState<"dark" | "light">(config.theme);
  const [reducedMotion, setReducedMotion] = useState(config.reduced_motion);
  const [saving, setSaving] = useState(false);
  const [relayTest, setRelayTest] = useState<RelayTestResult | null>(null);
  const [testingRelay, setTestingRelay] = useState(false);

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

  async function handleSave() {
    setSaving(true);
    try {
      const patch: SettingsPatch = {
        device_name: deviceName,
        relay_server: relayServer,
        enable_upnp: enableUpnp,
        require_approval: requireApproval,
        default_allow_control: allowControl,
        default_allow_clipboard: allowClipboard,
        default_allow_files: allowFiles,
        theme,
        reduced_motion: reducedMotion,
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

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal wide" onClick={(e) => e.stopPropagation()}>
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <div>
            <h2 className="modal-title">Settings</h2>
            <p className="modal-sub">Identity, security, networking, and appearance</p>
          </div>
          <button type="button" className="icon-btn" onClick={onClose}>
            <X size={15} />
          </button>
        </div>

        <div className="field">
          <label className="field-label">Device Name</label>
          <input
            className="text-input"
            value={deviceName}
            onChange={(e) => setDeviceName(e.target.value)}
            maxLength={48}
          />
        </div>

        <div className="field">
          <label className="field-label">
            Relay / Rendezvous Server (optional — for Internet-wide 5-char codes)
          </label>
          <div className="field-row">
            <input
              className="text-input mono"
              placeholder="relay.example.com:47922"
              value={relayServer}
              onChange={(e) => {
                setRelayServer(e.target.value);
                setRelayTest(null);
              }}
            />
            <button
              type="button"
              className="btn-ghost"
              onClick={handleTestRelay}
              disabled={testingRelay || !relayServer.trim()}
            >
              {testingRelay ? "Testing…" : "Test"}
            </button>
          </div>
          <span style={{ fontSize: 11.5, color: "var(--fg-subtle)" }}>
            Leave empty for zero-config LAN discovery & direct IP. Self-host `lydesk-relay` to resolve 5-character codes across the open Internet.
          </span>
          {relayTest && (
            <span className="mono" style={{ fontSize: 11.5, color: "var(--fg)" }}>
              {relayTest.ok
                ? `Online · ${relayTest.rtt_ms?.toFixed(1)} ms RTT`
                : `Failed · ${relayTest.error}`}
            </span>
          )}
        </div>

        <div className="field">
          <label className="field-label">
            Unattended Host Passcode ({config.has_passcode && !clearPasscode ? "currently set" : "not set"})
          </label>
          <div className="field-row">
            <input
              type="password"
              className="text-input"
              placeholder={config.has_passcode ? "Enter new passcode to replace" : "Optional extra passcode"}
              value={passcode}
              onChange={(e) => {
                setPasscode(e.target.value);
                setClearPasscode(false);
              }}
            />
            {config.has_passcode && (
              <button
                type="button"
                className="btn-ghost"
                onClick={() => {
                  setClearPasscode(true);
                  setPasscode("");
                }}
              >
                {clearPasscode ? "Will Clear" : "Clear"}
              </button>
            )}
          </div>
        </div>

        <div>
          <div className="toggle-row">
            <div>
              <strong>Ask before connecting</strong>
              <small>Show an Accept / View Only / Decline prompt for incoming peers</small>
            </div>
            <button
              type="button"
              className={`switch ${requireApproval ? "on" : ""}`}
              onClick={() => setRequireApproval((v) => !v)}
            />
          </div>

          <div className="toggle-row">
            <div>
              <strong>Allow mouse & keyboard control</strong>
              <small>Disable to default all incoming sessions to View Only</small>
            </div>
            <button
              type="button"
              className={`switch ${allowControl ? "on" : ""}`}
              onClick={() => setAllowControl((v) => !v)}
            />
          </div>

          <div className="toggle-row">
            <div>
              <strong>Clipboard sync & file transfer</strong>
              <small>Permit clipboard sharing and drag-and-drop file receipt</small>
            </div>
            <div style={{ display: "flex", gap: 6 }}>
              <button
                type="button"
                className={`icon-btn ${allowClipboard ? "active" : ""}`}
                onClick={() => setAllowClipboard((v) => !v)}
              >
                Clipboard
              </button>
              <button
                type="button"
                className={`icon-btn ${allowFiles ? "active" : ""}`}
                onClick={() => setAllowFiles((v) => !v)}
              >
                Files
              </button>
            </div>
          </div>

          <div className="toggle-row">
            <div>
              <strong>UPnP auto port-forward</strong>
              <small>
                {hostStatus?.upnp_status ?? "Try mapping TCP port automatically on your router"}
              </small>
            </div>
            <button
              type="button"
              className={`switch ${enableUpnp ? "on" : ""}`}
              onClick={() => setEnableUpnp((v) => !v)}
            />
          </div>

          <div className="toggle-row">
            <div>
              <strong>Appearance & motion</strong>
              <small>Switch monochrome polarity or disable animations</small>
            </div>
            <div style={{ display: "flex", gap: 6 }}>
              <button
                type="button"
                className={`icon-btn ${theme === "dark" ? "active" : ""}`}
                onClick={() => setTheme("dark")}
              >
                Dark
              </button>
              <button
                type="button"
                className={`icon-btn ${theme === "light" ? "active" : ""}`}
                onClick={() => setTheme("light")}
              >
                Light
              </button>
              <button
                type="button"
                className={`icon-btn ${reducedMotion ? "active" : ""}`}
                onClick={() => setReducedMotion((v) => !v)}
              >
                Still
              </button>
            </div>
          </div>
        </div>

        <div className="modal-footer" style={{ justifyContent: "space-between" }}>
          <button
            type="button"
            className="btn-ghost"
            onClick={() => void invoke("open_received_folder")}
          >
            <FolderOpen size={14} />
            Received Files
          </button>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn-ghost" onClick={onClose}>
              Cancel
            </button>
            <button
              type="button"
              className="btn-primary"
              style={{ height: 36, padding: "0 18px" }}
              onClick={handleSave}
              disabled={saving}
            >
              {saving ? "Saving…" : "Save"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
