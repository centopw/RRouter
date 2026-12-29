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
      className={cx("relative flex min-w-0 flex-col overflow-hidden rounded-2xl bg-surface", flush ? "px-2 pb-1 pt-5" : "px-[22px] py-5", span, className)}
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
    <Tile
      span="col-span-6 min-[1180px]:col-span-2"
      className={cx("has-[.chart-bleed]:max-[1180px]:pb-[116px]", className)}
    >
      <div className="truncate text-display font-bold">{value}</div>
      <p className="text-small text-muted">{label}</p>
      {children ? <div className="mt-auto">{children}</div> : null}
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
        "relative col-span-12 flex flex-col overflow-hidden rounded-2xl px-[22px] py-5 text-tile-ink min-[1180px]:col-span-8",
        TONES[tone],
      )}
    >
      <div className="absolute inset-y-0 right-0 hidden w-[38%] overflow-hidden sm:block sm:[mask-image:linear-gradient(to_right,transparent,#000_6%)]">{art}</div>
      <div className="relative flex min-w-0 flex-1 flex-col sm:max-w-[58%]">
        <h2 className="text-title font-bold text-balance">{title}</h2>
        <p className="mt-1 text-body">{detail}</p>
        {children ? <div className="mt-auto flex flex-wrap gap-2 pt-3.5">{children}</div> : null}
      </div>
    </section>
  );
}

export const HERO_ACTION =
  "inline-flex h-11 items-center gap-2 rounded-xl px-4 text-body font-semibold transition-transform active:scale-[0.97] focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-tile-ink";
export const HERO_PRIMARY = `${HERO_ACTION} bg-tile-ink text-white`;
export const HERO_SECONDARY = `${HERO_ACTION} bg-tile-ink/12 text-tile-ink`;
