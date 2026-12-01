import { useMemo, useState } from "react";
import { ArrowsClockwise } from "@phosphor-icons/react";
import {
  Badge,
  Button,
  Card,
  ConfirmDialog,
  CopyIconButton,
  Dot,
  ErrorNote,
  Field,
  Heading,
  Input,
  Meter,
  Modal,
  Select,
  Toggle,
  cx,
} from "../../components/ui";
import { ago, ms, when } from "../../lib/format";
import { useIsAdmin } from "../../lib/queries";
import {
  EGRESS_DEPLOY_PLATFORMS,
  deployPlatform,
  EGRESS_KINDS,
  EMPTY_CONNECT_DRAFT,
  EMPTY_DEPLOY_DRAFT,
  checkConnectDraft,
  checkDeployDraft,
  egressStatus,
  egressUnavailable,
  egressUsage,
  summarizeEgressPool,
  useCheckEgressHealth,
  useConnectEgress,
  useDeployEgress,
  useEgressPool,
  useRemoveEgress,
  useSetEgressTrust,
  type ConnectDraft,
  type DeployDraft,
  type EgressDeployPlatform,
  type EgressKind,
  type EgressMember,
  type EgressStatus,
} from "./hooks";

const STATUS_INK: Record<EgressStatus["tone"], string> = {
  pos: "text-[var(--color-pos-ink)]",
  warn: "text-[var(--color-warn-ink)]",
  neg: "text-[var(--color-neg-ink)]",
  muted: "text-muted",
};

function StatusCell({ member }: { member: EgressMember }) {
  const status = egressStatus(member);
  const { health } = member;
  return (
    <div className="min-w-0">
      <div className="flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-small tnum">
        <Dot tone={status.tone} className="shrink-0" />
        <span className={cx("font-medium", STATUS_INK[status.tone])}>{status.label}</span>
        <Badge size="sm" tone={health.keys ? "pos" : "warn"} title="Key forwarding capability reported by relay health">
          {health.keys ? "keys" : "no keys"}
        </Badge>
        {health.ok && health.latency_ms !== null ? (
          <>
            <span aria-hidden className="text-faint">
              ·
            </span>
            <span className="text-muted">{ms(health.latency_ms)}</span>
          </>
        ) : null}
        {health.checked_at !== null && health.checked_at > 0 ? (
          <>
            <span aria-hidden className="text-faint">
              ·
            </span>
            <span className="text-caption text-faint" title={when(health.checked_at)}>
              {ago(health.checked_at)}
            </span>
          </>
        ) : null}
      </div>
      {status.detail ? (
        <p className="mt-1 break-words text-caption leading-relaxed text-muted">{status.detail}</p>
      ) : null}
      <p className="mt-0.5 text-caption text-faint tnum">
        {member.ok_count} ok · {member.fail_count} failed
      </p>
    </div>
  );
}

function UsageLine({ label, used, max }: { label: string; used: number | null; max: number | null }) {
  const usage = egressUsage(used, max);
  return (
    <div className="flex items-center gap-2 text-caption">
      <span className="w-8 shrink-0 text-faint">{label}</span>
      {usage.percent !== null ? (
        <Meter percent={usage.percent} label={`${label} ${usage.text}`} className="w-16" />
      ) : null}
      <span className="tnum text-muted">{usage.text}</span>
    </div>
  );
}

function MemberIdentity({ member }: { member: EgressMember }) {
  return (
    <div className="min-w-0">
      <div className="flex min-w-0 items-center gap-1.5">
        <span className="truncate font-mono text-small font-medium text-fg">{member.id}</span>
        <Badge size="sm">{member.kind}</Badge>
        {member.trusted ? <Badge size="sm" tone="info">trusted</Badge> : null}
        {member.deploy_provider ? (
          <Badge size="sm" tone="info" title="Deployed and refreshed by RRouter">
            {member.deploy_provider}
          </Badge>
        ) : null}
      </div>
      <div className="mt-0.5 flex min-w-0 items-center gap-1">
        <span className="truncate font-mono text-caption text-faint" title={member.base_url}>
          {member.base_url.replace(/^https?:\/\//, "")}
        </span>
        <CopyIconButton value={member.base_url} label={`Copy ${member.id} URL`} className="shrink-0" />
      </div>
    </div>
  );
}

function RegionCell({ member }: { member: EgressMember }) {
  const { health } = member;
  return (
    <div className="min-w-0 text-small">
      <p className="text-fg">{member.region_hint ?? <span className="text-faint">any</span>}</p>
      {health.egress_ip ? (
        <p className="mt-0.5 truncate font-mono text-caption text-faint" title={health.egress_ip}>
          {health.egress_ip}
          {health.colo ? ` · ${health.colo}` : ""}
        </p>
      ) : null}
    </div>
  );
}

function PlatformList({ platforms }: { platforms: string[] }) {
  if (platforms.length === 0) return <span className="text-caption text-faint">every free route</span>;
  return (
    <div className="flex flex-wrap gap-1">
      {platforms.map((platform) => (
        <span key={platform} className="font-mono text-caption text-muted">
          {platform}
        </span>
      ))}
    </div>
  );
}

function ConnectModal({
  open,
  existing,
  onClose,
}: {
  open: boolean;
  existing: EgressMember[];
  onClose: () => void;
}) {
  const connect = useConnectEgress();
  const [draft, setDraft] = useState<ConnectDraft>(EMPTY_CONNECT_DRAFT);
  const [submitted, setSubmitted] = useState(false);
  const check = useMemo(() => checkConnectDraft(draft, existing), [draft, existing]);
  const dirty = JSON.stringify(draft) !== JSON.stringify(EMPTY_CONNECT_DRAFT);
  const set = <K extends keyof ConnectDraft>(key: K, value: ConnectDraft[K]) =>
    setDraft((prev) => ({ ...prev, [key]: value }));

  const close = () => {
    if (connect.isPending) return;
    connect.reset();
    setDraft(EMPTY_CONNECT_DRAFT);
    setSubmitted(false);
    onClose();
  };

  const submit = () => {
    setSubmitted(true);
    if (!check.input) return;
    connect.mutate(check.input, { onSuccess: () => {
      setDraft(EMPTY_CONNECT_DRAFT);
      setSubmitted(false);
      onClose();
    } });
  };

  const problem = (key: keyof ConnectDraft) => (submitted ? check.problems[key] : undefined);

  return (
    <Modal
      title="Connect a relay"
      description="Add a relay you already run. RRouter reads its /health, records the egress IP it reports, and flags it when that IP matches an existing member."
      variant="dialog"
      open={open}
      onClose={close}
      dirty={dirty}
      footer={({ requestClose }) => (
        <>
          <Button onClick={requestClose} disabled={connect.isPending}>
            Cancel
          </Button>
          <Button
            variant="primary"
            onClick={submit}
            loading={connect.isPending}
            pendingLabel="Connecting…"
          >
            Connect
          </Button>
        </>
      )}
    >
      <div className="flex flex-col gap-4">
        <Field label="Relay URL" required error={problem("base_url")} hint="OpenAI-compatible base; /v1 is added if missing.">
          <Input
            value={draft.base_url}
            onChange={(value) => set("base_url", value)}
            type="url"
            mono
            placeholder="https://relay.example.workers.dev/v1"
          />
        </Field>
        <Field label="Kind">
          <Select
            value={draft.kind}
            onChange={(value) => set("kind", value as EgressKind)}
            ariaLabel="Relay kind"
          >
            {EGRESS_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {kind}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="Relay key" optional hint="The relay's PROXY_KEY. Stored locally, never shown again.">
          <Input
            value={draft.secret}
            onChange={(value) => set("secret", value)}
            type="password"
            autoComplete="off"
          />
        </Field>
        <Field label="Upstreams it can reach" optional hint="Comma-separated, e.g. kilo, ovh. Empty means every free route.">
          <Input value={draft.platforms} onChange={(value) => set("platforms", value)} mono placeholder="kilo, ovh" />
        </Field>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Id" optional error={problem("id")}>
            <Input value={draft.id} onChange={(value) => set("id", value)} mono placeholder="cf-edge-a" />
          </Field>
          <Field label="Region hint" optional>
            <Input value={draft.region_hint} onChange={(value) => set("region_hint", value)} mono placeholder="sin" />
          </Field>
        </div>
        {connect.error ? <ErrorNote error={connect.error} title="Could not connect the relay" /> : null}
      </div>
    </Modal>
  );
}

function DeployModal({ open, onClose }: { open: boolean; onClose: () => void }) {
  const deploy = useDeployEgress();
  const [draft, setDraft] = useState<DeployDraft>(EMPTY_DEPLOY_DRAFT);
  const [submitted, setSubmitted] = useState(false);
  const check = useMemo(() => checkDeployDraft(draft), [draft]);
  const platform = deployPlatform(draft.provider);
  const dirty = draft.token !== "" || draft.project !== "" || draft.platforms !== "" || draft.region_hint !== "";
  const set = <K extends keyof DeployDraft>(key: K, value: DeployDraft[K]) =>
    setDraft((prev) => ({ ...prev, [key]: value }));

  const close = () => {
    if (deploy.isPending) return;
    deploy.reset();
    setDraft(EMPTY_DEPLOY_DRAFT);
    setSubmitted(false);
    onClose();
  };

  const submit = () => {
    setSubmitted(true);
    if (!check.input) return;
    deploy.mutate(check.input, { onSuccess: () => {
      setDraft(EMPTY_DEPLOY_DRAFT);
      setSubmitted(false);
      onClose();
    } });
  };

  const problem = (key: keyof DeployDraft) => (submitted ? check.problems[key] : undefined);

  return (
    <Modal
      title="Deploy a relay"
      description="RRouter pushes its bundled relay worker to your account, checks /health, and adds it to the pool. A token without the needed scope fails loudly here."
      variant="dialog"
      open={open}
      onClose={close}
      dirty={dirty}
      footer={({ requestClose }) => (
        <>
          <Button onClick={requestClose} disabled={deploy.isPending}>
            Cancel
          </Button>
          <Button variant="primary" onClick={submit} loading={deploy.isPending} pendingLabel="Deploying…">
            Deploy to {platform.label}
          </Button>
        </>
      )}
    >
      <div className="flex flex-col gap-4">
        <Field label="Platform">
          <Select
            value={draft.provider}
            onChange={(value) => set("provider", value as EgressDeployPlatform)}
            ariaLabel="Deploy platform"
          >
            {EGRESS_DEPLOY_PLATFORMS.map((entry) => (
              <option key={entry.id} value={entry.id}>
                {entry.label}
              </option>
            ))}
          </Select>
        </Field>
        <Field label="Platform token" required error={problem("token")} hint={platform.tokenHint}>
          <Input
            value={draft.token}
            onChange={(value) => set("token", value)}
            type="password"
            autoComplete="off"
            placeholder={platform.tokenPlaceholder}
          />
        </Field>
        <div className="grid gap-4 sm:grid-cols-2">
          <Field label="Project name" optional error={problem("project")}>
            <Input value={draft.project} onChange={(value) => set("project", value)} mono placeholder="rrouter-edge" />
          </Field>
          <Field label="Region hint" optional>
            <Input value={draft.region_hint} onChange={(value) => set("region_hint", value)} mono placeholder="iad" />
          </Field>
        </div>
        <Field label="Upstreams it can reach" optional hint="Comma-separated. Empty means every free route.">
          <Input value={draft.platforms} onChange={(value) => set("platforms", value)} mono placeholder="kilo, ovh" />
        </Field>
        <p className="text-caption leading-relaxed text-faint">
          Two relays in the same platform account usually share one egress IP, so a second deploy to
          the same account rarely adds capacity. Use a different account or region instead.
        </p>
        {deploy.error ? <ErrorNote error={deploy.error} title="Deploy failed" /> : null}
      </div>
    </Modal>
  );
}

function RowActions({
  member,
  checking,
  onCheck,
  onRemove,
  isAdmin,
  trustPending,
  onTrust,
}: {
  member: EgressMember;
  checking: boolean;
  onCheck: () => void;
  onRemove: () => void;
  isAdmin: boolean;
  trustPending: boolean;
  onTrust: (trusted: boolean) => void;
}) {
  return (
    <div className="flex items-center justify-end gap-1">
      {isAdmin ? (
        <label className="mr-3 flex items-center gap-2 text-caption text-muted" title="Trusted HTTPS relays that support keys may receive free account credentials">
          Trust
          <Toggle size="sm" label={`Trust ${member.id} with free account credentials`} checked={member.trusted} disabled={trustPending} onChange={onTrust} />
        </label>
      ) : null}
      <Button
        variant="quiet"
        size="sm"
        loading={checking}
        disabled={checking}
        onClick={onCheck}
        ariaLabel={`Check ${member.id}`}
        pendingLabel="Checking…"
      >
        Check
      </Button>
      <Button variant="quiet" size="sm" onClick={onRemove} ariaLabel={`Remove ${member.id}`}>
        Remove
      </Button>
    </div>
  );
}

/**
 * Egress pool: relays free-mode calls are routed through so per-IP free-tier quotas stack.
 * Lists members with health, reported egress IP and learned limits; connect an existing
 * relay, deploy the bundled one to Cloudflare/Vercel/Netlify, re-check, and remove.
 */
export function EgressSection() {
  const pool = useEgressPool();
  const health = useCheckEgressHealth();
  const remove = useRemoveEgress();
  const trust = useSetEgressTrust();
  const isAdmin = useIsAdmin();
  const [connectOpen, setConnectOpen] = useState(false);
  const [deployOpen, setDeployOpen] = useState(false);
  const [removing, setRemoving] = useState<EgressMember | null>(null);

  const members = useMemo(() => pool.data?.members ?? [], [pool.data]);
  const summary = useMemo(() => summarizeEgressPool(members), [members]);
  const unavailable = pool.isError && egressUnavailable(pool.error);
  const refreshingAll = health.isChecking();

  const closeRemove = () => {
    if (remove.isPending) return;
    remove.reset();
    setRemoving(null);
  };

  return (
    <>
      <Card>
        <div className="flex flex-col gap-3 px-5 pt-4 pb-3 sm:flex-row sm:items-center sm:justify-between">
          <div className="min-w-0">
            <Heading level={3}>Egress pool</Heading>
            <p className="mt-0.5 text-caption text-faint tnum">
              {unavailable
                ? "Not available on this gateway build."
                : pool.data
                  ? summary.sentence
                  : "Free-tier limits apply per egress IP; each relay in a new account or region adds a bucket."}
              {summary.duplicates > 0 ? ` · ${summary.duplicates} duplicate bucket${summary.duplicates === 1 ? "" : "s"}` : ""}
              {summary.quarantined > 0 ? ` · ${summary.quarantined} quarantined` : ""}
            </p>
          </div>
          {!unavailable ? (
            <div className="flex shrink-0 flex-wrap items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                loading={refreshingAll}
                disabled={refreshingAll || members.length === 0}
                onClick={() => health.mutate(undefined)}
              >
                {!refreshingAll ? <ArrowsClockwise size={14} aria-hidden /> : null}
                {refreshingAll ? "Checking…" : "Refresh"}
              </Button>
              <Button variant="secondary" size="sm" onClick={() => setConnectOpen(true)}>
                Connect relay
              </Button>
              <Button variant="primary" size="sm" onClick={() => setDeployOpen(true)}>
                Deploy relay
              </Button>
            </div>
          ) : null}
        </div>

        {pool.isError && !unavailable ? (
          <div className="px-5 pb-4">
            <ErrorNote error={pool.error} title="Could not load the egress pool" onRetry={() => void pool.refetch()} />
          </div>
        ) : null}
        {health.error ? (
          <div className="px-5 pb-4">
            <ErrorNote error={health.error} title="Health check failed" />
          </div>
        ) : null}
        {trust.error ? (
          <div className="px-5 pb-4">
            <ErrorNote error={trust.error} title="Could not update relay trust" />
          </div>
        ) : null}

        {unavailable ? null : pool.isLoading ? (
          <div className="border-t border-rule px-5 py-6 text-small text-muted">Loading the egress pool…</div>
        ) : members.length === 0 && pool.data ? (
          <div className="border-t border-rule px-5 py-6">
            <p className="text-small text-muted">
              No relays yet. Free-mode calls leave from this gateway's own IP, so every free route
              shares one quota bucket. Connect a relay you run, or deploy one to a free Cloudflare,
              Vercel or Netlify account.
            </p>
          </div>
        ) : members.length > 0 ? (
          <>
            {/* Desktop table */}
            <div className="hidden overflow-x-auto border-t border-rule md:block">
              <table className="w-full border-collapse text-left">
                <thead>
                  <tr className="border-b border-rule bg-surface-2 text-caption font-medium text-muted">
                    <th scope="col" className="py-2.5 pl-5 pr-3">
                      Relay
                    </th>
                    <th scope="col" className="w-36 py-2.5 px-3">
                      Region · IP
                    </th>
                    <th scope="col" className="w-32 py-2.5 px-3">
                      Upstreams
                    </th>
                    <th scope="col" className="py-2.5 px-3">
                      Health
                    </th>
                    <th scope="col" className="w-48 py-2.5 px-3">
                      Limit · usage
                    </th>
                    <th scope="col" className="w-36 py-2.5 pl-3 pr-5 text-right">
                      <span className="sr-only">Actions</span>
                    </th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-rule">
                  {members.map((member) => (
                    <tr key={member.id} className="align-top transition-colors hover:bg-[var(--color-row-hover)]">
                      <td className="max-w-[20rem] py-3 pl-5 pr-3">
                        <MemberIdentity member={member} />
                      </td>
                      <td className="py-3 px-3">
                        <RegionCell member={member} />
                      </td>
                      <td className="py-3 px-3">
                        <PlatformList platforms={member.platforms} />
                      </td>
                      <td className="py-3 px-3">
                        <StatusCell member={member} />
                      </td>
                      <td className="py-3 px-3">
                        <div className="flex flex-col gap-1">
                          <UsageLine label="rps" used={member.rps_now} max={member.max_rps} />
                          <UsageLine label="rpd" used={member.rpd_used} max={member.max_rpd} />
                        </div>
                      </td>
                      <td className="py-3 pl-3 pr-5">
                        <RowActions
                          member={member}
                          checking={health.isChecking(member.id)}
                          onCheck={() => health.mutate(member.id)}
                          onRemove={() => setRemoving(member)}
                          isAdmin={isAdmin}
                          trustPending={trust.isPending}
                          onTrust={(trusted) => trust.mutate({ id: member.id, trusted })}
                        />
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            {/* Mobile card list */}
            <ul className="divide-y divide-rule border-t border-rule md:hidden">
              {members.map((member) => (
                <li key={member.id} className="flex flex-col gap-2.5 px-4 py-3.5">
                  <MemberIdentity member={member} />
                  <div className="grid grid-cols-2 gap-3">
                    <RegionCell member={member} />
                    <PlatformList platforms={member.platforms} />
                  </div>
                  <StatusCell member={member} />
                  <div className="flex flex-col gap-1">
                    <UsageLine label="rps" used={member.rps_now} max={member.max_rps} />
                    <UsageLine label="rpd" used={member.rpd_used} max={member.max_rpd} />
                  </div>
                  <RowActions
                    member={member}
                    checking={health.isChecking(member.id)}
                    onCheck={() => health.mutate(member.id)}
                    onRemove={() => setRemoving(member)}
                    isAdmin={isAdmin}
                    trustPending={trust.isPending}
                    onTrust={(trusted) => trust.mutate({ id: member.id, trusted })}
                  />
                </li>
              ))}
            </ul>
          </>
        ) : null}

        {!unavailable ? (
          <p className="border-t border-rule px-5 py-2.5 text-caption leading-relaxed text-faint">
            Relays carry free-mode traffic only, never paid routes. Keep to free tiers as each
            platform offers them; platform limits (Cloudflare 100k requests/day, Vercel Hobby
            non-commercial, Netlify credits) apply per account.
          </p>
        ) : null}
      </Card>

      <ConnectModal open={connectOpen} existing={members} onClose={() => setConnectOpen(false)} />
      <DeployModal open={deployOpen} onClose={() => setDeployOpen(false)} />

      <ConfirmDialog
        open={removing !== null}
        title="Remove relay"
        message={
          removing ? (
            <p>
              Stops routing free-mode calls through <span className="font-mono">{removing.id}</span>.
              {removing.deploy_provider
                ? ` The deployed ${removing.deploy_provider} project is not deleted.`
                : " The relay itself keeps running."}
            </p>
          ) : null
        }
        confirmLabel="Remove"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (removing) remove.mutate(removing.id, { onSuccess: () => setRemoving(null) });
        }}
        onClose={closeRemove}
      />
    </>
  );
}
