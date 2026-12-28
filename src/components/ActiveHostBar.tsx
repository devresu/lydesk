import { Clipboard, MousePointer2, Power, Radio } from "lucide-react";
import { useEffect, useState } from "react";
import type { ActiveHostSession } from "../types";

interface Props {
  session: ActiveHostSession;
  onToggleControl: () => void;
  onToggleClipboard: () => void;
  onDisconnect: () => void;
}

export function ActiveHostBar({
  session,
  onToggleControl,
  onToggleClipboard,
  onDisconnect,
}: Props) {
  const [elapsed, setElapsed] = useState(0);

  useEffect(() => {
    const tick = () => {
      setElapsed(Math.max(0, Math.floor((Date.now() - session.started_at_ms) / 1000)));
    };
    tick();
    const id = window.setInterval(tick, 1000);
    return () => window.clearInterval(id);
  }, [session.started_at_ms]);

  const mins = String(Math.floor(elapsed / 60)).padStart(2, "0");
  const secs = String(elapsed % 60).padStart(2, "0");

  return (
    <div className="host-bar">
      <div className="host-bar-left">
        <Radio size={14} />
        <span>
          <strong>{session.client_name}</strong> connected
        </span>
        <span className="mono" style={{ fontSize: 11.5, opacity: 0.72 }}>
          {mins}:{secs} · {session.backend} · Ctrl+Alt+Shift+Q to end
        </span>
      </div>
      <div className="host-bar-actions">
        <button type="button" className="host-bar-btn" onClick={onToggleControl}>
          <MousePointer2 size={13} />
          {session.allow_control ? "Control ON" : "View Only"}
        </button>
        <button type="button" className="host-bar-btn" onClick={onToggleClipboard}>
          <Clipboard size={13} />
          {session.allow_clipboard ? "Clipboard ON" : "Clipboard OFF"}
        </button>
        <button type="button" className="host-bar-btn solid" onClick={onDisconnect}>
          <Power size={13} />
          End
        </button>
      </div>
    </div>
  );
}
