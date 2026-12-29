import { invoke } from "@tauri-apps/api/core";
import { ArrowUpCircle, Download, ExternalLink, ShieldCheck, X } from "lucide-react";
import { useEffect } from "react";
import type { UpdateInfo, UpdateProgress } from "../types";

interface Props {
  info: UpdateInfo;
  progress: UpdateProgress | null;
  installing: boolean;
  error: string | null;
  onInstall: () => Promise<void>;
  onClose: () => void;
}

function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 MB";
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function parseReleaseNotes(raw: string): { text: string; heading: boolean }[] {
  return raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("| ---") && !line.startsWith("| File |"))
    .slice(0, 14)
    .map((line) => {
      const heading = /^#{1,4}\s+/.test(line);
      const text = line
        .replace(/^#{1,4}\s+/, "")
        .replace(/^>\s+/, "")
        .replace(/\*\*/g, "")
        .replace(/`/g, "");
      return { text, heading };
    });
}

export function UpdateModal({
  info,
  progress,
  installing,
  error,
  onInstall,
  onClose,
}: Props) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !installing) onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [installing, onClose]);

  const noteLines = parseReleaseNotes(info.release_notes);
  const canAutoInstall = info.install_mode !== "manual" && Boolean(info.download_url);
  const modeLabel =
    info.install_mode === "portable"
      ? "Portable swap"
      : info.install_mode === "installer"
      ? "NSIS installer"
      : "Manual download";

  return (
    <div className="modal-backdrop" onClick={installing ? undefined : onClose}>
      <div
        className="modal"
        role="dialog"
        aria-modal="true"
        aria-label="Update available"
        style={{ maxWidth: 480 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="modal-head">
          <div className="modal-head-main">
            <div className="modal-icon">
              <ArrowUpCircle size={19} />
            </div>
            <div>
              <h2 className="modal-title">Update available</h2>
              <p className="modal-sub">
                LyDesk <strong>v{info.latest_version}</strong> is ready on GitHub. You are running{" "}
                <span className="mono">v{info.current_version}</span>.
              </p>
            </div>
          </div>
          {!installing && (
            <button type="button" className="icon-btn sm" onClick={onClose} aria-label="Close">
              <X size={14} />
            </button>
          )}
        </div>

        <div className="modal-meta">
          <span className="micro-badge live">
            v{info.current_version} → v{info.latest_version}
          </span>
          <span className="micro-badge">{modeLabel}</span>
          {info.asset_size > 0 && (
            <span className="micro-badge">{formatBytes(info.asset_size)}</span>
          )}
          {info.expected_sha256 && (
            <span className="micro-badge">
              <ShieldCheck size={11} />
              SHA-256 verified
            </span>
          )}
        </div>

        {noteLines.length > 0 && (
          <div className="release-notes-box">
            {noteLines.map((line, i) => (
              <div key={i} className={line.heading ? "release-note-heading" : ""}>
                {line.text}
              </div>
            ))}
          </div>
        )}

        {(installing || progress) && progress?.status !== "error" && (
          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
            <div style={{ display: "flex", justifyContent: "space-between", fontSize: 11.5 }}>
              <span style={{ color: "var(--fg-muted)" }}>
                {progress?.message ??
                  (progress?.status === "downloading"
                    ? "Downloading update…"
                    : progress?.status === "verifying"
                    ? "Verifying checksum…"
                    : progress?.status === "installing"
                    ? "Installing…"
                    : "Starting download…")}
              </span>
              <span className="mono" style={{ color: "var(--fg)" }}>
                {progress
                  ? `${progress.percent}% · ${formatBytes(progress.downloaded)} / ${formatBytes(progress.total)}`
                  : "0%"}
              </span>
            </div>
            <div className="progress-track">
              <div
                className="progress-fill"
                style={{ width: `${progress?.percent ?? 0}%` }}
              />
            </div>
          </div>
        )}

        {error && <div className="inline-alert">{error}</div>}

        <div className="modal-footer">
          <button
            type="button"
            className="btn-ghost sm"
            onClick={() => void invoke("open_release_page", { url: info.release_url })}
          >
            <ExternalLink size={13} />
            View release
          </button>

          <div className="modal-actions">
            <button
              type="button"
              className="btn-ghost sm"
              onClick={onClose}
              disabled={installing}
            >
              Later
            </button>
            {canAutoInstall ? (
              <button
                type="button"
                className="btn-primary sm-btn"
                onClick={() => void onInstall()}
                disabled={installing}
              >
                <Download size={13.5} />
                {installing ? "Updating…" : "Update now"}
              </button>
            ) : (
              <button
                type="button"
                className="btn-primary sm-btn"
                onClick={() => void invoke("open_release_page", { url: info.release_url })}
              >
                <ExternalLink size={13.5} />
                Open GitHub
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
