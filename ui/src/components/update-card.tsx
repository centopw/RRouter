import { useCallback, useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { ArrowSquareOut } from "@phosphor-icons/react";
import { Button, ConfirmDialog, CopyButton, Disclosure, ErrorNote, Toggle } from "./ui";
import { SettingRow } from "./molecules/SettingRow";
import { Tile } from "./molecules/Tile";
import { useToast } from "./toast";
import { api, getUpdateStatus, type UpdateStatus } from "../lib/api";
import { when } from "../lib/format";

type ActionResult = { accepted?: boolean; restarting?: boolean; message?: string; warning?: string };

export function UpdateCard() {
  const toast = useToast();
  const client = useQueryClient();
  const [status, setStatus] = useState<UpdateStatus | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const [confirming, setConfirming] = useState(false);
  const autoChecked = useRef(false);

  const load = useCallback(async () => {
    const next = await getUpdateStatus();
    setStatus(next);
  }, []);

  useEffect(() => {
    void load().catch(setFailure);
    const timer = window.setInterval(() => void load().catch(() => {}), 60_000);
    return () => window.clearInterval(timer);
  }, [load]);

  useEffect(() => {
    if (!status || autoChecked.current || !status.options.auto_check) return;
    const age = status.checked_at ? Date.now() / 1000 - status.checked_at : Infinity;
    if (age < 24 * 60 * 60 && !status.last_error) return;
    autoChecked.current = true;
    void run("/api/update/check", "Update check finished");
  }, [status]);

  const run = async (path: string, label: string) => {
    setBusy(path);
    setFailure(null);
    try {
      const result = await api.post<ActionResult>(path);
      if (result?.message) toast.success(label, result.message);
      await load();
      void client.invalidateQueries({ queryKey: ["update"] });
    } catch (e) {
      setFailure(e);
    } finally {
      setBusy(null);
    }
  };

  const saveOptions = async (patch: { auto_check?: boolean; auto_download?: boolean }) => {
    setFailure(null);
    try {
      const next = await api.put<UpdateStatus>("/api/update/settings", patch);
      setStatus(next);
      void client.invalidateQueries({ queryKey: ["update"] });
    } catch (e) {
      setFailure(e);
    }
  };

  if (!status) {
    return (
      <Tile title="Software updates">
          {failure ? <ErrorNote error={failure} /> : <p className="text-body text-muted">Reading update status…</p>}
      </Tile>
    );
  }

  const newer = status.update_available;
  const working = busy !== null || status.phase === "checking" || status.phase === "downloading";
  const ready =
    newer && status.deployment.automatic && (status.downloaded || status.deployment.kind === "brew");

  return (
    <>
      <ConfirmDialog
        open={confirming}
        title="Restart with the new version?"
        message={
          <>
            {status.deployment.kind === "brew"
              ? "Homebrew upgrades the formula. Restart the RRouter service afterwards to run the new binary; configuration and credentials stay in the data directory."
              : "RRouter will replace its binary and restart. In-flight streams are interrupted; configuration and credentials stay in the data directory."}
          </>
        }
        confirmLabel={status.deployment.kind === "brew" ? "Run brew upgrade" : "Restart and update"}
        busy={busy === "/api/update/apply"}
        onConfirm={() => {
          setConfirming(false);
          void run("/api/update/apply", "Update started");
        }}
        onClose={() => setConfirming(false)}
      />

      <Tile
        title="Software updates"
        aside={status.checked_at ? `Checked ${when(status.checked_at)}` : "Never checked"}
      >
        <div className="grid gap-x-10 gap-y-6 lg:grid-cols-2">
          <div className="flex min-w-0 flex-col">
            <p className="text-display font-bold">
              {newer
                ? `Version ${status.latest_version} is available`
                : status.up_to_date && !status.error ? "Up to date" : `Version ${status.current_version}`}
            </p>
            <p className="mt-1 text-body text-muted">
              Running {status.current_version} on {status.deployment.label}
              {status.downloaded ? ". The new version is downloaded." : ""}
            </p>
            <div className="mt-4 flex flex-wrap items-center gap-2">
              {ready ? (
                <Button variant="primary" onClick={() => setConfirming(true)}>
                  {status.deployment.kind === "brew" ? "Run brew upgrade" : "Restart to update"}
                </Button>
              ) : null}
              {newer && !status.downloaded && status.deployment.can_download ? (
                <Button
                  variant="primary"
                  onClick={() => void run("/api/update/download", "Update downloaded")}
                  disabled={working}
                >
                  {working && status.phase === "downloading" ? "Downloading…" : "Download"}
                </Button>
              ) : null}
              <Button variant="secondary" onClick={() => void run("/api/update/check", "Update check finished")} disabled={working}>
                {working && status.phase === "checking" ? "Checking…" : "Check now"}
              </Button>
              <a
                className="inline-flex min-h-11 items-center gap-1 px-2 text-body font-semibold text-accent-text"
                href={status.release_url}
                target="_blank"
                rel="noreferrer"
              >
                Release page
                <ArrowSquareOut size={14} weight="bold" aria-hidden />
              </a>
            </div>
          </div>

          <div className="grid content-start gap-4">
            <SettingRow label="Check daily" detail="Ask GitHub once a day for a newer release.">
              <Toggle
                checked={status.options.auto_check}
                onChange={(next) => void saveOptions({ auto_check: next })}
                label="Check daily"
              />
            </SettingRow>
            <SettingRow
              label="Download automatically"
              detail={
                status.deployment.can_download
                  ? "Verifies the download against its SHA-256. Nothing restarts by itself."
                  : `${status.deployment.label} replaces the whole install, so there is nothing to download here.`
              }
            >
              <Toggle
                checked={status.options.auto_download}
                disabled={!status.deployment.can_download}
                onChange={(next) => void saveOptions({ auto_download: next })}
                label="Download automatically"
              />
            </SettingRow>
          </div>
        </div>

        {status.deployment.command ? (
          <div className="mt-5">
            <p className="text-small text-muted text-pretty">{status.deployment.detail}</p>
            <div className="mt-2 flex items-center gap-2 rounded-xl bg-surface-2 py-1.5 pl-3.5 pr-1.5">
              <code className="min-w-0 flex-1 truncate font-mono text-small text-fg">{status.deployment.command}</code>
              <CopyButton value={status.deployment.command} label="Copy command" />
            </div>
          </div>
        ) : null}

        {status.notes ? (
          <Disclosure title="Release notes" className="mt-4" contentClassName="pt-0">
            <pre className="max-h-56 overflow-auto whitespace-pre-wrap font-sans text-small text-muted">{status.notes}</pre>
          </Disclosure>
        ) : null}
        {status.error ? <ErrorNote error={status.error} className="mt-4" /> : null}
        {!status.error && status.last_error ? (
          <p className="mt-4 text-small text-muted">The last automatic check failed: {status.last_error}</p>
        ) : null}
        {failure ? <ErrorNote error={failure} className="mt-4" /> : null}
      </Tile>
    </>
  );
}
