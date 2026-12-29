import { ArrowRight, Clock, Lock, Monitor, Radar, SlidersHorizontal, Terminal, Trash2 } from "lucide-react";
import { FormEvent, useState } from "react";
import type { DiscoveredPeer, RecentConnection, ViewerSession } from "../types";

interface Props {
  viewer: ViewerSession | null;
  nearbyPeers: DiscoveredPeer[];
  recents: RecentConnection[];
  onConnect: (
    target: string,
    passcode?: string,
    directCodeFallback?: string,
    viewOnly?: boolean
  ) => Promise<void>;
  onCancel: () => Promise<void>;
  onRemoveRecent: (target: string) => Promise<void>;
}

const STEPS = [
  { key: "discovering", label: "Resolve" },
  { key: "handshaking", label: "Encrypt" },
  { key: "awaiting_approval", label: "Approve" },
] as const;

export function ConnectCard({
  viewer,
  nearbyPeers,
  recents,
  onConnect,
  onCancel,
  onRemoveRecent,
}: Props) {
  const [address, setAddress] = useState("");
  const [passcode, setPasscode] = useState("");
  const [viewOnly, setViewOnly] = useState(false);
  const [showOpts, setShowOpts] = useState(false);

  const isConnecting =
    viewer?.state === "discovering" ||
    viewer?.state === "handshaking" ||
    viewer?.state === "awaiting_approval";

  const activeStepIdx = STEPS.findIndex((s) => s.key === viewer?.state);

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    const trimmed = address.trim();
    if (!trimmed || isConnecting) return;
    await onConnect(trimmed, passcode || undefined, undefined, viewOnly);
  }

  function handleAddressChange(val: string) {
    if (!val.includes(".") && !val.includes(":") && !val.includes("@")) {
      setAddress(val.toUpperCase());
    } else {
      setAddress(val);
    }
  }

  return (
    <section className="card">
      <div className="card-head">
        <div>
          <span className="card-eyebrow">Remote Desk</span>
          <p className="card-desc">Connect with a 5-character code from anywhere</p>
        </div>
        <button
          type="button"
          className={`btn-chip ${showOpts ? "active-chip" : ""}`}
          onClick={() => setShowOpts((v) => !v)}
        >
          <SlidersHorizontal size={12} />
          Options
        </button>
      </div>

      <form className="connect-form" onSubmit={handleSubmit}>
        <div className="address-wrap">
          <Terminal size={14} className="address-lead-icon" />
          <input
            type="text"
            className="address-input"
            placeholder="Enter 5-char code"
            value={address}
            onChange={(e) => handleAddressChange(e.target.value)}
            autoCorrect="off"
            autoCapitalize="characters"
            spellCheck={false}
            disabled={isConnecting}
          />
          {isConnecting ? (
            <button type="button" className="btn-ghost sm" onClick={onCancel}>
              Cancel
            </button>
          ) : (
            <button
              type="submit"
              className="btn-primary connect-btn"
              disabled={!address.trim()}
            >
              Connect
              <ArrowRight size={14} className="arrow-nudge" />
            </button>
          )}
        </div>

        {showOpts && (
          <div className="options-drawer">
            <input
              type="password"
              className="text-input"
              placeholder="Optional host passcode"
              value={passcode}
              onChange={(e) => setPasscode(e.target.value)}
              disabled={isConnecting}
            />
            <div className="setting-row compact" style={{ borderTop: "none", padding: "2px 0 0" }}>
              <div>
                <strong>View-only session</strong>
                <small>Stream the screen without sending mouse or keyboard input</small>
              </div>
              <button
                type="button"
                role="switch"
                aria-checked={viewOnly}
                className={`switch ${viewOnly ? "on" : ""}`}
                onClick={() => setViewOnly((v) => !v)}
                disabled={isConnecting}
              />
            </div>
          </div>
        )}
      </form>

      {isConnecting && (
        <div className="connect-progress">
          <span className="spinner" />
          <div className="step-dots">
            {STEPS.map((st, idx) => (
              <span
                key={st.key}
                className={`step-pill ${
                  idx === activeStepIdx ? "current" : idx < activeStepIdx ? "done" : ""
                }`}
              >
                {st.label}
              </span>
            ))}
          </div>
        </div>
      )}

      <div className="list-section">
        <div className="list-head">
          <span className="list-label">Nearby on LAN</span>
          <span className="list-count">{nearbyPeers.length}</span>
        </div>
        {nearbyPeers.length === 0 ? (
          <div className="empty-state-box">
            <span className="empty-state-icon">
              <Radar size={14} />
            </span>
            <span>
              Same-Wi-Fi devices appear here automatically. Any 5-character code connects over encrypted P2P.
            </span>
          </div>
        ) : (
          <div className="peer-list">
            {nearbyPeers.map((peer) => (
              <div key={peer.code} className="peer-item">
                <div className="peer-icon">
                  <Monitor size={14} />
                </div>
                <div className="peer-meta">
                  <span className="peer-name">
                    {peer.name}
                    {peer.requires_passcode && <Lock size={11} style={{ opacity: 0.65 }} />}
                  </span>
                  <span className="peer-sub">
                    {peer.code} · {peer.addr}:{peer.port}
                  </span>
                </div>
                <button
                  type="button"
                  className="btn-ghost sm"
                  onClick={() => {
                    setAddress(peer.code);
                    if (peer.requires_passcode) {
                      setShowOpts(true);
                    } else {
                      void onConnect(peer.code, passcode || undefined, undefined, viewOnly);
                    }
                  }}
                  disabled={isConnecting}
                >
                  {peer.requires_passcode ? "Fill" : "Connect"}
                </button>
              </div>
            ))}
          </div>
        )}
      </div>

      {recents.length > 0 && (
        <div className="list-section">
          <div className="list-head">
            <span className="list-label">Recent</span>
            <span className="list-count">{Math.min(recents.length, 3)}</span>
          </div>
          <div className="peer-list">
            {recents.slice(0, 3).map((r) => (
              <div key={r.target} className="peer-item">
                <div className="peer-icon muted">
                  <Clock size={13} />
                </div>
                <div className="peer-meta">
                  <span className="peer-name">{r.label || r.target}</span>
                  <span className="peer-sub">{r.target}</span>
                </div>
                <div className="peer-actions">
                  <button
                    type="button"
                    className="btn-ghost sm"
                    onClick={() => {
                      setAddress(r.target);
                      void onConnect(
                        r.target,
                        passcode || undefined,
                        r.code ?? undefined,
                        viewOnly
                      );
                    }}
                    disabled={isConnecting}
                  >
                    Join
                  </button>
                  <button
                    type="button"
                    className="icon-btn sm"
                    onClick={() => void onRemoveRecent(r.target)}
                    title="Remove"
                  >
                    <Trash2 size={13} />
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}
