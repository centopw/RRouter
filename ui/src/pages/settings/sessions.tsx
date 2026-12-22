import { useState } from "react";
import { Devices, SignOut } from "@phosphor-icons/react";
import { Button, ConfirmDialog, CopyChip, ErrorNote, PageHeader, cx } from "../../components/ui";
import type { SessionRow } from "../../lib/auth";
import { useMe, useRevokeOtherSessions, useRevokeSession } from "../../lib/queries";
import { when } from "../../lib/format";

function shortRef(id: string): string {
  return `session ${id.slice(0, 12)}`;
}

export default function SessionsSettings() {
  const me = useMe();
  const revoke = useRevokeSession();
  const revokeOthers = useRevokeOtherSessions();
  const [failure, setFailure] = useState<unknown>(null);
  const [confirming, setConfirming] = useState<null | {
    title: string;
    message: string;
    run: () => void;
  }>(null);

  const sessions = me.data?.sessions ?? [];
  const currentSession = sessions.find((session) => session.current) ?? null;
  const others = sessions.filter((session) => !session.current);

  const confirmRevoke = (session: SessionRow) =>
    setConfirming({
      title: "Sign out this device",
      message: `${shortRef(session.id)}, signed in ${when(session.created_at)}. That device has to sign in again.`,
      run: () => revoke.mutate(session.id, { onError: setFailure }),
    });

  return (
    <>
      <ConfirmDialog
        open={confirming !== null}
        title={confirming?.title ?? ""}
        message={confirming?.message ?? ""}
        confirmLabel="Sign out device"
        busy={revoke.isPending || revokeOthers.isPending}
        onConfirm={() => {
          confirming?.run();
          setConfirming(null);
        }}
        onClose={() => setConfirming(null)}
      />

      <PageHeader
        title="Sessions"
        subtitle="Every browser signed in to this account. Revoking ends that session only."
      />

      {me.isError ? (
        <div className="mb-4">
          <ErrorNote error={me.error} onRetry={() => void me.refetch()} />
        </div>
      ) : null}
      {failure ? (
        <div className="mb-4">
          <ErrorNote error={failure} title="Could not revoke" />
        </div>
      ) : null}

      <div className="grid gap-4 lg:grid-cols-12">
        <section className="min-w-0 rounded-2xl border border-bgw-border bg-bgw-surface lg:col-span-8">
          <div className="flex flex-wrap items-start justify-between gap-2 border-b border-bgw-border px-5 py-4">
            <div>
              <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                <Devices size={14} weight="bold" className="text-bgw-primary" />
                Devices
              </h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                {sessions.length} active {sessions.length === 1 ? "session" : "sessions"}
              </p>
            </div>
            {sessions.length > 1 ? (
              <Button
                variant="danger"
                disabled={revokeOthers.isPending}
                onClick={() =>
                  setConfirming({
                    title: "Sign out every other device",
                    message:
                      "Every session except this browser ends immediately. Each device must sign in again.",
                    run: () => revokeOthers.mutate(undefined, { onError: setFailure }),
                  })
                }
              >
                sign out others
              </Button>
            ) : null}
          </div>

          <ul aria-label="Active sessions" className="flex flex-col">
            {currentSession ? (
              <li className="border-b border-bgw-border bg-bgw-sage-soft/40 px-5 py-4">
                <div className="flex flex-wrap items-start justify-between gap-3">
                  <div className="min-w-0">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="text-small font-semibold text-bgw-ink">
                        {currentSession.device_label ?? "Unknown device"}
                      </span>
                      <span className="rounded-full bg-bgw-sage-soft px-2 py-0.5 text-caption font-semibold text-bgw-sage">
                        This device
                      </span>
                    </div>
                    <p className="mt-1 text-caption text-bgw-muted tnum">
                      Signed in {when(currentSession.created_at)} · expires{" "}
                      {when(currentSession.expires_at)}
                    </p>
                    <div className="mt-1 flex min-w-0 flex-col gap-0.5 text-caption text-bgw-muted">
                      {currentSession.user_agent ? (
                        <span
                          className="min-w-0 max-w-[62ch] truncate font-mono"
                          title={currentSession.user_agent}
                        >
                          {currentSession.user_agent}
                        </span>
                      ) : null}
                      {currentSession.ip ? (
                        <span className="font-mono tnum" title="address that created this session">
                          {currentSession.ip}
                        </span>
                      ) : null}
                    </div>
                  </div>
                  <CopyChip
                    value={currentSession.id}
                    label="session reference"
                    className="w-[min(320px,46vw)]"
                  />
                </div>
              </li>
            ) : null}

            {me.isLoading ? (
              <li className="px-5 py-4 text-small text-bgw-muted" role="status">
                Reading your sessions…
              </li>
            ) : others.length === 0 ? (
              <li className="px-5 py-4 text-small text-bgw-muted">
                {currentSession ? "No other devices are signed in." : "No active sessions."}
              </li>
            ) : (
              others.map((session) => (
                <li key={session.id} className="border-b border-bgw-border px-5 py-4 last:border-b-0">
                  <div className="flex flex-wrap items-start justify-between gap-3">
                    <div className="min-w-0">
                      <span
                        className={cx(
                          "block min-w-0 truncate text-small font-semibold",
                          session.device_label ? "text-bgw-ink" : "text-bgw-muted",
                        )}
                        title={session.device_label ?? "the gateway did not recognise this user agent"}
                      >
                        {session.device_label ?? "Unknown device"}
                      </span>
                      <p className="mt-1 text-caption text-bgw-muted tnum">
                        Signed in {when(session.created_at)} · expires{" "}
                        {when(session.expires_at)}
                      </p>
                      <div className="mt-1 flex min-w-0 flex-wrap items-center gap-x-2 gap-y-0.5 text-caption text-bgw-muted">
                        {session.ip ? (
                          <span
                            className="font-mono tnum"
                            title="address that created this session"
                          >
                            {session.ip}
                          </span>
                        ) : null}
                        <span className="font-mono tnum" title="session reference">
                          {shortRef(session.id)}
                        </span>
                        {session.user_agent ? (
                          <span
                            className="min-w-0 max-w-[38ch] truncate font-mono"
                            title={session.user_agent}
                          >
                            {session.user_agent}
                          </span>
                        ) : null}
                      </div>
                      {!session.device_label && !session.user_agent && !session.ip ? (
                        <p className="mt-1 text-caption text-bgw-muted">
                          recorded before this gateway stored session details
                        </p>
                      ) : null}
                    </div>
                    <Button
                      variant="danger"
                      ariaLabel={`Sign out ${shortRef(session.id)}, signed in ${when(session.created_at)}`}
                      onClick={() => confirmRevoke(session)}
                    >
                      <SignOut size={13} weight="bold" />
                      revoke
                    </Button>
                  </div>
                </li>
              ))
            )}
          </ul>

          <p className="border-t border-bgw-border px-5 py-3 text-caption leading-relaxed text-bgw-muted">
            Addresses are taken from <span className="font-mono">X-Forwarded-For</span> when a proxy
            sets it and from the connection otherwise. The header is not authenticated, so behind a
            proxy these addresses are only as trustworthy as that proxy; a direct caller can send
            any value.
          </p>
        </section>

        <aside className="flex min-w-0 flex-col gap-3 rounded-2xl border border-bgw-border bg-bgw-elevated p-5 lg:col-span-4">
          <h2 className="text-body font-bold text-bgw-ink">How revocation works</h2>
          <ul className="flex flex-col gap-2 text-caption leading-relaxed text-bgw-muted">
            <li className="border-b border-bgw-border pb-2">
              Revoking one device ends that browser only; everywhere else stays signed in.
            </li>
            <li className="border-b border-bgw-border pb-2">
              Changing your password ends every other session automatically.
            </li>
            <li>
              A revoked device must sign in again — there is no grace period.
            </li>
          </ul>
        </aside>
      </div>
    </>
  );
}
