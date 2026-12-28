import { invoke } from "@tauri-apps/api/core";
import { ArrowUpCircle, Download, ExternalLink, ShieldCheck, X } from "lucide-react";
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

function cleanReleaseNotes(raw: string): string[] {
  return raw
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0 && !line.startsWith("| ---") && !line.startsWith("| File |"))
    .slice(0, 14)
    .map((line) =>
      line
        .replace(/^#{1,4}\s+/, "")
        .replace(/^>\s+/, "")
        .replace(/\*\*/g, "")
        .replace(/`/g, "")
    );
}

export function UpdateModal({
  info,
  progress,
  installing,
  error,
  onInstall,
  onClose,
}: Props) {
  const noteLines = cleanReleaseNotes(info.release_notes);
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
        style={{ maxWidth: 480 }}
        onClick={(e) => e.stopPropagation()}
      >
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 12 }}>
          <div style={{ display: "flex", alignItems: "flex-start", gap: 12 }}>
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
              <ArrowUpCircle size={19} />
            </div>
            <div>
              <h2 className="modal-title">Update available</h2>
              <p className="modal-sub">
                LyDesk <strong>v{info.latest_version}</strong> is out on GitHub. You are running{" "}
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

        <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
          <span className="micro-badge">
            v{info.current_version} → v{info.latest_version}
          </span>
          <span className="micro-badge">{modeLabel}</span>
          {info.asset_size > 0 && (
            <span className="micro-badge">{formatBytes(info.asset_size)}</span>
          )}
          {info.expected_sha256 && (
            <span className="micro-badge" style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
              <ShieldCheck size={11} />
              SHA-256 verified
            </span>
          )}
        </div>

        {noteLines.length > 0 && (
          <div
            style={{
              maxHeight: 156,
              overflowY: "auto",
              padding: "10px 12px",
              borderRadius: "var(--radius-sm)",
              border: "1px solid var(--border)",
              background: "var(--surface-2)",
              fontSize: 11.5,
              lineHeight: 1.5,
              color: "var(--fg-muted)",
              display: "flex",
              flexDirection: "column",
              gap: 3,
            }}
          >
            {noteLines.map((line, i) => (
              <div key={i}>{line}</div>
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
            <div className="progress-track" style={{ background: "var(--surface-3)" }}>
              <div
                className="progress-fill"
                style={{ width: `${progress?.percent ?? 0}%`, background: "var(--fg)" }}
              />
            </div>
          </div>
        )}

        {error && <div className="inline-alert">{error}</div>}

        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
          <button
            type="button"
            className="btn-ghost sm"
            onClick={() => void invoke("open_release_page", { url: info.release_url })}
          >
            <ExternalLink size={13} />
            View release
          </button>

          <div style={{ display: "flex", gap: 8 }}>
            <button
              type="button"
              className="btn-ghost"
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
