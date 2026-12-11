import { ArrowUpRightIcon, GithubLogoIcon, SignOutIcon } from "@phosphor-icons/react";
import { Link, useNavigate } from "react-router-dom";
import { useAuthState, useIsAdmin, useSignOut, useUpdateStatus } from "../lib/queries";

const REPO_URL = "https://github.com/centopw/RRouter";

export function StarLink({ collapsed }: { collapsed: boolean }) {
  if (collapsed) {
    return (
      <a
        href={REPO_URL}
        target="_blank"
        rel="noopener noreferrer"
        aria-label="Star RRouter on GitHub"
        title="Star RRouter on GitHub"
        className="mx-auto mb-1 flex h-9 w-9 items-center justify-center rounded-xl text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
      >
        <GithubLogoIcon size={17} aria-hidden />
      </a>
    );
  }
  return (
    <a
      href={REPO_URL}
      target="_blank"
      rel="noopener noreferrer"
      aria-label="Star RRouter on GitHub"
      className="mx-4 mb-2 flex items-center gap-2 rounded-xl px-3 py-2 text-xs font-medium text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent-text"
    >
      <GithubLogoIcon size={16} aria-hidden className="shrink-0" />
      <span className="min-w-0 flex-1 truncate">Star on GitHub</span>
      <ArrowUpRightIcon size={12} aria-hidden className="shrink-0 text-bgw-muted" />
    </a>
  );
}

export function UpdateMarker({ collapsed }: { collapsed?: boolean }) {
  const admin = useIsAdmin();
  const update = useUpdateStatus(admin);
  const status = update.data;
  if (!admin || !status?.update_available || !status.latest_version) return null;
  const version = `v${status.latest_version}`;
  const preview = (status.notes ?? "")
    .split("\n")
    .map((line) => line.replace(/^#{1,6}\s*/, "").replace(/^[-*]\s+/, "").trim())
    .filter(Boolean)
    .slice(0, 3)
    .join(" · ");
  if (collapsed) {
    return (
      <Link
        to="/settings/runtime"
        title={`${version} available${preview ? ` — ${preview}` : ""}`}
        aria-label={`${version} update available`}
        className="mx-auto mb-1 flex h-8 w-8 items-center justify-center rounded-lg bg-[var(--color-accent)] text-small font-semibold text-[var(--color-accent-ink)]"
      >
        ↑
      </Link>
    );
  }
  return (
    <Link
      to="/settings/runtime"
      className="mx-4 mb-2 block rounded-xl border border-[var(--color-accent)]/30 bg-[var(--color-accent)]/10 px-2.5 py-2 hover:brightness-[1.02]"
    >
      <div className="flex items-center gap-2">
        <span className="text-caption font-semibold text-[var(--color-accent-text)]">{version} available</span>
        <span className="ml-auto text-caption text-faint">review →</span>
      </div>
      {preview ? (
        <p className="mt-1 line-clamp-2 text-caption leading-snug text-muted" title={status.notes ?? undefined}>
          {preview}
        </p>
      ) : null}
    </Link>
  );
}

export function SessionFooter({ collapsed }: { collapsed?: boolean }) {
  const state = useAuthState();
  const signOut = useSignOut();
  const navigate = useNavigate();
  const user = state.data?.user;
  if (!user) return null;
  const signOutAndLeave = () =>
    signOut.mutate(undefined, {
      onSettled: () => navigate("/sign-in", { replace: true }),
    });
  if (collapsed) {
    return (
      <div className="flex flex-col items-center gap-1 border-t border-line py-2">
        <Link
          to="/settings/profile"
          aria-label="My account"
          title={`${user.name} · ${user.email}`}
          className="flex h-8 w-8 items-center justify-center rounded-lg bg-[var(--color-selected)] text-xs font-bold text-[var(--color-accent)] hover:opacity-80"
        >
          {user.name.slice(0, 1).toUpperCase()}
        </Link>
        <button
          type="button"
          onClick={signOutAndLeave}
          disabled={signOut.isPending}
          aria-label="sign out"
          title="sign out"
          className="flex h-8 w-8 items-center justify-center rounded-lg text-muted hover:bg-surface-2 hover:text-fg"
        >
          <SignOutIcon size={15} aria-hidden />
        </button>
      </div>
    );
  }
  return (
    <div className="flex items-center justify-between gap-2.5 border-t border-line p-4">
      <Link to="/settings/profile" className="flex min-w-0 items-center gap-2.5 rounded-lg hover:opacity-80">
        <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-[var(--color-selected)] text-xs font-bold text-[var(--color-accent)]">
          {user.name.slice(0, 1).toUpperCase()}
        </span>
        <span className="min-w-0">
          <span className="block truncate text-xs font-semibold text-fg">{user.name}</span>
          <span className="block truncate text-[11px] text-muted">{user.email}</span>
        </span>
      </Link>
      <button
        type="button"
        onClick={signOutAndLeave}
        disabled={signOut.isPending}
        className="shrink-0 whitespace-nowrap rounded-lg border border-line bg-surface-2 px-2.5 py-1 text-[11px] font-medium text-muted transition-colors hover:bg-surface-3 hover:text-fg disabled:opacity-60"
      >
        Sign out
      </button>
    </div>
  );
}

export type GatewayStatus = "Online" | "Offline" | "Connecting";

export function GatewayIndicator({ status }: { status: GatewayStatus }) {
  return <span role="img" aria-label={"Gateway " + status.toLowerCase()} title={"Gateway " + status.toLowerCase()}
    className={"inline-block size-2 shrink-0 rounded-full " + ({ Online: "bg-pos", Offline: "bg-neg", Connecting: "bg-faint" })[status]} />;
}
