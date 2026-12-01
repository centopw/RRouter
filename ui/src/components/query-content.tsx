import type { ReactNode } from "react";
import { ErrorNote } from "./molecules/ErrorNote";

/** Render totals, lists, and empty states only after their query has answered. */
export function QueryContent({
  query,
  label,
  children,
}: {
  query: { status: "pending" | "error" | "success"; error: unknown; refetch: () => Promise<unknown> };
  label: string;
  children: ReactNode;
}) {
  if (query.status === "error") {
    return <ErrorNote title={`Could not load ${label}`} error={query.error} onRetry={() => void query.refetch()} />;
  }
  if (query.status === "pending") {
    return <p role="status" className="px-5 py-6 text-small text-muted">Loading {label}…</p>;
  }
  return children;
}
