import { useMemo, useState } from "react";
import { SettingRow } from "../../components/molecules/SettingRow";
import { Tile } from "../../components/molecules/Tile";
import {
  Badge,
  Button,
  ConfirmDialog,
  CopyIconButton,
  Dot,
  ErrorNote,
  Field,
  Input,
  Modal,
  Select,
  Toggle,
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
} from "./hooks";

function RelayRow({ member, checking, onCheck, onRemove, isAdmin, trustPending, onTrust }: {
  member: EgressMember;
  checking: boolean;
  onCheck: () => void;
  onRemove: () => void;
  isAdmin: boolean;
  trustPending: boolean;
  onTrust: (trusted: boolean) => void;
}) {
  const status = egressStatus(member);
  const { health } = member;
  const facts: Array<[string, string]> = [
    ["Region", member.region_hint ?? "Any"],
    ["Address seen by providers", health.egress_ip ? [health.egress_ip, health.colo].filter(Boolean).join(", ") : "Not known yet"],
    ["Providers", member.platforms.length > 0 ? member.platforms.join(", ") : "Every free provider"],
    ["Calls", `${member.ok_count} worked, ${member.fail_count} failed`],
    ["Requests a second", egressUsage(member.rps_now, member.max_rps).text],
    ["Requests a day", egressUsage(member.rpd_used, member.max_rpd).text],
  ];
  return (
    <li>
      <div className="flex flex-wrap items-center gap-x-4 gap-y-3">
        <div className="min-w-0 flex-1 basis-[200px]">
          <p className="flex min-w-0 flex-wrap items-center gap-2 text-body font-medium">
            <span className="truncate">{member.id}</span>
            <Badge size="sm">{member.kind}</Badge>
            {member.deploy_provider ? <Badge size="sm" title="Deployed and refreshed by RRouter">{member.deploy_provider}</Badge> : null}
          </p>
          <p className="flex min-w-0 items-center gap-1 text-small text-muted">
            <span className="truncate font-mono" title={member.base_url}>{member.base_url.replace(/^https?:\/\//, "")}</span>
            <CopyIconButton value={member.base_url} label={`Copy ${member.id} URL`} className="shrink-0" />
          </p>
        </div>
        <p className="flex items-center gap-2 text-small tnum" title={health.checked_at ? when(health.checked_at) : undefined}>
          <Dot tone={status.tone} className="shrink-0" />
          <span className="font-medium first-letter:uppercase">{status.label}</span>
          <span className="text-muted">
            {[health.ok && health.latency_ms !== null ? ms(health.latency_ms) : null, health.checked_at ? ago(health.checked_at) : null].filter(Boolean).join(", ")}
          </span>
        </p>
        <div className="flex gap-2">
          <Button variant="secondary" loading={checking} onClick={onCheck} ariaLabel={`Check ${member.id}`} pendingLabel="Checking…">
            Check
          </Button>
          <Button variant="danger" onClick={onRemove} ariaLabel={`Remove ${member.id}`}>
            Remove
          </Button>
        </div>
      </div>
      {status.detail ? <p className="mt-2 text-small text-muted">{status.detail}</p> : null}
      <dl className="mt-3 grid grid-cols-2 gap-x-6 gap-y-3 text-small md:grid-cols-3 xl:grid-cols-6">
        {facts.map(([term, value]) => (
          <div key={term} className="min-w-0">
            <dt className="text-muted">{term}</dt>
            <dd className="truncate tnum" title={value}>{value}</dd>
          </div>
        ))}
      </dl>
      {isAdmin ? (
        <div className="mt-3">
          <SettingRow
            label="Let it carry my free account keys"
            detail={health.keys ? "Only turn this on for a relay you run." : "This relay does not say that it can forward keys."}
          >
            <Toggle label={`Trust ${member.id} with free account credentials`} checked={member.trusted} disabled={trustPending} onChange={onTrust} />
          </SettingRow>
        </div>
      ) : null}
    </li>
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
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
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
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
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
      <Tile title="Relays">
        <div className="flex flex-wrap items-end justify-between gap-4">
          <p className="min-w-0 max-w-[60ch] flex-1 basis-[280px] text-body text-muted text-pretty">
            {unavailable
              ? "This gateway build has no relays."
              : members.length === 0
                ? "Free calls leave from this gateway's own address. A relay you run sends them from another one. Paid requests never use a relay."
                : summary.sentence}
            {summary.duplicates > 0 ? ` ${summary.duplicates} share an address with another relay.` : ""}
            {summary.quarantined > 0 ? ` ${summary.quarantined} paused after failures.` : ""}
          </p>
          {!unavailable ? (
            <div className="flex flex-wrap gap-2">
              {members.length > 0 ? (
                <Button variant="secondary" loading={refreshingAll} pendingLabel="Checking…" onClick={() => health.mutate(undefined)}>
                  Check all
                </Button>
              ) : null}
              <Button variant="secondary" onClick={() => setConnectOpen(true)}>Connect relay</Button>
              <Button variant="secondary" onClick={() => setDeployOpen(true)}>Deploy relay</Button>
            </div>
          ) : null}
        </div>
        {pool.isError && !unavailable ? (
          <ErrorNote className="mt-4" error={pool.error} title="Could not load the relays" onRetry={() => void pool.refetch()} />
        ) : null}
        {health.error ? <ErrorNote className="mt-4" error={health.error} title="The check failed" /> : null}
        {trust.error ? <ErrorNote className="mt-4" error={trust.error} title="Could not change what the relay may carry" /> : null}
        {members.length > 0 ? (
          <ul className="mt-6 grid grid-cols-1 gap-8">
            {members.map((member) => (
              <RelayRow
                key={member.id}
                member={member}
                checking={health.isChecking(member.id)}
                onCheck={() => health.mutate(member.id)}
                onRemove={() => setRemoving(member)}
                isAdmin={isAdmin}
                trustPending={trust.isPending}
                onTrust={(trusted) => trust.mutate({ id: member.id, trusted })}
              />
            ))}
          </ul>
        ) : null}
        {!unavailable ? (
          <p className="mt-4 text-small text-muted text-pretty">
            Follow each platform's own terms. Its limits apply per account, for example 100,000 requests a day on
            Cloudflare's free plan and non-commercial use only on Vercel Hobby.
          </p>
        ) : null}
      </Tile>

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
