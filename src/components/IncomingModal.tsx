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
      <div className="modal" role="dialog" aria-modal="true" aria-label="Incoming Connection">
        <div className="modal-head-main">
          <div className="modal-icon">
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

        <div className="progress-track">
          <div
            className="progress-fill"
            style={{ width: `${pct}%`, transition: "width 1s linear" }}
          />
        </div>

        <div className="modal-footer">
          <span className="mono" style={{ fontSize: 11, color: "var(--fg-subtle)" }}>
            Auto-declines in {remaining}s
          </span>
          <div className="modal-actions">
            <button
              type="button"
              className="btn-ghost sm"
              onClick={() => onRespond(request.request_id, false, false)}
            >
              <X size={13.5} />
              Decline
            </button>
            <button
              type="button"
              className="btn-ghost sm"
              onClick={() => onRespond(request.request_id, true, false)}
            >
              <Eye size={13.5} />
              View Only
            </button>
            {!request.requested_view_only && (
              <button
                type="button"
                className="btn-primary sm-btn"
                onClick={() => onRespond(request.request_id, true, true)}
              >
                <MonitorCheck size={13.5} />
                Accept
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
