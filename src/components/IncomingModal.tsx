import { Eye, MonitorCheck, ShieldAlert, X } from "lucide-react";
import { useEffect, useState } from "react";
import type { IncomingRequest } from "../types";

interface Props {
  request: IncomingRequest;
  onRespond: (requestId: number, accept: boolean, allowControl: boolean) => Promise<void>;
}

export function IncomingModal({ request, onRespond }: Props) {
  const [remaining, setRemaining] = useState(request.expires_in_secs);

  useEffect(() => {
    setRemaining(request.expires_in_secs);
    const id = window.setInterval(() => {
      setRemaining((r) => Math.max(0, r - 1));
    }, 1000);
    return () => window.clearInterval(id);
  }, [request.request_id, request.expires_in_secs]);

  const pct = Math.max(0, Math.min(100, (remaining / Math.max(1, request.expires_in_secs)) * 100));

  return (
    <div className="modal-backdrop">
      <div className="modal">
        <div style={{ display: "flex", alignItems: "flex-start", gap: 14 }}>
          <div
            style={{
              width: 40,
              height: 40,
              borderRadius: 10,
              background: "var(--surface-2)",
              border: "1px solid var(--border-strong)",
              display: "flex",
              alignItems: "center",
              justifyContent: "center",
              flexShrink: 0,
            }}
          >
            <ShieldAlert size={19} />
          </div>
          <div>
            <h2 className="modal-title">Incoming Connection</h2>
            <p className="modal-sub">
              <strong>{request.client_name}</strong> ({request.remote_addr}) wants to{" "}
              {request.requested_view_only ? "view your screen" : "view and control your computer"}.
            </p>
          </div>
        </div>

        <div className="progress-track" style={{ background: "var(--surface-3)" }}>
          <div
            className="progress-fill"
            style={{ width: `${pct}%`, background: "var(--fg)", transition: "width 1s linear" }}
          />
        </div>

        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
          <span className="mono" style={{ fontSize: 11.5, color: "var(--fg-subtle)" }}>
            Auto-declines in {remaining}s
          </span>
          <div style={{ display: "flex", gap: 8 }}>
            <button
              type="button"
              className="btn-ghost"
              onClick={() => onRespond(request.request_id, false, false)}
            >
              <X size={14} />
              Decline
            </button>
            <button
              type="button"
              className="btn-ghost"
              onClick={() => onRespond(request.request_id, true, false)}
            >
              <Eye size={14} />
              View Only
            </button>
            {!request.requested_view_only && (
              <button
                type="button"
                className="btn-primary"
                style={{ height: 36, padding: "0 14px", fontSize: 12.5 }}
                onClick={() => onRespond(request.request_id, true, true)}
              >
                <MonitorCheck size={14} />
                Accept
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
