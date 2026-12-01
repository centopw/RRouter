import { ArrowUpRight, GithubLogo, SignOut } from "@phosphor-icons/react";
import { Link, useNavigate } from "react-router-dom";
import { Button } from "../components/ui";
import { useAuthState, useIsAdmin, useSignOut, useUpdateStatus } from "../lib/queries";

const REPO_URL = "https://github.com/centopw/RRouter";

/** A new release is otherwise invisible until someone opens Settings. */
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
        className="mx-auto mb-1 flex h-8 w-8 items-center justify-center rounded-full bg-[var(--color-accent)] text-small font-semibold text-[var(--color-accent-ink)]"
      >
        ↑
      </Link>
    );
  }
  return (
    <Link
      to="/settings/runtime"
      className="mx-3 mb-2 block rounded-[8px] border border-[var(--color-accent)]/30 bg-[var(--color-accent)]/10 px-2.5 py-2 hover:brightness-[1.02]"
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

export function StarLink({ collapsed }: { collapsed: boolean }) {
  if (collapsed) {
    return (
      <a
        href={REPO_URL}
        target="_blank"
        rel="noreferrer"
        aria-label="Star RRouter on GitHub"
        title="Star RRouter on GitHub"
        className="mx-auto mb-1 flex h-8 w-8 items-center justify-center rounded-full text-faint hover:bg-surface-3 hover:text-fg"
      >
        <GithubLogo size={15} aria-hidden />
      </a>
    );
  }
  return (
    <a
      href={REPO_URL}
      target="_blank"
      rel="noreferrer"
      className="mx-3 mb-1 flex items-center gap-2 rounded-[8px] px-2.5 py-1.5 text-caption text-muted hover:bg-surface-3 hover:text-fg"
    >
      <GithubLogo size={15} aria-hidden className="shrink-0" />
      <span className="min-w-0 flex-1 truncate">Star on GitHub</span>
      <ArrowUpRight size={12} aria-hidden className="shrink-0 text-faint" />
    </a>
  );
}

/** The signed-in person, and the way out. */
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
          className="flex h-8 w-8 items-center justify-center rounded-full bg-surface-3 text-small font-semibold text-fg hover:bg-surface-2"
        >
          {user.name.slice(0, 1).toUpperCase()}
        </Link>
        <button
          type="button"
          onClick={signOutAndLeave}
          disabled={signOut.isPending}
          aria-label="sign out"
          title="sign out"
          className="flex h-8 w-8 items-center justify-center rounded-full text-faint hover:bg-surface-3 hover:text-fg"
        >
          <SignOut size={15} aria-hidden />
        </button>
      </div>
    );
  }
  return (
    <div className="flex items-center gap-2 border-t border-line px-3 py-2.5">
      <Link
        to="/settings/profile"
        className="min-w-0 flex-1 rounded-md px-1 py-0.5 hover:bg-surface-3"
      >
        <div className="truncate text-small font-medium text-fg">{user.name}</div>
        <div className="truncate text-caption text-faint">{user.email}</div>
      </Link>
      <Button variant="quiet" disabled={signOut.isPending} onClick={signOutAndLeave}>
        sign out
      </Button>
    </div>
  );
}

export type GatewayStatus = "Online" | "Offline" | "Connecting";

export function GatewayIndicator({ status }: { status: GatewayStatus }) {
  return <span role="img" aria-label={"Gateway " + status.toLowerCase()} title={"Gateway " + status.toLowerCase()}
    className={"inline-block size-2 shrink-0 rounded-full " + ({ Online: "bg-pos", Offline: "bg-neg", Connecting: "bg-faint" })[status]} />;
}

export function SidebarFooter({ note, version, status, collapsed }: {
  note?: string; version?: string; status: GatewayStatus; collapsed: boolean;
}) {
  return (
    <div className="border-t border-line px-3 py-3">
      {!collapsed && note?.trim() && <p className="mb-2 truncate text-caption text-faint" title={note.trim()}>{note}</p>}
      <div className={"flex items-center gap-2 text-caption text-muted" + (collapsed ? " justify-center" : "")}>
        <GatewayIndicator status={status} />
        {!collapsed && <><span>{status}</span>{version && <span className="ml-auto tnum">v{version}</span>}</>}
      </div>
    </div>
  );
}
