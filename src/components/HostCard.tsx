import { Check, Copy, Link2, Lock, RefreshCw, Shield, Wifi } from "lucide-react";
import { useState } from "react";
import type { HostStatus, PublicConfig } from "../types";

interface Props {
  status: HostStatus | null;
  config: PublicConfig;
  onRotate: () => Promise<void>;
  onToggleApproval: (next: boolean) => Promise<void>;
  onOpenSecurity: () => void;
  onCopy: (text: string, label: string) => void;
}

export function HostCard({
  status,
  config,
  onRotate,
  onToggleApproval,
  onOpenSecurity,
  onCopy,
}: Props) {
  const [copiedCode, setCopiedCode] = useState(false);
  const [copiedInvite, setCopiedInvite] = useState(false);
  const [rotating, setRotating] = useState(false);

  const code = status?.code ?? "-----";
  const chars = code.padEnd(5, "-").slice(0, 5).split("");
  const wanIp = status?.upnp_external_ip ?? status?.stun_public_ip ?? null;
  const primaryIp = wanIp ?? status?.local_addrs?.[0] ?? "127.0.0.1";
  const directEndpoint = status?.port ? `${primaryIp}:${status.port}` : "Starting…";
  const inviteString = status?.port ? `${code}@${directEndpoint}` : code;
  const endpointTag = status?.upnp_external_ip
    ? "UPnP WAN"
    : status?.stun_public_ip
    ? "STUN WAN"
    : "Local IP";
  const endpointTitle = status?.upnp_external_ip
    ? "Router port-forwarded automatically via UPnP"
    : status?.stun_public_ip
    ? "Public IP discovered via STUN (port-forward or configure a relay to connect across NAT)"
    : "Local network IPv4 address";

  const badgeText = (() => {
    if (!status?.running) return "Starting";
    if (status.error) return "Error";
    if (status.relay_status === "online") return "Custom Relay";
    if (status.p2p_status === "ready") return "Global P2P";
    if (status.upnp_external_ip) return "WAN Ready";
    return "LAN Ready";
  })();
  const p2pTag =
    status?.p2p_status === "ready"
      ? status.dir_status && status.dir_status !== "starting" && status.dir_status !== "offline"
        ? `P2P · ${status.dir_status}`
        : "Auto P2P"
      : endpointTag;

  function handleCopyCode() {
    onCopy(code, "Session code copied");
    setCopiedCode(true);
    window.setTimeout(() => setCopiedCode(false), 1400);
  }

  function handleCopyInvite() {
    onCopy(inviteString, "Direct invite copied");
    setCopiedInvite(true);
    window.setTimeout(() => setCopiedInvite(false), 1400);
  }

  async function handleRotate() {
    setRotating(true);
    try {
      await onRotate();
    } finally {
      window.setTimeout(() => setRotating(false), 280);
    }
  }

  return (
    <section className="card">
      <div className="card-head">
        <div>
          <span className="card-eyebrow">This Desk</span>
          <p className="card-desc">Share this code to let someone connect</p>
        </div>
        <span className={`micro-badge ${status?.p2p_status === "ready" || status?.relay_status === "online" ? "live" : ""}`}>
          <span className={`status-dot ${status?.running && !status?.error ? "live" : ""}`} />
          {badgeText}
        </span>
      </div>

      <div className="code-stage">
        <button
          type="button"
          className={`code-digits ${copiedCode ? "copied" : ""}`}
          onClick={handleCopyCode}
          title="Click to copy your 5-character code"
          disabled={!status?.running}
        >
          {chars.map((ch, idx) => (
            <span key={`${idx}-${ch}`} className="code-char">
              {ch}
            </span>
          ))}
        </button>

        <div className="code-toolbar">
          <button
            type="button"
            className="btn-chip primary-chip"
            onClick={handleCopyCode}
            disabled={!status?.running}
          >
            {copiedCode ? <Check size={13} /> : <Copy size={13} />}
            {copiedCode ? "Copied" : "Copy code"}
          </button>
          <button
            type="button"
            className="btn-chip"
            onClick={handleCopyInvite}
            disabled={!status?.running}
            title="Copy CODE@IP:PORT for VPN or direct IP"
          >
            {copiedInvite ? <Check size={13} /> : <Link2 size={13} />}
            {copiedInvite ? "Copied" : "Copy invite"}
          </button>
          <button
            type="button"
            className="btn-chip icon-only"
            onClick={handleRotate}
            disabled={!status?.running || rotating}
            title="Generate a new code"
          >
            <RefreshCw
              size={13}
              style={{
                transform: rotating ? "rotate(180deg)" : "none",
                transition: "transform 0.28s var(--ease)",
              }}
            />
          </button>
        </div>

        <div className="endpoint-strip" title={endpointTitle}>
          <span className="endpoint-text">
            <Wifi size={12} style={{ flexShrink: 0 }} />
            {directEndpoint}
          </span>
          <span className="endpoint-tag">
            <span className={`status-dot ${status?.p2p_status === "ready" ? "live" : ""}`} />
            {p2pTag}
          </span>
        </div>
      </div>

      {status?.error && <div className="inline-alert">{status.error}</div>}
      {status?.relay_status?.startsWith("error:") && (
        <div className="inline-alert muted">
          Relay offline: {status.relay_status.replace("error:", "").trim()}
        </div>
      )}

      <div className="card-rows">
        <div className="setting-row compact">
          <div>
            <strong>Ask before connecting</strong>
            <small>Approve incoming peers before streaming begins</small>
          </div>
          <button
            type="button"
            role="switch"
            aria-checked={config.require_approval}
            className={`switch ${config.require_approval ? "on" : ""}`}
            onClick={() => void onToggleApproval(!config.require_approval)}
          />
        </div>

        <div className="setting-row compact">
          <div className="row-with-icon">
            <span className="row-icon-box">
              {config.has_passcode ? <Lock size={13.5} /> : <Shield size={13.5} />}
            </span>
            <div>
              <strong>
                {config.has_passcode ? "Passcode protection on" : "Code-only access"}
              </strong>
              <small>
                {status?.elevated
                  ? "Elevated · full UAC control enabled"
                  : "Standard privileges · configure in Security"}
              </small>
            </div>
          </div>
          <button type="button" className="btn-ghost sm" onClick={onOpenSecurity}>
            Security
          </button>
        </div>
      </div>
    </section>
  );
}
