import { useState } from "react";
import { DeviceMobile, Laptop, SignOut } from "@phosphor-icons/react";
import { Button, ConfirmDialog, CopyChip, ErrorNote, PageHeader } from "../../components/ui";
import { HERO_PRIMARY, HeroTile, IconSquare, Tile, TileGrid } from "../../components/molecules/Tile";
import type { SessionRow } from "../../lib/auth";
import { useMe, useRevokeOtherSessions, useRevokeSession } from "../../lib/queries";
import { when } from "../../lib/format";
import { DevicesArt } from "../../components/hero-art";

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

      <PageHeader title="Sessions" />

      {me.isError ? (
        <div className="mb-2.5">
          <ErrorNote error={me.error} onRetry={() => void me.refetch()} />
        </div>
      ) : null}
      {failure ? (
        <div className="mb-2.5">
          <ErrorNote error={failure} title="Could not revoke" />
        </div>
      ) : null}

      {me.isLoading ? (
        <Tile><p className="text-body text-muted" role="status">Reading your sessions…</p></Tile>
      ) : (
        <TileGrid>
          <HeroTile
            tone="mint"
            title={sessions.length === 1 ? "1 device signed in" : `${sessions.length} devices signed in`}
            detail="Signing one out ends that browser only. It takes effect at once."
            art={<DevicesArt />}
          >
            {others.length > 0 ? (
              <button
                type="button"
                className={HERO_PRIMARY}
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
                <SignOut size={18} aria-hidden />
                Sign out all others
              </button>
            ) : null}
          </HeroTile>

          <Tile
            title="This device"
            span="col-span-12 min-[1180px]:col-span-4"
            aside={currentSession ? <CopyChip value={currentSession.id} label="session reference" /> : undefined}
          >
            {currentSession ? (
              <>
                <SessionIdentity session={currentSession} />
                <SessionFacts session={currentSession} inline />
              </>
            ) : (
              <p className="text-body text-muted">This browser is not using a session, for example because it signed in with an admin token.</p>
            )}
          </Tile>

          <ul aria-label="Other signed-in devices" className="col-span-12 grid gap-2.5 md:grid-cols-2 xl:grid-cols-3">
            {others.map((session) => (
              <li key={session.id} className="flex min-w-0 flex-col rounded-2xl bg-surface px-[22px] py-5">
                <SessionIdentity session={session} />
                <SessionFacts session={session} />
                <Button
                  variant="secondary"
                  className="mt-auto self-start"
                  ariaLabel={`Sign out ${shortRef(session.id)}, signed in ${when(session.created_at)}`}
                  onClick={() => confirmRevoke(session)}
                >
                  Sign out
                </Button>
              </li>
            ))}
            {others.length === 0 ? (
              <li className="rounded-2xl bg-surface px-[22px] py-5 text-body text-muted md:col-span-2 xl:col-span-3">
                No other devices are signed in.
              </li>
            ) : null}
          </ul>
        </TileGrid>
      )}
      <p className="mt-3 max-w-[80ch] px-2 text-small text-muted text-pretty">
        Behind a proxy, the address comes from its <span className="font-mono">X-Forwarded-For</span> header,
        so it is only as reliable as that proxy. Changing your password also signs out every other device.
      </p>
    </>
  );
}

function SessionIdentity({ session }: { session: SessionRow }) {
  const phone = /android|ios|iphone|ipad/i.test(`${session.device_label ?? ""} ${session.user_agent ?? ""}`);
  const Icon = phone ? DeviceMobile : Laptop;
  return (
    <div className="flex items-center gap-3">
      <IconSquare><Icon size={20} aria-hidden /></IconSquare>
      <div className="min-w-0">
        <h3 className="truncate text-body font-semibold" title={session.user_agent ?? undefined}>
          {session.device_label ?? "Unknown device"}
        </h3>
        <p className="text-small text-muted tnum">Signed in {when(session.created_at)}</p>
      </div>
    </div>
  );
}

function SessionFacts({ session, inline = false }: { session: SessionRow; inline?: boolean }) {
  if (inline) {
    return (
      <dl className="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1 text-small">
        <div className="flex min-w-0 items-center gap-1.5">
          <dt className="shrink-0 text-muted">Address</dt>
          <dd className="min-w-0 truncate font-mono tnum">{session.ip ?? "Not recorded"}</dd>
        </div>
        <div className="flex min-w-0 items-center gap-1.5">
          <dt className="shrink-0 text-muted">
            <span aria-hidden className="text-faint">· </span>Expires
          </dt>
          <dd className="min-w-0 truncate tnum">{when(session.expires_at)}</dd>
        </div>
      </dl>
    );
  }
  return (
    <dl className="my-4 grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-1 text-small">
      <dt className="text-muted">Address</dt>
      <dd className="truncate text-right font-mono tnum">{session.ip ?? "Not recorded"}</dd>
      <dt className="text-muted">Expires</dt>
      <dd className="truncate text-right tnum">{when(session.expires_at)}</dd>
      {session.current ? null : (
        <>
          <dt className="text-muted">Reference</dt>
          <dd className="truncate text-right font-mono">{session.id.slice(0, 12)}</dd>
        </>
      )}
    </dl>
  );
}
