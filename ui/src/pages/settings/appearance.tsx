import { ArrowCounterClockwise, Check, ListDashes, MoonStars, Rows, Sun } from "@phosphor-icons/react";
import type { ComponentType, ReactNode } from "react";
import { PageHeader } from "../../components/ui";
import {
  CORNERS,
  PALETTES,
  useAppearance,
  type Corners,
  type Density,
  type Palette,
  type PalettePreview,
  type Theme,
} from "../../lib/appearance";
import { cx } from "../../lib/cx";

const THEMES: Array<{
  id: Theme;
  title: string;
  hint: string;
  icon: ComponentType<{ size?: number; weight?: "bold" | "regular" }>;
}> = [
  {
    id: "light",
    title: "Light",
    hint: "Paper surfaces for daylight and desk work",
    icon: Sun,
  },
  {
    id: "dark",
    title: "Dark",
    hint: "Low-glare surfaces for night shifts",
    icon: MoonStars,
  },
];

const DENSITIES: Array<{
  id: Density;
  title: string;
  hint: string;
  icon: ComponentType<{ size?: number; weight?: "bold" | "regular" }>;
  rows: number;
}> = [
  {
    id: "comfortable",
    title: "Comfortable",
    hint: "Roomy rows · easier to scan and click",
    icon: Rows,
    rows: 3,
  },
  {
    id: "compact",
    title: "Compact",
    hint: "Tighter rows · more on every screen",
    icon: ListDashes,
    rows: 5,
  },
];

const CORNER_HINTS: Record<Corners, string> = {
  crisp: "Sharper 4–8px edges for dense tables",
  bento: "The signature 12–16px Bento tiles",
  soft: "Rounded 16–22px surfaces, calmer shapes",
};

function CheckMark({ checked }: { checked: boolean }) {
  return (
    <span
      className={cx(
        "flex h-5 w-5 shrink-0 items-center justify-center rounded-full border transition-colors",
        checked
          ? "border-bgw-primary bg-bgw-primary text-bgw-on-primary"
          : "border-bgw-strong bg-bgw-surface text-transparent",
      )}
      aria-hidden="true"
    >
      <Check size={11} weight="bold" />
    </span>
  );
}

function MiniDashboard({ p }: { p: PalettePreview }) {
  return (
    <span
      className="flex h-28 w-full overflow-hidden border"
      style={{ backgroundColor: p.bg, borderColor: p.line, borderRadius: "var(--radius-input)" }}
      aria-hidden="true"
    >
      <span
        className="flex w-10 shrink-0 flex-col gap-1.5 border-r p-1.5"
        style={{ backgroundColor: p.sidebar, borderColor: p.line }}
      >
        <span className="mb-0.5 flex items-center gap-1">
          <span className="h-1.5 w-1.5 rounded-full" style={{ backgroundColor: p.accent }} />
          <span className="h-1 w-4 rounded-full" style={{ backgroundColor: p.ink, opacity: 0.7 }} />
        </span>
        <span className="h-1 w-full rounded-full" style={{ backgroundColor: p.accent, opacity: 0.9 }} />
        <span className="h-1 w-4/5 rounded-full" style={{ backgroundColor: p.line }} />
        <span className="h-1 w-3/5 rounded-full" style={{ backgroundColor: p.line }} />
        <span className="mt-auto h-1 w-full rounded-full" style={{ backgroundColor: p.line }} />
      </span>
      <span className="flex min-w-0 flex-1 flex-col">
        <span
          className="flex h-5 shrink-0 items-center gap-1 border-b px-1.5"
          style={{ backgroundColor: p.surface, borderColor: p.line }}
        >
          <span
            className="h-2 flex-1 rounded-sm border"
            style={{ backgroundColor: p.elevated, borderColor: p.line }}
          />
          <span className="h-1.5 w-1.5 rounded-full" style={{ backgroundColor: p.pos }} />
          <span className="h-2 w-4 rounded-sm" style={{ backgroundColor: p.accent }} />
        </span>
        <span className="flex flex-1 gap-1.5 p-1.5">
          <span
            className="flex flex-[1.4] flex-col justify-between rounded-md border p-1"
            style={{ backgroundColor: p.surface, borderColor: p.line }}
          >
            <span className="flex flex-col gap-1">
              <span className="h-1 w-2/3 rounded-full" style={{ backgroundColor: p.muted, opacity: 0.55 }} />
              <span className="h-1 w-1/2 rounded-full" style={{ backgroundColor: p.line }} />
            </span>
            <span className="flex h-6 items-end gap-0.5">
              {[0.45, 0.7, 0.5, 0.95, 0.6, 0.8, 0.35].map((h, index) => (
                <span
                  key={index}
                  className="flex-1 rounded-[2px]"
                  style={{
                    height: `${Math.round(h * 100)}%`,
                    backgroundColor: index === 3 ? p.accent : p.line,
                  }}
                />
              ))}
            </span>
          </span>
          <span className="flex flex-1 flex-col gap-1.5">
            <span
              className="flex flex-1 flex-col gap-1 rounded-md border p-1"
              style={{ backgroundColor: p.surface, borderColor: p.line }}
            >
              <span className="flex items-center gap-1">
                <span className="h-1 w-1 rounded-full" style={{ backgroundColor: p.pos }} />
                <span
                  className="h-1 w-4 rounded-full"
                  style={{ backgroundColor: p.muted, opacity: 0.6 }}
                />
              </span>
              <span className="mt-0.5 h-1 w-4/5 rounded-full" style={{ backgroundColor: p.line }} />
              <span className="h-1 w-3/5 rounded-full" style={{ backgroundColor: p.line }} />
              <span
                className="mt-auto flex h-2.5 w-full items-center rounded-[2px] px-1"
                style={{ backgroundColor: p.selected }}
              >
                <span className="h-1 w-3 rounded-full" style={{ backgroundColor: p.accentText }} />
              </span>
            </span>
            <span className="flex items-center gap-1">
              <span
                className="flex h-3 flex-1 items-center justify-center rounded-sm"
                style={{ backgroundColor: p.accent }}
              >
                <span className="h-1 w-4 rounded-full" style={{ backgroundColor: p.accentInk }} />
              </span>
              <span
                className="flex h-3 w-4 items-center justify-center rounded-sm border"
                style={{ backgroundColor: p.surface, borderColor: p.line }}
              >
                <span className="h-1 w-2 rounded-full" style={{ backgroundColor: p.muted }} />
              </span>
            </span>
          </span>
        </span>
      </span>
    </span>
  );
}

function OptionCard({
  checked,
  onSelect,
  label,
  title,
  hint,
  icon: Icon,
  children,
}: {
  checked: boolean;
  onSelect: () => void;
  label: string;
  title: string;
  hint: string;
  icon?: ComponentType<{ size?: number; weight?: "bold" | "regular" }>;
  children?: ReactNode;
}) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={checked}
      aria-label={label}
      tabIndex={checked ? 0 : -1}
      onClick={onSelect}
      onKeyDown={(event) => {
        if (event.key !== " " && event.key !== "Enter") return;
        event.preventDefault();
        onSelect();
      }}
      className={cx(
        "flex flex-col gap-3 rounded-xl border p-3 text-left transition-colors",
        checked
          ? "border-bgw-primary bg-bgw-primary-soft/60"
          : "border-bgw-border bg-bgw-elevated hover:border-bgw-strong hover:bg-bgw-subtle",
      )}
    >
      {children}
      <span className="flex items-start justify-between gap-2">
        <span className="min-w-0">
          <span className="flex items-center gap-1.5 text-xs font-bold text-bgw-ink">
            {Icon ? <Icon size={14} weight="bold" /> : null}
            {title}
          </span>
          <span className="mt-0.5 block text-[11px] leading-snug text-bgw-muted">{hint}</span>
        </span>
        <CheckMark checked={checked} />
      </span>
    </button>
  );
}

export default function AppearanceSettings() {
  const { theme, density, palette, corners, setTheme, setDensity, setPalette, setCorners } =
    useAppearance();
  const activePalette = PALETTES.find((p) => p.id === palette) ?? PALETTES[0]!;
  const previewAccent = (mode: Theme, key: "bg" | "selected" | "accent" | "ink") =>
    (mode === "dark" ? activePalette.dark : activePalette.light)[key];
  const customized =
    palette !== "alabaster" || corners !== "bento" || theme !== "light" || density !== "comfortable";

  return (
    <>
      <PageHeader
        title="Appearance"
        subtitle="Palette, colour mode, density and corner shape apply to this browser only."
        actions={
          customized ? (
            <button
              type="button"
              onClick={() => {
                setPalette("alabaster");
                setCorners("bento");
                setTheme("light");
                setDensity("comfortable");
              }}
              className="inline-flex items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-elevated px-2.5 py-1.5 text-[11px] font-semibold text-bgw-muted transition-colors hover:bg-bgw-subtle hover:text-bgw-ink"
            >
              <ArrowCounterClockwise size={13} weight="bold" />
              Reset to Alabaster
            </button>
          ) : null
        }
      />

      <section
        className="mb-4 border border-bgw-border bg-bgw-surface p-5"
        style={{ borderRadius: "var(--radius-surface)" }}
      >
        <div className="mb-4 flex flex-wrap items-start justify-between gap-2">
          <div>
            <h2 className="text-sm font-bold text-bgw-ink">Theme Palette</h2>
            <p className="mt-0.5 text-xs text-bgw-muted">
              Six handcrafted Bento palettes. Previews follow your current colour mode.
            </p>
          </div>
          <span className="rounded-full bg-bgw-sage-soft px-2 py-0.5 text-[11px] font-medium text-bgw-sage">
            applies instantly
          </span>
        </div>
        <div
          role="radiogroup"
          aria-label="Theme palette"
          className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3"
        >
          {PALETTES.map((option) => {
            const checked = palette === option.id;
            const preview = theme === "dark" ? option.dark : option.light;
            return (
              <button
                key={option.id}
                type="button"
                role="radio"
                aria-checked={checked}
                aria-label={option.name}
                tabIndex={checked ? 0 : -1}
                onClick={() => setPalette(option.id as Palette)}
                onKeyDown={(event) => {
                  if (event.key !== " " && event.key !== "Enter") return;
                  event.preventDefault();
                  setPalette(option.id as Palette);
                }}
                className={cx(
                  "group relative flex flex-col gap-2.5 border p-2.5 text-left transition-colors",
                  checked
                    ? "border-bgw-primary bg-bgw-primary-soft/50"
                    : "border-bgw-border bg-bgw-elevated hover:border-bgw-strong hover:bg-bgw-subtle",
                )}
                style={{ borderRadius: "var(--radius-card)" }}
              >
                <MiniDashboard p={preview} />
                <span className="flex items-start justify-between gap-2">
                  <span className="min-w-0">
                    <span className="block truncate text-xs font-bold text-bgw-ink">
                      {option.name}
                    </span>
                    <span className="mt-0.5 block text-[11px] leading-snug text-bgw-muted">
                      {option.vibe}
                    </span>
                  </span>
                  <CheckMark checked={checked} />
                </span>
              </button>
            );
          })}
        </div>
      </section>

      <div className="grid gap-4 lg:grid-cols-3">
        <section
          className="border border-bgw-border bg-bgw-surface p-5"
          style={{ borderRadius: "var(--radius-surface)" }}
        >
          <div className="mb-4">
            <h2 className="text-sm font-bold text-bgw-ink">Color Mode</h2>
            <p className="mt-0.5 text-xs text-bgw-muted">
              Each palette has a matched light and dark set.
            </p>
          </div>
          <div role="radiogroup" aria-label="Color mode" className="grid gap-3 sm:grid-cols-2">
            {THEMES.map((option) => (
              <OptionCard
                key={option.id}
                checked={theme === option.id}
                onSelect={() => setTheme(option.id)}
                label={option.title}
                title={option.title}
                hint={option.hint}
                icon={option.icon}
              >
                <span className="flex h-12 items-end gap-1 rounded-lg border border-bgw-border p-1.5">
                  {(["bg", "selected", "accent", "ink"] as const).map((key) => (
                    <span
                      key={key}
                      className="h-full flex-1 rounded-md border border-bgw-border/50"
                      style={{ backgroundColor: previewAccent(option.id, key) }}
                    />
                  ))}
                </span>
              </OptionCard>
            ))}
          </div>
        </section>

        <section
          className="border border-bgw-border bg-bgw-surface p-5"
          style={{ borderRadius: "var(--radius-surface)" }}
        >
          <div className="mb-4">
            <h2 className="text-sm font-bold text-bgw-ink">Display Density</h2>
            <p className="mt-0.5 text-xs text-bgw-muted">
              How much breathing room lists and tables get.
            </p>
          </div>
          <div role="radiogroup" aria-label="Display density" className="grid gap-3">
            {DENSITIES.map((option) => (
              <OptionCard
                key={option.id}
                checked={density === option.id}
                onSelect={() => setDensity(option.id)}
                label={option.title}
                title={option.title}
                hint={option.hint}
                icon={option.icon}
              >
                <span className="flex flex-col gap-1 rounded-lg border border-bgw-border bg-bgw-surface p-2">
                  {Array.from({ length: option.rows }, (_, index) => (
                    <span
                      key={index}
                      className="flex items-center gap-1.5"
                      style={{ height: option.id === "compact" ? 6 : 10 }}
                    >
                      <span className="h-full w-1.5 rounded-full bg-bgw-primary" />
                      <span className="h-full flex-1 rounded-sm bg-bgw-subtle" />
                      <span className="h-full w-8 rounded-sm bg-bgw-subtle" />
                    </span>
                  ))}
                </span>
              </OptionCard>
            ))}
          </div>
        </section>

        <section
          className="border border-bgw-border bg-bgw-surface p-5"
          style={{ borderRadius: "var(--radius-surface)" }}
        >
          <div className="mb-4">
            <h2 className="text-sm font-bold text-bgw-ink">Corner Style</h2>
            <p className="mt-0.5 text-xs text-bgw-muted">
              The shape scale used by cards, inputs and surfaces.
            </p>
          </div>
          <div role="radiogroup" aria-label="Corner style" className="grid gap-3">
            {CORNERS.map((option) => (
              <OptionCard
                key={option.id}
                checked={corners === option.id}
                onSelect={() => setCorners(option.id as Corners)}
                label={`${option.name} corners`}
                title={option.name}
                hint={CORNER_HINTS[option.id]}
              >
                <span className="flex h-11 items-center gap-2 rounded-lg border border-bgw-border bg-bgw-bg p-2">
                  <span
                    className="flex h-full w-10 shrink-0 items-center justify-center border border-bgw-strong bg-bgw-surface"
                    style={{ borderRadius: option.radius }}
                  >
                    <span className="h-1 w-4 rounded-full bg-bgw-primary" />
                  </span>
                  <span className="flex flex-1 flex-col gap-1">
                    <span
                      className="h-3 w-full border border-bgw-border bg-bgw-elevated"
                      style={{ borderRadius: option.radius }}
                    />
                    <span
                      className="h-3 w-3/4 border border-bgw-border bg-bgw-elevated"
                      style={{ borderRadius: option.radius }}
                    />
                  </span>
                </span>
              </OptionCard>
            ))}
          </div>
        </section>
      </div>
    </>
  );
}
