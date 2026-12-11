export type TextVariant =
  | "hero"
  | "kpi"
  | "display"
  | "title"
  | "subtitle"
  | "heading"
  | "lead"
  | "body"
  | "small"
  | "caption";

export const TYPE: Record<TextVariant, string> = {
  hero: "text-hero font-display",
  kpi: "text-kpi font-display num",
  display: "text-display font-display",
  title: "text-title font-display",
  subtitle: "text-subtitle font-display",
  heading: "text-heading font-display",
  lead: "text-lead",
  body: "text-body",
  small: "text-small",
  caption: "text-caption",
};

export type Tone = "default" | "muted" | "faint" | "accent" | "neg" | "pos" | "warn" | "inherit";

export const TONE: Record<Tone, string> = {
  default: "text-fg",
  muted: "text-muted",
  faint: "text-faint",
  accent: "text-[var(--color-accent-text)]",
  neg: "text-neg",
  pos: "text-pos",
  warn: "text-warn",
  inherit: "",
};
