import type { ReactNode } from "react";
import { ErrorNote } from "./molecules/ErrorNote";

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
