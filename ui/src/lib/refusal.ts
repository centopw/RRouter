export type RefusalTone = "neg" | "warn" | "info";

export type RefusalView = {
  token: string;
  label: string;
  title: string;
  tone: RefusalTone;
  description: string;
  fix: string;
  before: string;
  severity: number;
};

const KNOWN: ReadonlyArray<Omit<RefusalView, "severity">> = [
  {
    token: "account_suspended",
    label: "suspended",
    title: "Suspended by the provider",
    tone: "neg",
    description:
      "The provider removed this account — Google answers a terminated account with “violation of " +
      "Terms of Service”. It left rotation because the account itself was refused, not because " +
      "anyone switched it off.",
    fix:
      "Appeal the suspension with the provider. If the account is gone for good, remove it here " +
      "and revoke RRouter's OAuth grant so the dead credential stops refreshing.",
    before: "the provider restores the account",
  },
  {
    token: "account_not_entitled",
    label: "not entitled",
    title: "Credential not entitled",
    tone: "warn",
    description:
      "This credential is barred for the client shape RRouter presents — the Claude subscription " +
      "gate refused it, or the account is drawing from third-party extra usage. Re-enabling " +
      "presents the same shape and gets refused again.",
    fix:
      "Attach a credential that is entitled for this provider, or move the account off " +
      "third-party extra usage.",
    before: "the credential is entitled for this client shape",
  },
  {
    token: "client_version_rejected",
    label: "client outdated",
    title: "Client version rejected",
    tone: "info",
    description:
      "The provider refused the client version this build declares: it is below the provider's " +
      "floor. The account itself is fine — nothing on it needs fixing.",
    fix: "Upgrade RRouter. This one is our defect, not the account's.",
    before: "RRouter is upgraded",
  },
];

const UNKNOWN_TITLE = "Refused by the provider";
const UNKNOWN_LABEL = "refused";

const BY_TOKEN = new Map(
  KNOWN.map((refusal, severity): [string, RefusalView] => [refusal.token, { ...refusal, severity }]),
);

export function refusalView(token?: string | null): RefusalView | null {
  const value = token?.trim() ?? "";
  if (value === "") return null;
  const known = BY_TOKEN.get(value);
  if (known) return known;
  return {
    token: value,
    label: UNKNOWN_LABEL,
    title: UNKNOWN_TITLE,
    tone: "neg",
    severity: KNOWN.length,
    description:
      `The gateway recorded the refusal “${value}”, which this build does not name. The account ` +
      "left rotation for a provider-side reason, not an operator one.",
    fix: "Check the gateway logs for the upstream error before re-enabling.",
    before: "the cause is cleared",
  };
}

export function reenableConsequence(view: RefusalView | null): string | null {
  if (view === null) return null;
  return `Only re-enable after ${view.before} — a refused account stays refused.`;
}
