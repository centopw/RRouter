import { MoonIcon, SunIcon } from "@phosphor-icons/react";
import { PageHeader } from "../../components/ui";
import { useAppearance, type Theme } from "../../lib/appearance";
import { cx } from "../../lib/cx";

const THEMES = [
  { id: "light", label: "Light", icon: SunIcon },
  { id: "dark", label: "Dark", icon: MoonIcon },
] as const;

function Preview({ theme }: { theme: Theme }) {
  return (
    <span
      aria-hidden
      data-theme={theme}
      className="grid h-40 grid-cols-[1fr_2.4fr_1.2fr] grid-rows-2 gap-2 rounded-xl bg-[var(--sem-bg)] p-2"
    >
      <span className="row-span-2 flex flex-col gap-1.5 rounded-xl bg-[var(--sem-surface)] p-2">
        <span className="h-3 rounded-full bg-tile-cyan" />
        <span className="h-3 w-3/4 rounded-full bg-[var(--sem-surface-3)]" />
        <span className="h-3 w-1/2 rounded-full bg-[var(--sem-surface-3)]" />
      </span>
      <span className="rounded-xl bg-tile-mint" />
      <span className="rounded-xl bg-[var(--sem-surface)]" />
      <span className="col-span-2 rounded-xl bg-[var(--sem-surface)]" />
    </span>
  );
}

export default function AppearanceSettings() {
  const { theme, setTheme } = useAppearance();
  return (
    <>
      <PageHeader title="Appearance" subtitle="Applies to this browser only." />
      <fieldset className="grid gap-2.5 sm:grid-cols-2">
        <legend className="sr-only">Theme</legend>
        {THEMES.map(({ id, label, icon: Icon }) => (
          <label
            key={id}
            className={cx(
              "relative flex cursor-pointer flex-col gap-3 rounded-2xl p-3 transition-colors has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-[var(--color-focus-ring)]",
              theme === id ? "bg-tile-cyan text-tile-ink" : "bg-surface text-fg hover:bg-surface-2",
            )}
          >
            <input
              type="radio"
              name="theme"
              value={id}
              checked={theme === id}
              onChange={() => setTheme(id)}
              className="sr-only"
            />
            <Preview theme={id} />
            <span className="flex items-center gap-2 px-1 pb-1 text-body font-semibold">
              <Icon size={18} aria-hidden />
              {label}
            </span>
          </label>
        ))}
      </fieldset>
    </>
  );
}
