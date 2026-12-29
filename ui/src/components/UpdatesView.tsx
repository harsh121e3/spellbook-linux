import { useState } from "react";
import {
  ChevronDown,
  ChevronUp,
  Cpu,
  Download,
  ExternalLink,
  FileText,
  RefreshCw,
  Sparkles,
} from "lucide-react";
import { APP_VERSION, api } from "../api";
import type {
  AppUpdateInfo,
  AsusUpdatesReport,
  HardwareCapabilities,
} from "../types";

interface UpdatesViewProps {
  caps: HardwareCapabilities;
  appUpdate: AppUpdateInfo | null;
  appUpdateChecking: boolean;
  appUpdateInstalling: boolean;
  appUpdateMsg: { ok: boolean; text: string } | null;
  updatesReport: AsusUpdatesReport | null;
  updatesBusy: boolean;
  updatesErr: string | null;
  updatesFilter: "all" | "outdated" | "bios" | "drivers";
  updatesSearch: string;
  downloadingId: string | null;
  onCheckAppUpdate: (silent?: boolean) => Promise<void>;
  onInstallAppUpdate: () => Promise<void>;
  onRunUpdatesCheck: () => Promise<void>;
  onSetUpdatesFilter: (f: "all" | "outdated" | "bios" | "drivers") => void;
  onSetUpdatesSearch: (q: string) => void;
  onSetDownloadingId: (id: string | null) => void;
  onSetUpdatesErr: (err: string | null) => void;
  onSetUpdatesReport: React.Dispatch<React.SetStateAction<AsusUpdatesReport | null>>;
}

/** Lightweight clean renderer for GitHub Markdown release notes inside the app. */
function ReleaseNotesBody({ markdown }: { markdown: string }) {
  const lines = markdown
    .split(/\r?\n/)
    .map((l) => l.trim())
    .filter((l) => l.length > 0);

  const renderInline = (text: string) => {
    const parts = text.split(/(\*\*[^*]+\*\*|`[^`]+`)/g);
    return parts.map((part, idx) => {
      if (part.startsWith("**") && part.endsWith("**")) {
        return <strong key={idx} style={{ color: "var(--text-primary)" }}>{part.slice(2, -2)}</strong>;
      }
      if (part.startsWith("`") && part.endsWith("`")) {
        return (
          <code
            key={idx}
            style={{
              fontFamily: "monospace",
              fontSize: "0.92em",
              padding: "1px 5px",
              borderRadius: 5,
              background: "var(--bg-card)",
              color: "var(--accent)",
            }}
          >
            {part.slice(1, -1)}
          </code>
        );
      }
      return <span key={idx}>{part}</span>;
    });
  };

  return (
    <div className="upd-notes-body">
      {lines.map((line, i) => {
        if (line.startsWith("### ")) {
          return (
            <div key={i} className="upd-notes-h3">
              {renderInline(line.slice(4))}
            </div>
          );
        }
        if (line.startsWith("## ")) {
          return (
            <div key={i} className="upd-notes-h2">
              {renderInline(line.slice(3))}
            </div>
          );
        }
        if (line.startsWith("> ")) {
          return (
            <div
              key={i}
              className="upd-notes-p"
              style={{
                padding: "6px 10px",
                borderLeft: "2px solid var(--accent)",
                background: "color-mix(in srgb, var(--accent) 8%, transparent)",
                borderRadius: "0 6px 6px 0",
                margin: "4px 0",
              }}
            >
              {renderInline(line.slice(2))}
            </div>
          );
        }
        if (line.startsWith("|") && line.endsWith("|")) {
          const cells = line
            .slice(1, -1)
            .split("|")
            .map((c) => c.trim());
          if (cells.every((c) => /^:?-+:?$/.test(c))) {
            return null;
          }
          return (
            <div key={i} className="upd-notes-li">
              <span className="upd-notes-dot" />
              <span>{renderInline(cells.join(" — "))}</span>
            </div>
          );
        }
        if (line.startsWith("- ") || line.startsWith("* ")) {
          return (
            <div key={i} className="upd-notes-li">
              <span className="upd-notes-dot" />
              <span>{renderInline(line.slice(2))}</span>
            </div>
          );
        }
        return (
          <div key={i} className="upd-notes-p">
            {renderInline(line)}
          </div>
        );
      })}
    </div>
  );
}

export function UpdatesView({
  caps,
  appUpdate,
  appUpdateChecking,
  appUpdateInstalling,
  appUpdateMsg,
  onCheckAppUpdate,
  onInstallAppUpdate,
}: UpdatesViewProps) {
  const [notesOpen, setNotesOpen] = useState(true);
  const hasNotes = Boolean(appUpdate?.release_notes && appUpdate.release_notes.trim().length > 0);

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
      <div className="page-header" style={{ marginBottom: 0 }}>
        <div>
          <h1 className="page-title">Spellbook Updates</h1>
          <div className="page-subtitle">
            Spellbook Linux GitHub releases &amp; changelog for {caps.device_model} ({caps.bios_version}). Drivers on Linux are managed by your kernel and system package manager.
          </div>
        </div>
      </div>

      {/* SECTION 1: SPELLBOOK APP UPDATER + IN-APP RELEASE NOTES */}
      <div className={`card upd-app-card ${appUpdate?.update_available ? "has-update" : ""}`}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
          <div style={{ display: "flex", alignItems: "center", gap: 11, minWidth: 0 }}>
            <div className="upd-app-orb">
              <Sparkles size={17} />
            </div>
            <div>
              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                <span style={{ fontSize: 15, fontWeight: 800, fontFamily: "var(--font-display)" }}>
                  {appUpdate?.release_name || "Spellbook Linux"}
                </span>
                <span
                  className="status-pill"
                  style={{
                    fontSize: 10.5,
                    color: appUpdate?.update_available ? "#FBBF24" : "#2EE59D",
                    borderColor: appUpdate?.update_available ? "rgba(251,191,36,0.5)" : "rgba(46,229,157,0.4)",
                  }}
                >
                  {appUpdate
                    ? appUpdate.update_available
                      ? `v${appUpdate.current_version} → v${appUpdate.latest_version} Available`
                      : `v${appUpdate.current_version} · Up to Date`
                    : `v${APP_VERSION}`}
                </span>
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
                {appUpdate
                  ? `Official GitHub Release${appUpdate.asset_size_bytes ? ` · ${(appUpdate.asset_size_bytes / (1024 * 1024)).toFixed(2)} MB` : ""}${appUpdate.published_at ? ` · Published ${appUpdate.published_at}` : ""}`
                  : "Checks harsh121e3/spellbook-linux GitHub Releases."}
              </div>
            </div>
          </div>

          <div style={{ display: "flex", alignItems: "center", gap: 7, flexWrap: "wrap" }}>
            {hasNotes && (
              <button
                type="button"
                className={`seg-btn ${notesOpen ? "active" : ""}`}
                style={{ padding: "5px 10px", fontSize: 11.5, display: "inline-flex", alignItems: "center", gap: 5 }}
                onClick={() => setNotesOpen((v) => !v)}
              >
                <FileText size={12} />
                {notesOpen ? "Hide Notes" : "What's New"}
                {notesOpen ? <ChevronUp size={12} /> : <ChevronDown size={12} />}
              </button>
            )}
            <button
              type="button"
              className="seg-btn"
              style={{ padding: "5px 10px", fontSize: 11.5, display: "inline-flex", alignItems: "center", gap: 5 }}
              onClick={() =>
                void api.openReleasePage(
                  appUpdate?.release_url ?? "https://github.com/harsh121e3/spellbook-linux/releases/latest",
                )
              }
            >
              <ExternalLink size={11} /> GitHub
            </button>
            <button
              type="button"
              className="seg-btn"
              style={{ padding: "5px 10px", fontSize: 11.5 }}
              disabled={appUpdateChecking || appUpdateInstalling}
              onClick={() => void onCheckAppUpdate(false)}
            >
              <RefreshCw size={12} style={{ verticalAlign: "middle", marginRight: 4 }} />
              {appUpdateChecking ? "Checking…" : "Check Update"}
            </button>
            {appUpdate?.update_available && appUpdate.download_url && (
              <button
                type="button"
                className="seg-btn active"
                style={{ padding: "6px 13px", fontSize: 11.5, fontWeight: 800 }}
                disabled={appUpdateInstalling}
                onClick={() => void onInstallAppUpdate()}
              >
                <Download size={12} style={{ verticalAlign: "middle", marginRight: 4 }} />
                {appUpdateInstalling ? "Opening…" : `Download v${appUpdate.latest_version}`}
              </button>
            )}
          </div>
        </div>

        {appUpdateMsg && (
          <div style={{ marginTop: 8, fontSize: 11.5, fontWeight: 600, color: appUpdateMsg.ok ? "#2EE59D" : "#FF7D75" }}>
            {appUpdateMsg.text}
          </div>
        )}

        {/* IN-APP RENDERED RELEASE NOTES */}
        {hasNotes && notesOpen && (
          <div className="upd-notes-box">
            <div className="upd-notes-header">
              <span>
                <FileText size={12} /> Release Notes — {appUpdate?.release_name || `v${appUpdate?.latest_version}`}
              </span>
              {appUpdate?.published_at && <span>{appUpdate.published_at}</span>}
            </div>
            <ReleaseNotesBody markdown={appUpdate!.release_notes} />
          </div>
        )}
      </div>

      {/* SECTION 2: LINUX KERNEL & FIRMWARE NOTE */}
      <div className="card" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
        <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
          <div className="upd-stat-icon">
            <Cpu size={16} />
          </div>
          <div>
            <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-primary)" }}>
              Hardware Drivers Managed by Linux Kernel
            </div>
            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2 }}>
              {caps.device_model} · {caps.bios_version}. Use your distro&apos;s package manager or <code>fwupdmgr</code> for kernel &amp; firmware updates.
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}
