import type { ReactNode } from "react";
import { Tile } from "../../components/molecules/Tile";

export function SaveBar({ status, children }: { status: ReactNode; children: ReactNode }) {
  return (
    <Tile className="flex-row flex-wrap items-center justify-between gap-3 !py-3.5">
      <div role="status" aria-live="polite" className="min-w-0 text-small text-muted">{status}</div>
      <div className="flex flex-wrap items-center gap-2">{children}</div>
    </Tile>
  );
}
