import { QueryContent } from "../components/query-content";
import { useEffect, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import {
  Badge,
  Button,
  ConfirmDialog,
  Dot,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  Select,
  Textarea,
  cx,
} from "../components/ui";
import { Plus } from "@phosphor-icons/react";
import { TeamArt } from "../components/hero-art";
import { HERO_PRIMARY, HeroTile, Tile, TileGrid } from "../components/molecules/Tile";
import { ProviderLogo } from "../components/provider-icon";
import { DataTable, type Column } from "../components/table";
import { compact, parseUsd, usdDisplay, usdInput, when } from "../lib/format";
import {
  useAddTeamMember,
  useAuthState,
  useConnections,
  useCreateTeam,
  useDeleteTeam,
  useIsAdmin,
  useRemoveTeamMember,
  useTeamKeys,
  useTeamMembers,
  useTeams,
  useUpdateTeam,
} from "../lib/queries";
import type { BudgetWindow, Connection, KeyResult, Team } from "../lib/api";


const ROLES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "team_admin", label: "Team admin" },
  { id: "member", label: "Member" },
  { id: "viewer", label: "Viewer" },
];

type ConnectionsAvailability = {
  status: "pending" | "error" | "success";
  error: unknown;
  retry: () => void;
};

export default function Teams() {
  const isAdmin = useIsAdmin();
  const teams = useTeams();
  const connections = useConnections();
  const remove = useDeleteTeam();
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [renaming, setRenaming] = useState<Team | null>(null);
  const [deleting, setDeleting] = useState<Team | null>(null);

  const rows = teams.data ?? [];
  const current = rows.find((team) => team.id === selectedId) ?? rows[0] ?? null;

  const connectionsByTeam = useMemo(() => {
    const map = new Map<string, Connection[]>();
    for (const connection of connections.data ?? []) {
      if (!connection.team_id) continue;
      const list = map.get(connection.team_id) ?? [];
      list.push(connection);
      map.set(connection.team_id, list);
    }
    return map;
  }, [connections.data]);

  const total = rows.reduce(
    (sum, team) => ({
      cost: sum.cost + team.spend.cost_micros,
      tokens: sum.tokens + team.spend.tokens,
      requests: sum.requests + team.spend.requests,
    }),
    { cost: 0, tokens: 0, requests: 0 },
  );
  const connectionsAvailability: ConnectionsAvailability = {
    status: connections.isError ? "error" : connections.isPending ? "pending" : "success",
    error: connections.error,
    retry: () => void connections.refetch(),
  };

  return (
    <>
      <ConfirmDialog
        open={deleting !== null}
        title="Delete team"
        message={
          <>
            Delete <span className="font-medium">{deleting?.name}</span>? Its keys keep working
            without the team's budget and model limits, and recorded usage stays under its name.
          </>
        }
        confirmLabel="Delete team"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (deleting) {
            remove.mutate(deleting.id, { onSuccess: () => setDeleting(null) });
          }
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setDeleting(null);
          }
        }}
      />

      {creating ? <CreateTeamModal onClose={() => setCreating(false)} /> : null}
      {renaming ? (
        <RenameTeamModal team={renaming} onClose={() => setRenaming(null)} />
      ) : null}

      <PageHeader title="Teams" />

      <QueryContent query={teams} label="teams">
        <TileGrid>
          <HeroTile
            tone="amber"
            title={rows.length === 0 ? "No teams yet" : rows.length === 1 ? "1 team" : `${rows.length} teams`}
            detail={
              isAdmin
                ? "Give a group its own budget, models and provider accounts."
                : rows.length === 0
                  ? "Ask an administrator to add you to one."
                  : "The teams you belong to, with their budgets and spend."
            }
            art={<TeamArt />}
          >
            {isAdmin ? (
              <button type="button" className={HERO_PRIMARY} onClick={() => setCreating(true)}>
                <Plus size={18} aria-hidden />
                New team
              </button>
            ) : null}
          </HeroTile>
          <Tile title="Spent by teams" span="col-span-12 min-[1180px]:col-span-4">
            <p className="text-kpi font-bold tnum">{usdDisplay(total.cost)}</p>
            <p className="text-small text-muted tnum">
              {compact(total.tokens)} tokens in {total.requests.toLocaleString()} requests
            </p>
            <p className="mt-auto pt-3 text-small text-muted">Each team counts from its own last budget reset.</p>
          </Tile>
          {rows.map((team) => (
            <button
              key={team.id}
              type="button"
              aria-pressed={current?.id === team.id}
              onClick={() => setSelectedId(team.id)}
              className={cx(
                "col-span-12 flex min-w-0 flex-col rounded-2xl bg-surface px-[22px] py-5 text-left transition-colors hover:bg-surface-2 min-[768px]:col-span-6 min-[1180px]:col-span-4",
                current?.id === team.id && "outline outline-2 -outline-offset-2 outline-accent",
              )}
            >
              <span className="truncate text-heading font-semibold">{team.name}</span>
              <span className="mt-0.5 text-small text-muted tnum">
                {team.members === 1 ? "1 member" : `${team.members} members`}, {budgetText(team)}
              </span>
              <span className="mt-4 text-title font-bold tnum">{usdDisplay(team.spend.cost_micros)}</span>
              <span className="text-small text-muted tnum">{compact(team.spend.tokens)} tokens</span>
            </button>
          ))}
        </TileGrid>
      </QueryContent>

      {current ? (
        <TeamDetail
          key={current.id}
          team={current}
          isAdmin={isAdmin}
          assignedConnections={connectionsByTeam.get(current.id) ?? []}
          connections={connectionsAvailability}
          onRename={() => setRenaming(current)}
          onDelete={() => {
            remove.reset();
            setDeleting(current);
          }}
        />
      ) : null}
    </>
  );
}

function budgetText(team: Team): string {
  const limits = [
    team.budget_tokens > 0 ? `${compact(team.budget_tokens)} tokens` : null,
    team.budget_micros > 0 ? usdDisplay(team.budget_micros) : null,
  ].filter((part): part is string => part !== null);
  if (limits.length === 0) return "no budget limit";
  return `${limits.join(" or ")} ${team.budget_window === "total" ? "in total" : team.budget_window}`;
}

function TeamDetail({
  team,
  isAdmin,
  assignedConnections,
  connections,
  onRename,
  onDelete,
}: {
  team: Team;
  isAdmin: boolean;
  assignedConnections: Connection[];
  connections: ConnectionsAvailability;
  onRename: () => void;
  onDelete: () => void;
}) {
  const members = useTeamMembers(team.id);
  const me = useAuthState().data?.user;
  const update = useUpdateTeam();
  const add = useAddTeamMember();
  const removeMember = useRemoveTeamMember();

  const myRole = members.data?.find((member) => member.user_id === me?.id)?.role;
  const canManageMembers = isAdmin || myRole === "team_admin";
  const keys = useTeamKeys(team.id, canManageMembers);

  const [tokens, setTokens] = useState(team.budget_tokens > 0 ? String(team.budget_tokens) : "");
  const [budget, setBudget] = useState(usdInput(team.budget_micros));
  const [window, setWindow] = useState<BudgetWindow>(team.budget_window);
  const [allowlist, setAllowlist] = useState((team.allowed_models ?? []).join("\n"));
  const [problem, setProblem] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const [email, setEmail] = useState("");
  const [role, setRole] = useState("member");
  const [removingMemberId, setRemovingMemberId] = useState<string | null>(null);

  useEffect(() => {
    setTokens(team.budget_tokens > 0 ? String(team.budget_tokens) : "");
    setBudget(usdInput(team.budget_micros));
    setWindow(team.budget_window);
    setAllowlist((team.allowed_models ?? []).join("\n"));
  }, [
    team.id,
    team.budget_tokens,
    team.budget_micros,
    team.budget_window,
    team.allowed_models,
  ]);

  const save = () => {
    const parsed = parseUsd(budget);
    if ("problem" in parsed) {
      setProblem(parsed.problem);
      return;
    }
    setProblem(null);
    setFailure(null);
    update.mutate(
      {
        id: team.id,
        patch: {
          budget_tokens: Number(tokens.replace(/[^0-9]/g, "")) || 0,
          budget_micros: parsed.micros,
          budget_window: window,
        },
      },
      { onError: (error) => setFailure(error) },
    );
  };

  const saveAllowlist = () => {
    const models = allowlist
      .split(/[\n,]/)
      .map((entry) => entry.trim())
      .filter((entry) => entry !== "")
      .filter((entry, index, all) => all.indexOf(entry) === index);
    setProblem(null);
    setFailure(null);
    update.mutate(
      { id: team.id, patch: { allowed_models: models.length > 0 ? models : null } },
      { onError: (error) => setFailure(error) },
    );
  };

  const addMember = () => {
    const address = email.trim();
    if (address === "") return;
    setFailure(null);
    add.mutate(
      { id: team.id, email: address, role },
      {
        onSuccess: () => setEmail(""),
        onError: (error) => setFailure(error),
      },
    );
  };

  const keyColumns: Array<Column<KeyResult>> = [
    {
      key: "name",
      title: "Key",
      render: (key) => (
        <span className="font-medium">
          {key.name ?? <span className="text-faint">No name</span>}
        </span>
      ),
    },
    {
      key: "scope",
      title: "Type",
      width: "7rem",
      render: (key) => (
        <Badge tone={key.scope === "admin" ? "accent" : "neutral"}>{key.scope === "admin" ? "Admin" : "User"}</Badge>
      ),
    },
    {
      key: "limits",
      title: "Limits",
      render: (key) => {
        const parts = [
          key.rpm > 0 ? `${key.rpm} requests a minute` : null,
          key.tpm > 0 ? `${compact(key.tpm)} tokens a minute` : null,
          key.budget_tokens > 0 ? `${compact(key.budget_tokens)} tokens` : null,
          key.budget_micros > 0 ? usdDisplay(key.budget_micros) : null,
        ].filter((part): part is string => part !== null);
        return (
          <span className="text-small text-muted tnum">
            {parts.length > 0 ? parts.join(", ") : <span className="text-faint">No limit</span>}
          </span>
        );
      },
    },
    {
      key: "spend",
      title: "Spend",
      render: (key) => (
        <span className="whitespace-nowrap text-small text-muted tnum">
          {usdDisplay(key.spent_micros)}, {compact(key.spent_tokens)} tokens
        </span>
      ),
    },
  ];

  return (
    <section aria-label={team.name}>
      <div className="mb-3 mt-7 flex flex-wrap items-center justify-between gap-3 px-1">
        <h2 className="text-title font-bold">{team.name}</h2>
        {isAdmin ? (
          <div className="flex gap-2">
            <Button variant="secondary" onClick={onRename}>Rename</Button>
            <Button variant="danger" onClick={onDelete}>Delete</Button>
          </div>
        ) : null}
      </div>
      {failure ? <div className="mb-2.5"><ErrorNote error={failure} /></div> : null}
      <TileGrid>

      <Tile title="Budget" span="col-span-12 min-[1180px]:col-span-6">
        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
          <Field label="Token budget" hint="Empty or 0 means no limit">
            <Input
              size="lg"
              type="number"
              value={tokens}
              onChange={setTokens}
              ariaLabel="team token budget"
              disabled={!isAdmin}
            />
          </Field>
          <Field label="Spend budget (USD)" hint="Empty or 0 means no limit">
            <Input
              size="lg"
              value={budget}
              onChange={setBudget}
              ariaLabel="team spend budget"
              disabled={!isAdmin}
            />
          </Field>
          <Field label="Starts again">
            <Select
              className="h-11"
              value={window}
              onChange={(v) => setWindow(v as BudgetWindow)}
              ariaLabel="team budget window"
              disabled={!isAdmin}
            >
              <option value="total">Never</option>
              <option value="daily">Every day</option>
              <option value="weekly">Every week</option>
              <option value="monthly">Every month</option>
            </Select>
          </Field>
          {problem ? (
            <span role="alert" className="text-caption text-neg sm:col-span-2">
              {problem}
            </span>
          ) : null}
        </div>
        <div className="mt-auto flex flex-wrap items-center justify-between gap-3 pt-5">
          <span className="text-small text-muted tnum">
            {usdDisplay(team.spend.cost_micros)} and {compact(team.spend.tokens)} tokens used
          </span>
          {isAdmin ? (
            <Button variant="secondary" onClick={save} disabled={update.isPending}>
              {update.isPending ? "Saving…" : "Save budget"}
            </Button>
          ) : null}
        </div>
      </Tile>

      <Tile
        title="Models"
        aside={team.allowed_models?.length ? `${team.allowed_models.length} allowed` : "Every model"}
        span="col-span-12 min-[1180px]:col-span-6"
      >
        <Field
          label="Allowed models"
          hint="One per line. Use provider/* for a whole provider. Leave empty to allow every model."
        >
          <Textarea
            value={allowlist}
            onChange={setAllowlist}
            ariaLabel="team model allowlist"
            mono
            rows={4}
            disabled={!isAdmin}
            placeholder={"openai/gpt-4.1\nclaude/*"}
          />
        </Field>
        <div className="mt-auto flex flex-wrap items-end justify-between gap-3 pt-5">
          <p className="min-w-0 flex-1 basis-[220px] text-small text-muted">
            A key with its own list can use only the models on both lists.
          </p>
          {isAdmin ? (
            <Button variant="secondary" onClick={saveAllowlist} disabled={update.isPending}>
              {update.isPending ? "Saving…" : "Save models"}
            </Button>
          ) : null}
        </div>
      </Tile>

      <Tile
        title="Provider accounts"
        aside={
          isAdmin ? (
            <Link to={`/providers?team=${encodeURIComponent(team.id)}`} className="font-semibold text-accent-text">
              Manage
            </Link>
          ) : undefined
        }
        span="col-span-12 min-[1180px]:col-span-6"
      >
        {connections.status === "error" ? (
          <ErrorNote
            title="Could not load the provider accounts"
            error={connections.error}
            onRetry={connections.retry}
          />
        ) : connections.status === "pending" ? (
          <p role="status" className="text-body text-muted">Checking which accounts this team has…</p>
        ) : (
          <>
            {assignedConnections.some((c) => c.is_active) ? null : (
              <p className="mb-4 rounded-xl bg-warn-tint px-4 py-3 text-small text-warn-ink">
                This team has no working account, so requests with its keys fail. Assign at least one.
              </p>
            )}
            <ul className="grid grid-cols-1 gap-4">
              {assignedConnections.map((c) => (
                <li key={c.id} className="flex items-center gap-3">
                  <ProviderLogo provider={c.provider} />
                  <div className="min-w-0 flex-1">
                    <p className="truncate text-body font-medium">{c.name ?? c.email ?? c.provider}</p>
                    <p className="flex items-center gap-2 text-small text-muted">
                      <Dot tone={!c.is_active ? "muted" : c.backoff_level > 0 ? "warn" : "pos"} />
                      {!c.is_active ? "Off" : c.backoff_level > 0 ? "Waiting to retry" : "Working"}
                    </p>
                  </div>
                  {isAdmin ? (
                    <Link to={`/providers?inspect=${encodeURIComponent(c.id)}`} className="text-small font-semibold text-accent-text">
                      Open
                    </Link>
                  ) : null}
                </li>
              ))}
            </ul>
          </>
        )}
      </Tile>

      <Tile title="Members" span="col-span-12 min-[1180px]:col-span-6">
        {members.isError ? (
          <ErrorNote error={members.error} onRetry={() => void members.refetch()} />
        ) : members.isLoading ? (
          <p role="status" className="text-body text-muted">Loading members…</p>
        ) : members.data?.length ? (
          <ul className="grid grid-cols-1 gap-4">
            {members.data.map((member) => (
              <li key={member.user_id} className="flex items-center gap-3">
                <div className="min-w-0 flex-1">
                  <p className="truncate text-body font-medium">{member.name ?? member.email ?? member.user_id}</p>
                  <p className="truncate text-small text-muted">
                    {ROLES.find((entry) => entry.id === member.role)?.label ?? member.role}, since {when(member.created_at)}
                  </p>
                </div>
                {member.user_id === me?.id ? (
                  <Badge tone="neutral">You</Badge>
                ) : canManageMembers ? (
                  <Button
                    variant="secondary"
                    ariaLabel={`Remove ${member.email ?? member.name ?? member.user_id}`}
                    disabled={removeMember.isPending}
                    onClick={() => {
                      setRemovingMemberId(member.user_id);
                      removeMember.mutate(
                        { id: team.id, userId: member.user_id },
                        { onSettled: () => setRemovingMemberId(null) },
                      );
                    }}
                  >
                    {removingMemberId === member.user_id ? "Removing…" : "Remove"}
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        ) : (
          <p className="text-body text-muted">No members yet.</p>
        )}
        {removeMember.isError ? (
          <div className="mt-3">
            <ErrorNote
              title="Could not remove the member"
              error={removeMember.error}
            />
          </div>
        ) : null}
        {canManageMembers ? (
          <div className="mt-auto flex flex-wrap items-start gap-3 pt-5">
            <div className="min-w-[220px] flex-1">
              <Field label="Email" hint="They need a dashboard account first">
                <Input
              size="lg"
                  value={email}
                  onChange={setEmail}
                  placeholder="teammate@example.com"
                  ariaLabel="member email"
                />
              </Field>
            </div>
            <div className="w-[148px]">
              <Field label="Role">
                <Select className="h-11" value={role} onChange={setRole} ariaLabel="member role">
                  {ROLES.map((option) => (
                    <option key={option.id} value={option.id}>
                      {option.label}
                    </option>
                  ))}
                </Select>
              </Field>
            </div>
            <Button
              variant="secondary"
              className="mt-6"
              onClick={addMember}
              disabled={add.isPending || email.trim() === ""}
            >
              {add.isPending ? "Adding…" : "Add member"}
            </Button>
          </div>
        ) : null}
      </Tile>

      {canManageMembers ? (
        <Tile flush title="API keys" aside="An administrator creates and edits keys">
          {keys.isError ? (
            <div className="px-4 pb-4">
              <ErrorNote error={keys.error} onRetry={() => void keys.refetch()} />
            </div>
          ) : (
            <DataTable
              columns={keyColumns}
              rows={keys.data ?? []}
              rowKey={(key) => key.id}
              loading={keys.isLoading}
              empty="No keys are assigned to this team yet."
            />
          )}
        </Tile>
      ) : null}
      </TileGrid>
    </section>
  );
}

function CreateTeamModal({ onClose }: { onClose: () => void }) {
  const create = useCreateTeam();
  const [name, setName] = useState("");
  const [tokens, setTokens] = useState("");
  const [budget, setBudget] = useState("");
  const [window, setWindow] = useState<BudgetWindow>("total");
  const [problem, setProblem] = useState<string | null>(null);

  const submit = () => {
    const trimmed = name.trim();
    if (trimmed === "") {
      setProblem("A name is required.");
      return;
    }
    const parsed = parseUsd(budget);
    if ("problem" in parsed) {
      setProblem(parsed.problem);
      return;
    }
    setProblem(null);
    create.mutate(
      {
        name: trimmed,
        budget_tokens: Number(tokens.replace(/[^0-9]/g, "")) || 0,
        budget_micros: parsed.micros,
        budget_window: window,
      },
      { onSuccess: onClose },
    );
  };

  return (
    <Modal
      title="New team"
      open
      onClose={onClose}
      description="A team owns keys and a budget. Limits can be changed later."
      footer={
        <>
          <Button onClick={onClose} disabled={create.isPending}>
            Cancel
          </Button>
          <Button variant="primary" onClick={submit} disabled={create.isPending}>
            {create.isPending ? "Creating…" : "Create team"}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Name" hint="Each team needs its own name">
          <Input size="lg" value={name} onChange={setName} placeholder="core-platform" ariaLabel="team name" />
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="Token budget" hint="Empty means no limit">
            <Input size="lg" type="number" value={tokens} onChange={setTokens} ariaLabel="team token budget" />
          </Field>
          <Field label="Spend budget (USD)" hint="Empty means no limit">
            <Input size="lg" value={budget} onChange={setBudget} ariaLabel="team spend budget" />
          </Field>
        </div>
        <Field label="Starts again">
          <Select
              className="h-11"
            value={window}
            onChange={(v) => setWindow(v as BudgetWindow)}
            ariaLabel="team budget window"
          >
            <option value="total">Never</option>
            <option value="daily">Every day</option>
            <option value="weekly">Every week</option>
            <option value="monthly">Every month</option>
          </Select>
        </Field>
        {problem ? (
          <span role="alert" className="text-caption text-neg">
            {problem}
          </span>
        ) : null}
        {create.isError ? <ErrorNote error={create.error} /> : null}
      </div>
    </Modal>
  );
}

function RenameTeamModal({ team, onClose }: { team: Team; onClose: () => void }) {
  const update = useUpdateTeam();
  const [name, setName] = useState(team.name);
  const submit = () => {
    const trimmed = name.trim();
    if (trimmed === "" || trimmed === team.name) return;
    update.mutate({ id: team.id, patch: { name: trimmed } }, { onSuccess: onClose });
  };
  return (
    <Modal
      title="Rename team"
      open
      onClose={onClose}
      footer={
        <>
          <Button onClick={onClose} disabled={update.isPending}>
            Cancel
          </Button>
          <Button
            variant="primary"
            onClick={submit}
            disabled={update.isPending || name.trim() === "" || name.trim() === team.name}
          >
            {update.isPending ? "Saving…" : "Rename"}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="Name" hint="Each team needs its own name">
          <Input size="lg" value={name} onChange={setName} ariaLabel="team name" />
        </Field>
        {update.isError ? <ErrorNote error={update.error} /> : null}
      </div>
    </Modal>
  );
}
