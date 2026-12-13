import { useEffect, useState } from "react";
import { cx } from "../lib/cx";

export function LiveStamp({
  at,
  waiting = false,
  error = false,
  errorLabel = "Live updates unavailable",
}: {
  at: number;
  waiting?: boolean;
  error?: boolean;
  errorLabel?: string;
}) {
  const [, setTick] = useState(0);
  useEffect(() => {
    if (error) return;
    const id = window.setInterval(() => setTick((n) => n + 1), 1000);
    return () => window.clearInterval(id);
  }, [error]);

  if (error) {
    return (
      <span role="status" className="inline-flex items-center gap-2 text-small text-warn">
        <span aria-hidden className="h-2 w-2 rounded-full bg-[var(--color-warn)]" />
        <span>{errorLabel}</span>
      </span>
    );
  }

  const secs = at > 0 ? Math.max(0, Math.floor((Date.now() - at) / 1000)) : 0;
  const text = waiting
    ? "Waiting for the first request"
    : at === 0
      ? "Live · connecting"
      : secs < 5
        ? "Live · updated just now"
        : `Live · updated ${secs}s ago`;

  return (
    <span className="inline-flex items-center gap-2 text-small text-muted tnum">
      <span
        aria-hidden
        className={cx(
          "h-2 w-2 rounded-full",
          waiting || at === 0 ? "bg-faint" : "bg-[var(--color-pos)] pulse",
        )}
      />
      <span>{text}</span>
    </span>
  );
}
