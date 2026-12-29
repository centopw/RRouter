import { useEffect, useState } from "react";
import { Link, useBlocker } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Check } from "@phosphor-icons/react";
import { api } from "../../lib/api";
import { cx } from "../../lib/cx";
import { Button, ConfirmDialog, ErrorNote, Field, Input, PageHeader } from "../../components/ui";
import { BrandMark } from "../../components/brand-mark";
import { HeroTile, Tile, TileGrid } from "../../components/molecules/Tile";
import { GATEWAY_SETTINGS_KEY, UNSET_ACCENT, useGatewaySettings, type Brand } from "./gateway-settings";
import { SaveBar } from "./save-bar";

const BRAND_KEYS = ["brand_name", "brand_color", "logo_url", "footer_text"] as const;

const PICKER_START = "#15803d";

const ACCENT_PRESETS = [
  { name: "Cobalt", hex: "#1d4ed8" },
  { name: "Emerald", hex: "#15803d" },
  { name: "Indigo", hex: "#4f46e5" },
  { name: "Rose", hex: "#be123c" },
  { name: "Amber", hex: "#b45309" },
] as const;

function brandPatch(draft: Brand): Brand {
  return Object.fromEntries(BRAND_KEYS.map((key) => [key, draft[key]]));
}

function brandKey(value: Brand | undefined): string | null {
  return value ? BRAND_KEYS.map((key) => `${key}:${value[key] ?? ""}`).join("\n") : null;
}

export default function GeneralSettings() {
  const client = useQueryClient();
  const settings = useGatewaySettings();

  const [draft, setDraft] = useState<Brand>({});
  const [baseline, setBaseline] = useState<Brand | null>(null);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<unknown>(null);

  useEffect(() => {
    if (!settings.data || dirty) return;
    setDraft(settings.data);
    setBaseline(settings.data);
  }, [settings.data, dirty]);

  const set = (key: (typeof BRAND_KEYS)[number]) => (value: string) => {
    setDraft((d) => ({ ...d, [key]: value }));
    setDirty(true);
    setError(null);
  };

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      const saved = await api.put<Brand>("/api/settings", brandPatch(draft));
      client.setQueryData(GATEWAY_SETTINGS_KEY, saved);
      setDirty(false);
      await client.invalidateQueries({ queryKey: GATEWAY_SETTINGS_KEY });
    } catch (e) {
      setError(e);
    } finally {
      setSaving(false);
    }
  };

  const storedChanged =
    dirty && baseline !== null && brandKey(settings.data) !== brandKey(baseline);

  const blocker = useBlocker(
    ({ currentLocation, nextLocation }) =>
      dirty && !saving && currentLocation.pathname !== nextLocation.pathname,
  );

  useEffect(() => {
    if (!dirty) return;
    const warn = (event: BeforeUnloadEvent) => {
      event.preventDefault();
      event.returnValue = "";
    };
    window.addEventListener("beforeunload", warn);
    return () => window.removeEventListener("beforeunload", warn);
  }, [dirty]);

  const [isDarkTheme, setIsDarkTheme] = useState(
    () =>
      typeof document !== "undefined" &&
      (document.documentElement.dataset.theme === "dark" ||
        document.documentElement.classList.contains("dark")),
  );

  useEffect(() => {
    const root = document.documentElement;
    const sync = () =>
      setIsDarkTheme(root.dataset.theme === "dark" || root.classList.contains("dark"));
    sync();
    const observer = new MutationObserver(sync);
    observer.observe(root, { attributes: true, attributeFilter: ["data-theme", "class"] });
    return () => observer.disconnect();
  }, []);

  const typedColor = draft.brand_color?.trim() ?? "";
  const color = typedColor.toLowerCase() === UNSET_ACCENT ? "" : typedColor;
  const colorOk = /^#[0-9a-f]{3,8}$/i.test(color);
  const parsedRgb = colorOk ? parseHexColor(color) : null;
  const pickerHex = parsedRgb ? toHex6(parsedRgb) : PICKER_START;
  const accentKey = parsedRgb ? pickerHex : color.toLowerCase();
  const accentCustomized = color !== "";
  const previewInk: Rgb = isDarkTheme ? [13, 16, 23] : [255, 255, 255];
  const previewInkHex = toHex6(previewInk);
  const activeContrast = parsedRgb ? contrastRatio(parsedRgb, previewInk) : null;
  const lowContrast = activeContrast !== null && activeContrast < 4.5;

  const previewName = draft.brand_name?.trim() || "RRouter";
  const previewLogo = /^(https?:\/\/|data:image\/)/.test(draft.logo_url?.trim() ?? "")
    ? draft.logo_url?.trim()
    : undefined;
  const previewFooter = draft.footer_text?.trim();

  return (
    <>
      <PageHeader
        title="General"
        actions={
          <Link
            to="/setup"
            className="inline-flex h-11 items-center rounded-xl bg-surface px-4 text-body font-medium text-fg transition-colors hover:bg-surface-2"
          >
            Run setup again
          </Link>
        }
      />

      {settings.isError ? (
        <div className="mb-4">
          <ErrorNote error={settings.error} onRetry={() => void settings.refetch()} />
        </div>
      ) : null}

      <TileGrid>
        <HeroTile
          tone="amber"
          title={previewName}
          detail="Your name, logo and colour, as people see them in the dashboard."
          art={
            <div className="flex h-full items-center justify-end pl-4 pr-4">
              <div className="w-full max-w-[240px] rounded-2xl bg-surface p-1 text-fg">
                <div className="flex h-6 items-center gap-2 px-3">
                  {previewLogo ? (
                    <img src={previewLogo} alt="" className="h-4 max-w-[110px] object-contain" />
                  ) : (
                    <BrandMark decorative className="size-4 shrink-0" />
                  )}
                  <span className="min-w-0 truncate text-small font-semibold">{previewName}</span>
                </div>
                <span
                  className="mt-1 flex h-7 items-center rounded-xl px-3 text-small font-semibold"
                  style={parsedRgb ? { backgroundColor: pickerHex, color: previewInkHex } : { backgroundColor: "var(--color-accent)", color: "var(--color-accent-ink)" }}
                >
                  Add provider
                </span>
                <span className="mt-1 flex h-6 items-center rounded-xl bg-surface-2 px-3 text-caption text-muted max-[1180px]:hidden">Models</span>
                <p className="mt-1 truncate px-3 text-caption leading-snug text-muted max-[1180px]:hidden">{previewFooter || "No footer note"}</p>
              </div>
            </div>
          }
        />

        <Tile title="Accent colour" span="col-span-12 min-[1180px]:col-span-4">
          <div className="flex flex-wrap items-center gap-2.5">
            {ACCENT_PRESETS.map((preset) => {
              const active = accentKey === preset.hex;
              return (
                <button
                  key={preset.hex}
                  type="button"
                  title={preset.name}
                  aria-label={`${preset.name} accent`}
                  aria-pressed={active}
                  onClick={() => {
                    if (!active) set("brand_color")(preset.hex);
                  }}
                  style={{ backgroundColor: preset.hex }}
                  className="grid size-11 place-items-center rounded-xl text-white focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-focus-ring)]"
                >
                  {active ? <Check size={18} weight="bold" aria-hidden /> : null}
                </button>
              );
            })}
          </div>
          <div className="mt-4 flex items-center gap-2">
            <label
              title="Pick any colour"
              className="relative size-11 shrink-0 cursor-pointer overflow-hidden rounded-xl focus-within:outline focus-within:outline-2 focus-within:outline-offset-2 focus-within:outline-[var(--color-focus-ring)]"
              style={{ backgroundColor: parsedRgb ? pickerHex : "var(--color-accent)" }}
            >
              <input
                type="color"
                aria-label="accent colour picker"
                value={pickerHex}
                onChange={(e) => set("brand_color")(e.target.value)}
                className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
              />
            </label>
            <Input
              value={color === "" ? "" : draft.brand_color ?? ""}
              onChange={set("brand_color")}
              placeholder="Default green"
              ariaLabel="accent colour hex"
              size="lg"
              mono
            />
            {accentCustomized ? (
              <Button size="lg" onClick={() => set("brand_color")("")} title="Go back to the default green">
                Reset
              </Button>
            ) : null}
          </div>
          {color !== "" && !parsedRgb ? (
            <p role="alert" className="mt-3 text-small text-[var(--color-neg-ink)]">
              Enter a hex colour, for example #1d4ed8.
            </p>
          ) : activeContrast !== null ? (
            <p role="status" className={cx("mt-3 text-small tnum", lowContrast ? "text-[var(--color-warn-ink)]" : "text-muted")}>
              {lowContrast
                ? `Text on this colour is hard to read (contrast ${activeContrast.toFixed(1)} to 1, aim for 4.5).`
                : `Text on this colour is easy to read (contrast ${activeContrast.toFixed(1)} to 1).`}
            </p>
          ) : null}
        </Tile>

        <Tile title="Name and footer" span="col-span-12 md:col-span-6">
          <div className="grid gap-4">
            <Field label="Name" hint="Also shown in the browser tab.">
              <Input size="lg" value={draft.brand_name ?? ""} onChange={set("brand_name")} placeholder="RRouter" ariaLabel="brand name" />
            </Field>
            <Field label="Footer note" hint="One line at the bottom of the sidebar.">
              <Input size="lg" value={draft.footer_text ?? ""} onChange={set("footer_text")} placeholder="Internal gateway" ariaLabel="footer note" />
            </Field>
          </div>
        </Tile>

        <Tile title="Logo" span="col-span-12 md:col-span-6">
          <div className="mb-4 grid h-[92px] place-items-center rounded-xl bg-surface-2 text-fg">
            {previewLogo ? (
              <img src={previewLogo} alt="" className="max-h-14 max-w-[70%] object-contain" />
            ) : (
              <BrandMark decorative className="h-12 w-12" />
            )}
          </div>
          <Field label="Logo address" hint="A web address or a data:image address. Leave it empty to keep the RRouter mark.">
            <Input size="lg" value={draft.logo_url ?? ""} onChange={set("logo_url")} placeholder="https://example.com/logo.svg" ariaLabel="logo url" />
          </Field>
        </Tile>

        <SaveBar
          status={
            storedChanged ? (
              <span className="text-[var(--color-warn-ink)]">
                Another admin saved new branding while you were editing. Saving replaces theirs.
              </span>
            ) : dirty ? "Unsaved changes" : "Everything is saved"
          }
        >
          {storedChanged ? <Button onClick={() => setDirty(false)}>Load theirs</Button> : null}
          <Button variant="primary" onClick={() => void save()} disabled={saving || !dirty}>
            {saving ? "Saving…" : "Save branding"}
          </Button>
        </SaveBar>
      </TileGrid>
      {error ? <ErrorNote error={error} title="Could not save branding" className="mt-2.5" /> : null}

      <ConfirmDialog
        open={blocker.state === "blocked"}
        title="Discard unsaved changes?"
        message="The branding edits on this page were never saved. Leaving this page discards them."
        confirmLabel="Discard changes"
        onConfirm={() => {
          if (blocker.state === "blocked") blocker.proceed();
        }}
        onClose={() => {
          if (blocker.state === "blocked") blocker.reset();
        }}
      />
    </>
  );
}

type Rgb = [number, number, number];

function parseHexColor(input: string): Rgb | null {
  const hex = input.replace(/^#/, "");
  const full =
    hex.length === 3 || hex.length === 4
      ? hex
          .slice(0, 3)
          .split("")
          .map((c) => c + c)
          .join("")
      : hex.slice(0, 6);
  if (!/^[0-9a-f]{6}$/i.test(full)) return null;
  return [
    parseInt(full.slice(0, 2), 16),
    parseInt(full.slice(2, 4), 16),
    parseInt(full.slice(4, 6), 16),
  ];
}

function toHex6([r, g, b]: Rgb): string {
  return `#${[r, g, b].map((c) => c.toString(16).padStart(2, "0")).join("")}`;
}

function channelLuminance(c8: number): number {
  const c = c8 / 255;
  return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
}

function relativeLuminance([r, g, b]: Rgb): number {
  return (
    0.2126 * channelLuminance(r) + 0.7152 * channelLuminance(g) + 0.0722 * channelLuminance(b)
  );
}

function contrastRatio(a: Rgb, b: Rgb): number {
  const la = relativeLuminance(a);
  const lb = relativeLuminance(b);
  const [light, dark] = la >= lb ? [la, lb] : [lb, la];
  return (light + 0.05) / (dark + 0.05);
}
