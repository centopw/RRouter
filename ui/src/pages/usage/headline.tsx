import type { AccountSubscription, Connection } from "../../lib/api";
import { connectionLabel, providerLabel } from "../../lib/connection-label";
import type { Pace } from "./pace";
import { shortDate } from "./quota";

const DAY_MS = 86_400_000;

function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

export function hitWhen(pace: Pace, now: number): string {
  if (pace.limitHitAt === null) return "";
  const at =
    pace.limitHitAt - now < DAY_MS ? `at ${clock(pace.limitHitAt)}` : shortDate(pace.limitHitAt);
  return pace.approximate ? `~${at}` : at;
}

export function paceSentence(pace: Pace, now: number): string | null {
  switch (pace.state) {
    case "exhausted":
      return "Limit reached";
    case "on_pace_to_hit":
      return `On pace to hit the limit ${hitWhen(pace, now)}`;
    case "ok":
      return pace.projectedAtReset === null
        ? null
        : `On pace for ${pace.approximate ? "~" : ""}${Math.round(pace.projectedAtReset)}% by reset`;
    case "unknown":
      return null;
  }
}

export function accountName(account: AccountSubscription, connections?: Connection[]): string {
  const connection = connections?.find((row) => row.id === account.connection_id);
  if (connection) return connectionLabel(connection, providerLabel(account.provider));
  return account.name ?? providerLabel(account.provider);
}

