import { Link } from "react-router-dom";
import { Card, CopyChip } from "./ui";

export function ConnectionCard({ showQuickStartLink = true }: { showQuickStartLink?: boolean }) {
  const origin = window.location.origin;
  const openai = `${origin}/v1`;
  return (
    <Card className="mb-4 overflow-hidden rounded-2xl">
      <div className="flex flex-wrap items-start justify-between gap-3 border-b border-bgw-border px-5 py-4">
        <div className="min-w-0">
          <h2 className="text-sm font-bold text-bgw-ink">Connection details</h2>
          <p className="mt-1 text-xs text-bgw-muted">
            OpenAI-compatible clients use <code className="font-mono text-bgw-ink">/v1</code>;
            Anthropic clients use the origin and append{" "}
            <code className="font-mono text-bgw-ink">/v1/messages</code>.
          </p>
        </div>
        {showQuickStartLink ? (
          <Link
            to="/quickstart"
            className="shrink-0 text-xs font-semibold text-bgw-primary hover:underline"
          >
            Quick start →
          </Link>
        ) : null}
      </div>
      <div className="grid gap-px bg-bgw-border sm:grid-cols-2">
        <div className="bg-bgw-surface px-5 py-3">
          <div className="text-[10px] font-semibold uppercase tracking-wide text-bgw-muted">
            OpenAI base URL
          </div>
          <CopyChip value={openai} label="OpenAI base URL" className="mt-1.5 w-full" />
        </div>
        <div className="bg-bgw-surface px-5 py-3">
          <div className="text-[10px] font-semibold uppercase tracking-wide text-bgw-muted">
            Anthropic base URL
          </div>
          <CopyChip value={origin} label="Anthropic base URL" className="mt-1.5 w-full" />
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-1 border-t border-bgw-border bg-bgw-elevated px-5 py-2.5 text-[11px] text-bgw-muted">
        <span>
          auth: <code className="font-mono text-bgw-ink">Authorization: Bearer &lt;key&gt;</code> or{" "}
          <code className="font-mono text-bgw-ink">x-api-key</code>
        </span>
        <span className="ml-auto">keys are shown once when created</span>
      </div>
    </Card>
  );
}
