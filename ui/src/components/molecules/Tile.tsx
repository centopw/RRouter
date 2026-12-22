import type { ReactNode } from "react";
import { cx } from "../../lib/cx";
import type { TileTone } from "../provider-brands";

export function TileGrid({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cx("tile-grid grid grid-cols-12 gap-2.5", className)}>{children}</div>;
}

export function Tile({ title, aside, span = "col-span-12", flush = false, className, children, id }: {
  title?: string;
  aside?: ReactNode;
  span?: string;
  flush?: boolean;
  className?: string;
  children: ReactNode;
  id?: string;
}) {
  return (
    <section
      id={id}
      className={cx("relative flex min-w-0 flex-col overflow-hidden rounded-2xl bg-surface", flush ? "px-1.5 pb-1 pt-5" : "px-[22px] py-5", span, className)}
    >
      {title ? (
        <div className={cx("mb-3 flex flex-wrap items-center justify-between gap-x-3 gap-y-1", flush && "px-4")}>
          <h2 className="text-body font-semibold">{title}</h2>
          {aside ? <div className="text-small text-muted">{aside}</div> : null}
        </div>
      ) : null}
      {children}
    </section>
  );
}

export function IconSquare({ children }: { children: ReactNode }) {
  return <span className="grid size-[38px] shrink-0 place-items-center rounded-xl bg-surface-3 text-fg">{children}</span>;
}

export function StatTile({ value, label, className, children }: {
  value: ReactNode;
  label: string;
  className?: string;
  children?: ReactNode;
}) {
  return (
    <Tile span="col-span-6 min-[1180px]:col-span-2" className={cx("min-h-[190px]", className)}>
      <div className="truncate text-kpi font-bold max-sm:text-[34px] max-[1500px]:min-[1180px]:text-[34px]">{value}</div>
      <p className="text-small text-muted">{label}</p>
      {children}
    </Tile>
  );
}

const TONES: Record<TileTone, string> = {
  mint: "bg-tile-mint",
  cyan: "bg-tile-cyan",
  amber: "bg-tile-amber",
  coral: "bg-tile-coral",
  blue: "bg-tile-blue",
  violet: "bg-tile-violet",
};

export function HeroTile({ tone, title, detail, art, children }: {
  tone: TileTone;
  title: string;
  detail: string;
  art: ReactNode;
  children?: ReactNode;
}) {
  return (
    <section
      className={cx(
        "relative col-span-12 flex min-h-[226px] flex-col overflow-hidden rounded-2xl px-[22px] pb-5 pt-[172px] text-tile-ink sm:pt-5 min-[1180px]:col-span-8",
        TONES[tone],
      )}
    >
      <div className="absolute inset-x-0 top-0 h-[166px] overflow-hidden sm:left-auto sm:h-full sm:w-[64%] sm:[mask-image:linear-gradient(to_right,transparent,#000_38%)]">{art}</div>
      <h2 className="relative text-display font-bold text-balance sm:max-w-[9.5em]">{title}</h2>
      <p className="relative mt-2 text-body sm:max-w-[17.5em]">{detail}</p>
      {children ? <div className="relative mt-auto flex flex-wrap gap-2 pt-4">{children}</div> : null}
    </section>
  );
}

export const HERO_ACTION =
  "inline-flex h-11 items-center gap-2 rounded-xl px-4 text-body font-semibold transition-transform active:scale-[0.97] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-tile-ink";
export const HERO_PRIMARY = `${HERO_ACTION} bg-tile-ink text-white`;
export const HERO_SECONDARY = `${HERO_ACTION} bg-tile-ink/12 text-tile-ink`;
