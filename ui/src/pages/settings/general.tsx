import { useEffect, useState } from "react";
import { Link, useBlocker } from "react-router-dom";
import { useQueryClient } from "@tanstack/react-query";
import { Palette } from "@phosphor-icons/react";
import { api } from "../../lib/api";
import { cx } from "../../lib/cx";
import { Badge, Button, ConfirmDialog, ErrorNote, Field, Input, PageHeader } from "../../components/ui";
import { BrandMark } from "../../components/brand-mark";
import { useSystem } from "../../lib/queries";
import { GATEWAY_SETTINGS_KEY, useGatewaySettings, type Brand } from "./gateway-settings";

const BRAND_KEYS = ["brand_name", "brand_color", "logo_url", "footer_text"] as const;

const DEFAULT_ACCENT = "#c2410c";

const ACCENT_PRESETS = [
  { name: "Terracotta", hex: "#c2410c" },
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
  const system = useSystem();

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

  const color = draft.brand_color?.trim() ?? "";
  const colorOk = /^#[0-9a-f]{3,8}$/i.test(color);
  const parsedRgb = colorOk ? parseHexColor(color) : null;
  const pickerHex = parsedRgb ? toHex6(parsedRgb) : DEFAULT_ACCENT;
  const accentKey = parsedRgb ? pickerHex : color.toLowerCase();
  const accentCustomized = color !== "" && accentKey !== DEFAULT_ACCENT;
  const previewInk: Rgb = isDarkTheme ? [13, 16, 23] : [255, 255, 255];
  const previewInkHex = toHex6(previewInk);
  const contrastWhite = parsedRgb ? contrastRatio(parsedRgb, [255, 255, 255]) : null;
  const contrastInk = parsedRgb ? contrastRatio(parsedRgb, [13, 16, 23]) : null;
  const activeContrast = parsedRgb ? contrastRatio(parsedRgb, previewInk) : null;
  const lowContrast = activeContrast !== null && activeContrast < 4.5;

  const previewName = draft.brand_name?.trim() || "RRouter";
  const previewLogo = /^(https?:\/\/|data:image\/)/.test(draft.logo_url?.trim() ?? "")
    ? draft.logo_url?.trim()
    : undefined;
  const previewFooter = draft.footer_text?.trim();
  const monogram = previewName.slice(0, 1).toUpperCase();

  return (
    <>
      <PageHeader
        title="General"
        subtitle="How this deployment is named and marked, for the dashboard only."
        actions={
          <Link
            to="/setup"
            className="inline-flex h-8 items-center gap-1.5 rounded-lg border border-bgw-border bg-bgw-surface px-3 text-label-lg text-bgw-ink transition-colors hover:border-bgw-strong hover:bg-bgw-elevated"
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

      <div className="grid gap-4 lg:grid-cols-12">
        <section className="rounded-2xl border border-bgw-border bg-bgw-surface lg:col-span-7">
          <div className="flex flex-wrap items-start justify-between gap-2 border-b border-bgw-border px-5 py-4">
            <div>
              <h2 className="text-body font-bold text-bgw-ink">Branding</h2>
              <p className="mt-0.5 text-caption text-bgw-muted">
                Applies to the dashboard: sidebar, phone header and tab title.
              </p>
            </div>
            <Badge tone="neutral">applies to the dashboard</Badge>
          </div>

          <div className="grid gap-4 px-5 py-4 sm:grid-cols-2">
            <Field label="Name" hint="Shown in the sidebar, the phone header and the tab title.">
              <Input
                value={draft.brand_name ?? ""}
                onChange={set("brand_name")}
                placeholder="RRouter"
                ariaLabel="brand name"
              />
            </Field>

            <Field label="Footer note" hint="Shown as one line at the bottom of the sidebar.">
              <Input
                value={draft.footer_text ?? ""}
                onChange={set("footer_text")}
                placeholder="Internal gateway"
                ariaLabel="footer note"
              />
            </Field>

            <Field label="Logo URL" hint="http(s) or data:image URL. Empty keeps the default mark.">
              <Input
                value={draft.logo_url ?? ""}
                onChange={set("logo_url")}
                placeholder="https://example.com/logo.svg"
                ariaLabel="logo url"
              />
            </Field>

            <Field
              label="Accent colour"
              hint="Any CSS hex colour; used for highlights and focus."
            >
              <div className="flex items-center gap-2">
                <label
                  title="Pick accent colour"
                  className="relative h-8 w-10 shrink-0 cursor-pointer overflow-hidden rounded-[var(--comp-input-radius)] border border-bgw-border shadow-xs transition-shadow focus-within:ring-2 focus-within:ring-[var(--color-focus-ring)]/25"
                  style={{ backgroundColor: pickerHex }}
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
                  value={draft.brand_color ?? ""}
                  onChange={set("brand_color")}
                  placeholder={DEFAULT_ACCENT}
                  ariaLabel="accent colour hex"
                  mono
                />
              </div>
              <div className="mt-2 flex flex-wrap items-center gap-1.5">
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
                      className={cx(
                        "h-5 w-5 rounded-full border border-black/10 transition-shadow focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-[var(--color-focus-ring)]/40 focus-visible:ring-offset-2 focus-visible:ring-offset-bgw-surface",
                        active
                          ? "ring-2 ring-bgw-ink/60 ring-offset-1 ring-offset-bgw-surface"
                          : "hover:ring-2 hover:ring-bgw-border hover:ring-offset-1 hover:ring-offset-bgw-surface",
                      )}
                    />
                  );
                })}
                {accentCustomized ? (
                  <Button
                    size="sm"
                    variant="quiet"
                    className="ml-0.5 h-6 px-2 text-caption"
                    onClick={() => set("brand_color")(DEFAULT_ACCENT)}
                    title="Reset to the default accent"
                  >
                    Reset
                  </Button>
                ) : null}
              </div>
              {color !== "" && !parsedRgb ? (
                <p role="alert" className="mt-1.5 text-caption text-[var(--color-neg-ink)]">
                  Enter a valid CSS hex colour (e.g. #c2410c).
                </p>
              ) : null}
            </Field>
          </div>

          {storedChanged ? (
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 border-t border-bgw-border px-5 py-3">
              <p role="status" className="text-caption leading-snug text-[var(--color-warn-ink)]">
                Another admin changed the saved branding after this form loaded. Saving replaces
                those four fields with what is shown here.
              </p>
              <Button size="sm" variant="quiet" onClick={() => setDirty(false)}>
                reload saved values
              </Button>
            </div>
          ) : null}

          <div className="flex flex-wrap items-center gap-3 border-t border-bgw-border px-5 py-3">
            <Button variant="primary" onClick={() => void save()} disabled={saving || !dirty}>
              {saving ? "Saving…" : "Save branding"}
            </Button>
            {dirty ? <span className="text-small text-bgw-muted">Unsaved changes</span> : null}
            {error ? (
              <ErrorNote error={error} title="Could not save branding" className="w-full" />
            ) : null}
          </div>
        </section>

        <section className="rounded-2xl border border-bgw-border bg-bgw-surface p-5 lg:col-span-5">
          <div className="flex items-start justify-between gap-2">
            <div>
              <h2 className="flex items-center gap-1.5 text-body font-bold text-bgw-ink">
                <Palette size={14} weight="bold" className="text-bgw-primary" />
                Brand preview
              </h2>
              <p className="mt-0.5 text-caption text-bgw-muted">Updates as you type.</p>
            </div>
            <span className="rounded-full bg-bgw-sage-soft px-2 py-0.5 text-caption font-medium text-bgw-sage">
              live
            </span>
          </div>

          <div className="mt-4 overflow-hidden rounded-xl border border-bgw-border bg-bgw-surface">
            <div className="flex items-center gap-2.5 border-b border-bgw-border bg-bgw-elevated px-3 py-2.5">
              {previewLogo ? (
                <img
                  src={previewLogo}
                  alt=""
                  className="h-5 max-w-[110px] object-contain"
                />
              ) : (
                <BrandMark decorative className="h-5 w-5 text-bgw-ink" />
              )}
              <span className="min-w-0 truncate text-caption font-semibold text-bgw-ink">
                {previewName}
              </span>
              <span className="ml-auto shrink-0 rounded bg-bgw-sage-soft px-1.5 py-0.5 font-mono text-caption font-semibold text-bgw-sage">
                v{system.data?.version ?? "—"}
              </span>
            </div>

            <div className="flex flex-col gap-1.5 px-3 py-3">
              <div className="flex items-center gap-2 rounded-lg px-2 py-1.5 text-caption text-bgw-muted">
                <span className="flex h-5 w-5 items-center justify-center rounded-md bg-bgw-subtle text-caption font-bold text-bgw-primary">
                  {monogram}
                </span>
                <span className="truncate">Models</span>
                <span className="ml-auto h-1.5 w-1.5 shrink-0 rounded-full bg-bgw-sage" />
              </div>
              <div
                className="flex items-center justify-between gap-2 rounded-lg px-2 py-1.5 text-caption font-semibold"
                style={{ backgroundColor: pickerHex, color: previewInkHex }}
              >
                <span>Add provider</span>
                <span className="font-mono text-caption opacity-80">⌘K</span>
              </div>
            </div>

            <div className="border-t border-bgw-border px-3 py-2">
              <p className="truncate text-caption text-bgw-muted">
                {previewFooter || "No footer note"}
              </p>
            </div>
          </div>

          <div className="mt-3 flex flex-wrap items-center gap-2 text-caption">
            <span
              className="inline-flex h-6 items-center rounded-full px-2.5 font-semibold"
              style={{ backgroundColor: pickerHex, color: previewInkHex }}
            >
              Accent
            </span>
            {contrastWhite !== null && contrastInk !== null ? (
              <>
                <span className="font-mono text-bgw-muted tnum">
                  vs white: {contrastWhite.toFixed(2)}:1
                </span>
                <span className="text-bgw-muted">·</span>
                <span className="font-mono text-bgw-muted tnum">
                  vs ink: {contrastInk.toFixed(2)}:1
                </span>
                <Badge tone={lowContrast ? "warn" : "pos"}>
                  <span className="tnum">
                    {lowContrast ? "Low contrast (< 4.5:1)" : "AA pass"}
                  </span>
                </Badge>
              </>
            ) : null}
          </div>

          {lowContrast && activeContrast !== null ? (
            <p role="status" className="mt-2 text-caption text-[var(--color-warn-ink)] tnum">
              WCAG AA warning: contrast is {activeContrast.toFixed(2)}:1 against{" "}
              {isDarkTheme ? "dark ink" : "white"} ({previewInkHex}) — aim for at least 4.5:1 so
              primary buttons and badges stay legible.
            </p>
          ) : null}

          <p className="mt-3 border-t border-bgw-border pt-3 text-caption leading-snug text-bgw-muted">
            Branding never changes routing, pricing or keys — it is cosmetic only.
          </p>
        </section>
      </div>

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
