import { useEffect, useState } from "react";

interface Props {
  reducedMotion: boolean;
  onDone: () => void;
}

export function StartupVfx({ reducedMotion, onDone }: Props) {
  const [leaving, setLeaving] = useState(false);

  useEffect(() => {
    const prefersReduced =
      reducedMotion ||
      (typeof window !== "undefined" &&
        window.matchMedia?.("(prefers-reduced-motion: reduce)").matches);
    if (prefersReduced) {
      onDone();
      return;
    }

    const t1 = window.setTimeout(() => setLeaving(true), 780);
    const t2 = window.setTimeout(() => onDone(), 1140);
    return () => {
      window.clearTimeout(t1);
      window.clearTimeout(t2);
    };
  }, [reducedMotion, onDone]);

  return (
    <div
      className={`vfx-overlay ${leaving ? "leaving" : ""}`}
      onClick={() => {
        setLeaving(true);
        window.setTimeout(onDone, 220);
      }}
    >
      <div className="vfx-scanline" />
      <div className="vfx-ring" />
      <div className="vfx-center">
        <svg width="76" height="76" viewBox="0 0 76 76" fill="none">
          <rect
            className="vfx-frame-back"
            x="26"
            y="14"
            width="38"
            height="32"
            rx="7"
            stroke="var(--fg-muted)"
            strokeWidth="4.5"
            fill="var(--surface-2)"
          />
          <rect
            className="vfx-frame-front"
            x="12"
            y="30"
            width="38"
            height="32"
            rx="7"
            stroke="var(--fg)"
            strokeWidth="4.5"
            fill="var(--bg)"
          />
          <rect
            className="vfx-node"
            x="21"
            y="42"
            width="20"
            height="5"
            rx="2.5"
            fill="var(--fg)"
          />
          <circle
            className="vfx-node"
            cx="55"
            cy="27"
            r="3.6"
            fill="var(--fg)"
          />
        </svg>
        <div className="vfx-wordmark">LyDesk</div>
        <div className="vfx-line" />
      </div>
    </div>
  );
}
