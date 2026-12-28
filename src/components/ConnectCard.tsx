import { ArrowRight, Clock, Monitor, SlidersHorizontal, Trash2 } from "lucide-react";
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

const PHASE_TEXT: Record<string, string> = {
  discovering: "Resolving peer on LAN / relay…",
  handshaking: "Negotiating encrypted X25519 session…",
  awaiting_approval: "Waiting for host approval…",
};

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

  async function handleSubmit(e: FormEvent) {
    e.preventDefault();
    const trimmed = address.trim();
    if (!trimmed || isConnecting) return;
    await onConnect(trimmed, passcode || undefined, undefined, viewOnly);
  }

  function handleAddressChange(val: string) {
    // Auto-uppercase short pure code entries (no dots/colons/@)
    if (!val.includes(".") && !val.includes(":") && !val.includes("@")) {
      setAddress(val.toUpperCase());
    } else {
      setAddress(val);
    }
  }

  return (
    <section className="card">
      <div className="card-head">
        <span className="card-eyebrow">Remote Desk</span>
        <button
          type="button"
          className="endpoint-btn"
          onClick={() => setShowOpts((v) => !v)}
        >
          <SlidersHorizontal size={12} />
          {showOpts ? "Hide options" : "Options"}
        </button>
      </div>

      <form className="connect-form" onSubmit={handleSubmit}>
        <div className="address-wrap">
          <input
            type="text"
            className="address-input"
            placeholder="5-char code or CODE@IP:PORT"
            value={address}
            onChange={(e) => handleAddressChange(e.target.value)}
            autoCorrect="off"
            autoCapitalize="characters"
            spellCheck={false}
            disabled={isConnecting}
          />
          {isConnecting ? (
            <button type="button" className="btn-ghost" onClick={onCancel}>
              Cancel
            </button>
          ) : (
            <button
              type="submit"
              className="btn-primary"
              disabled={!address.trim()}
            >
              Connect
              <ArrowRight size={15} />
            </button>
          )}
        </div>

        {showOpts && (
          <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
            <input
              type="password"
              className="text-input"
              placeholder="Optional host passcode"
              value={passcode}
              onChange={(e) => setPasscode(e.target.value)}
              disabled={isConnecting}
            />
            <div className="inline-opts">
              <label className="check-label">
                <input
                  type="checkbox"
                  checked={viewOnly}
                  onChange={(e) => setViewOnly(e.target.checked)}
                  disabled={isConnecting}
                />
                Request view-only session
              </label>
            </div>
          </div>
        )}
      </form>

      {isConnecting && viewer && (
        <div className="connecting-strip">
          <span className="spinner" />
          <span>{PHASE_TEXT[viewer.state] ?? "Connecting…"}</span>
        </div>
      )}

      <div className="list-section">
        <span className="list-label">Nearby on LAN</span>
        {nearbyPeers.length === 0 ? (
          <div className="empty-hint">
            No other LyDesk hosts detected on this network yet. Enter a 5-character code above to connect.
          </div>
        ) : (
          <div className="peer-list">
            {nearbyPeers.map((peer) => (
              <div key={peer.code} className="peer-item">
                <div className="peer-meta">
                  <span className="peer-name" style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <Monitor size={13} />
                    {peer.name}
                  </span>
                  <span className="peer-sub">
                    {peer.code} · {peer.addr}:{peer.port}
                    {peer.requires_passcode ? " · locked" : ""}
                  </span>
                </div>
                <button
                  type="button"
                  className="btn-ghost"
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
          <span className="list-label">Recent</span>
          <div className="peer-list">
            {recents.slice(0, 4).map((r) => (
              <div key={r.target} className="peer-item">
                <div className="peer-meta">
                  <span className="peer-name" style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <Clock size={12} />
                    {r.label || r.target}
                  </span>
                  <span className="peer-sub">{r.target}</span>
                </div>
                <div style={{ display: "flex", gap: 6 }}>
                  <button
                    type="button"
                    className="btn-ghost"
                    onClick={() => {
                      setAddress(r.target);
                      void onConnect(r.target, passcode || undefined, r.code ?? undefined, viewOnly);
                    }}
                    disabled={isConnecting}
                  >
                    Join
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    style={{ height: 36, minWidth: 36 }}
                    onClick={() => onRemoveRecent(r.target)}
                    title="Remove from history"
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
