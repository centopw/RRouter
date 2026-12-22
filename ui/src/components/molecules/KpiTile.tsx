import type { ReactNode } from "react";
import { cx } from "../../lib/cx";

export function KpiTile({ label, value, suffix, detail, className }: {
  label: string;
  value: ReactNode;
  suffix?: ReactNode;
  detail?: string;
  className?: string;
}) {
  return (
    <article className={cx("flex min-w-0 flex-col rounded-2xl bg-surface px-[22px] py-5", className)}>
      <p className="flex min-w-0 items-baseline gap-1.5">
        <span className="truncate text-display font-bold tnum">{value}</span>
        {suffix ? <span className="truncate text-small text-muted">{suffix}</span> : null}
      </p>
      <p className="text-body font-medium text-balance">{label}</p>
      {detail ? <p title={detail} className="truncate text-small text-muted">{detail}</p> : null}
    </article>
  );
}
