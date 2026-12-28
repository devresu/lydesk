import { Check, Copy, Lock, RefreshCw, Shield, Wifi } from "lucide-react";
import { useState } from "react";
import type { HostStatus, PublicConfig } from "../types";

interface Props {
  status: HostStatus | null;
  config: PublicConfig;
  onRotate: () => Promise<void>;
  onToggleApproval: (next: boolean) => Promise<void>;
  onOpenSettings: () => void;
  onCopy: (text: string, label: string) => void;
}

export function HostCard({
  status,
  config,
  onRotate,
  onToggleApproval,
  onOpenSettings,
  onCopy,
}: Props) {
  const [copiedCode, setCopiedCode] = useState(false);
  const [rotating, setRotating] = useState(false);

  const code = status?.code ?? "-----";
  const chars = code.padEnd(5, "-").slice(0, 5).split("");
  const primaryIp = status?.upnp_external_ip ?? status?.local_addrs?.[0] ?? "127.0.0.1";
  const directEndpoint = status?.port ? `${primaryIp}:${status.port}` : "Starting…";
  const inviteString = status?.port ? `${code}@${directEndpoint}` : code;

  const statusText = (() => {
    if (!status) return "Starting server…";
    if (status.error) return "Server error";
    if (status.active_session) return "Session live";
    if (status.relay_status === "online") return "LAN + Relay ready";
    if (status.relay_status === "connecting") return "Connecting relay…";
    if (status.running) return "Ready · LAN";
    return "Offline";
  })();

  const isLive = Boolean(status?.running && !status?.error);

  async function handleCopyCode() {
    onCopy(code, "Code copied");
    setCopiedCode(true);
    window.setTimeout(() => setCopiedCode(false), 1400);
  }

  async function handleRotate() {
    setRotating(true);
    try {
      await onRotate();
    } finally {
      window.setTimeout(() => setRotating(false), 260);
    }
  }

  return (
    <section className="card">
      <div className="card-head">
        <span className="card-eyebrow">This Desk</span>
        <span className="status-pill" title={status?.relay_status?.startsWith("error:") ? status.relay_status : undefined}>
          <span className={`status-dot ${isLive ? "live" : ""}`} />
          {statusText}
        </span>
      </div>

      <div className="code-stage">
        <div className="code-row">
          <button
            type="button"
            className="code-digits"
            onClick={handleCopyCode}
            title="Click to copy your 5-character session code"
            disabled={!status?.running}
          >
            {chars.map((ch, idx) => (
              <span key={`${idx}-${ch}`} className="code-char">
                {ch}
              </span>
            ))}
          </button>

          <div className="code-actions">
            <button
              type="button"
              className="icon-btn"
              onClick={handleCopyCode}
              title="Copy code"
              disabled={!status?.running}
            >
              {copiedCode ? <Check size={15} /> : <Copy size={15} />}
            </button>
            <button
              type="button"
              className="icon-btn"
              onClick={handleRotate}
              title="Generate a new code"
              disabled={!status?.running || rotating}
            >
              <RefreshCw
                size={15}
                style={{
                  transform: rotating ? "rotate(180deg)" : "none",
                  transition: "transform 0.28s ease",
                }}
              />
            </button>
          </div>
        </div>

        <div className="endpoint-line">
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            <Wifi size={12} />
            {directEndpoint}
          </span>
          <button
            type="button"
            className="endpoint-btn"
            onClick={() => onCopy(inviteString, "Direct address copied")}
            disabled={!status?.running}
            title="Copy CODE@IP:PORT for VPN or direct connections"
          >
            <Copy size={11} />
            Copy invite
          </button>
        </div>
      </div>

      {status?.error && (
        <div className="empty-hint" style={{ borderStyle: "solid", color: "var(--fg)" }}>
          {status.error}
        </div>
      )}

      {status?.relay_status?.startsWith("error:") && (
        <div className="empty-hint" style={{ fontSize: 11.5 }}>
          Relay: {status.relay_status.replace("error:", "").trim()}
        </div>
      )}

      <div>
        <div className="toggle-row" style={{ borderTop: "none", paddingTop: 0 }}>
          <div>
            <strong>Ask before connecting</strong>
            <small>Require manual approval for incoming sessions</small>
          </div>
          <button
            type="button"
            className={`switch ${config.require_approval ? "on" : ""}`}
            onClick={() => onToggleApproval(!config.require_approval)}
            aria-label="Ask before connecting"
          />
        </div>

        <div className="toggle-row">
          <div style={{ display: "flex", alignItems: "center", gap: 9 }}>
            {config.has_passcode ? <Lock size={14} /> : <Shield size={14} />}
            <div>
              <strong>
                {config.has_passcode ? "Passcode enabled" : "Code-only access"}
              </strong>
              <small>
                {status?.elevated
                  ? "Running elevated · full UAC control"
                  : "Standard privileges · configure in Settings"}
              </small>
            </div>
          </div>
          <button type="button" className="btn-ghost" onClick={onOpenSettings}>
            Security
          </button>
        </div>
      </div>
    </section>
  );
}
