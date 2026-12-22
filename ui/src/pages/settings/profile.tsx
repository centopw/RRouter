import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowRight, Devices, UserCircle } from "@phosphor-icons/react";
import { Badge, Button, ErrorNote, Field, Input, PageHeader } from "../../components/ui";
import { useMe, useUpdateMe } from "../../lib/queries";

export default function ProfileSettings() {
  const me = useMe();
  const update = useUpdateMe();
  const [name, setName] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);

  useEffect(() => {
    if (me.data) setName(me.data.user.name);
  }, [me.data]);

  const user = me.data?.user;
  const sessions = me.data?.sessions ?? [];
  const loaded = me.isSuccess;

  const saveName = () => {
    setFailure(null);
    setNotice(null);
    update.mutate(
      { name: name.trim() },
      { onSuccess: () => setNotice("Name updated."), onError: setFailure },
    );
  };

  return (
    <>
      <PageHeader
        title="Profile"
        subtitle="How you appear in the dashboard and audit trail. Session details live on their own page."
      />

      {me.isError ? (
        <div className="mb-4">
          <ErrorNote error={me.error} onRetry={() => void me.refetch()} />
        </div>
      ) : null}
      {notice ? (
        <p className="mb-4 text-small text-[var(--color-pos)]" role="status">
          {notice}
        </p>
      ) : null}

      <div className="grid gap-4 lg:grid-cols-12">
        <section className="rounded-2xl border border-bgw-border bg-bgw-surface lg:col-span-8">
          <div className="flex flex-wrap items-start justify-between gap-2 border-b border-bgw-border px-5 py-4">
            <div>
              <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                <UserCircle size={14} weight="bold" className="text-bgw-primary" />
                Identity
              </h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                Shown in the sidebar and next to everything you do.
              </p>
            </div>
            {user ? <Badge tone="accent" size="md">{user.role}</Badge> : null}
          </div>

          {loaded && user ? (
            <div className="flex flex-col gap-4 px-5 py-4">
              <div className="flex items-center gap-3">
                <span
                  aria-hidden="true"
                  className="flex h-12 w-12 shrink-0 items-center justify-center rounded-xl bg-bgw-primary-soft text-body font-bold text-bgw-primary"
                >
                  {user.name.trim().slice(0, 1).toUpperCase() || "?"}
                </span>
                <div className="min-w-0">
                  <p className="truncate text-body font-semibold text-bgw-ink">{user.name}</p>
                  <p className="truncate text-caption text-bgw-muted">{user.email}</p>
                </div>
              </div>

              <div className="grid gap-4 sm:grid-cols-2">
                <Field label="Name" hint="Shown in the sidebar and the audit trail.">
                  <Input value={name} onChange={setName} ariaLabel="display name" />
                </Field>
                <Field label="Email" hint="Your sign-in identity; ask an admin to change it.">
                  <Input value={user.email} onChange={() => {}} disabled ariaLabel="email" />
                </Field>
              </div>

              <div className="flex items-center justify-between gap-3 border-t border-bgw-border pt-3">
                <span className="text-caption text-bgw-muted">
                  {name.trim() === user.name ? "Saved" : "Unsaved change"}
                </span>
                <Button
                  variant="primary"
                  disabled={update.isPending || name.trim() === "" || name.trim() === user.name}
                  onClick={saveName}
                >
                  {update.isPending ? "Saving…" : "Save name"}
                </Button>
              </div>
            </div>
          ) : (
            <p className="px-5 py-4 text-small text-bgw-muted" role="status">
              {me.isPending
                ? "Reading your profile…"
                : "Profile unavailable until the request above succeeds."}
            </p>
          )}
        </section>

        <section className="flex flex-col justify-between gap-3 rounded-2xl border border-bgw-border bg-bgw-elevated p-5 lg:col-span-4">
          <div>
            <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
              <Devices size={14} weight="bold" className="text-bgw-primary" />
              Signed-in devices
            </h2>
            <p className="mt-1 text-caption leading-relaxed text-bgw-muted">
              {sessions.length === 0
                ? "No active sessions reported yet."
                : `${sessions.length} active ${sessions.length === 1 ? "session" : "sessions"}. Each stores the address and user agent that created it.`}
            </p>
          </div>
          <Link
            to="/settings/sessions"
            className="inline-flex w-fit items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-surface px-3 py-1.5 text-caption font-semibold text-bgw-ink transition-colors hover:border-bgw-strong hover:bg-bgw-subtle"
          >
            Review and revoke
            <ArrowRight size={13} weight="bold" />
          </Link>
        </section>
      </div>

      {failure ? (
        <div className="mt-4">
          <ErrorNote error={failure} title="Could not update profile" />
        </div>
      ) : null}
    </>
  );
}
