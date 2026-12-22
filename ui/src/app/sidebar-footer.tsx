import { ArrowUpIcon, SignOutIcon } from "@phosphor-icons/react";
import { Link, useNavigate } from "react-router-dom";
import { useAuthState, useIsAdmin, useSignOut, useUpdateStatus } from "../lib/queries";

export const REPO_URL = "https://github.com/centopw/RRouter";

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
  return (
    <Link
      to="/settings/runtime"
      title={collapsed ? `${version} available` : preview || undefined}
      aria-label={`${version} update available`}
      className="flex h-10 items-center justify-center gap-2 rounded-xl bg-tile-violet px-3 text-small font-semibold text-tile-ink"
    >
      <ArrowUpIcon size={16} weight="bold" aria-hidden className="shrink-0" />
      {collapsed ? null : <span className="mr-auto truncate">{version} available</span>}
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
  return (
    <div className={collapsed ? "flex flex-col items-center gap-1" : "flex items-center gap-2.5 pl-1"}>
      <Link
        to="/settings/profile"
        aria-label={collapsed ? "My account" : undefined}
        title={`${user.name} · ${user.email}`}
        className="flex min-w-0 flex-1 items-center gap-2.5 rounded-xl"
      >
        <span aria-hidden className="grid size-9 shrink-0 place-items-center rounded-xl bg-tile-blue text-body font-bold text-tile-ink">
          {user.name.slice(0, 1).toUpperCase()}
        </span>
        {collapsed ? null : <span className="truncate text-body">{user.name}</span>}
      </Link>
      <button
        type="button"
        onClick={signOutAndLeave}
        disabled={signOut.isPending}
        aria-label="Sign out"
        title="Sign out"
        className="grid size-9 shrink-0 place-items-center rounded-xl text-muted transition-colors hover:bg-surface-2 hover:text-fg disabled:opacity-60"
      >
        <SignOutIcon size={18} aria-hidden />
      </button>
    </div>
  );
}

export type GatewayStatus = "Online" | "Offline" | "Connecting";

export function GatewayIndicator({ status }: { status: GatewayStatus }) {
  return <span role="img" aria-label={"Gateway " + status.toLowerCase()} title={"Gateway " + status.toLowerCase()}
    className={"inline-block size-2 shrink-0 rounded-full " + ({ Online: "bg-pos", Offline: "bg-neg", Connecting: "bg-faint" })[status]} />;
}
