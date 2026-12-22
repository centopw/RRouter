import type { ReactNode } from "react";

export function SettingRow({ label, detail, detailId, children }: {
  label: string;
  detail?: ReactNode;
  detailId?: string;
  children: ReactNode;
}) {
  return (
    <div className="flex min-h-9 items-center justify-between gap-4">
      <div className="min-w-0">
        <p className="text-body text-fg">{label}</p>
        {detail ? <p id={detailId} className="mt-0.5 max-w-[56ch] text-small text-muted text-pretty">{detail}</p> : null}
      </div>
      <div className="flex min-w-0 shrink-0 items-center">{children}</div>
    </div>
  );
}
