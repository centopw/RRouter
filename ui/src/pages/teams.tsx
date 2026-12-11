import { QueryContent } from "../components/query-content";
import { useEffect, useMemo, useState } from "react";
import { Link } from "react-router-dom";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  ConfirmDialog,
  Dot,
  EmptyState,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  Select,
  Textarea,
  cx,
} from "../components/ui";
import { DataTable, type Column } from "../components/table";
import { compact, parseUsd, usd, usdInput, when } from "../lib/format";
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
import type { BudgetWindow, Connection, KeyResult, Team, TeamMember } from "../lib/api";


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

  const connectionsReady = connections.isSuccess;
  const connectionsAvailability: ConnectionsAvailability = {
    status: connections.isError ? "error" : connections.isPending ? "pending" : "success",
    error: connections.error,
    retry: () => void connections.refetch(),
  };

  const columns: Array<Column<Team>> = [
    {
      key: "name",
      title: "Team",
      render: (team) => (
        <button
          type="button"
          onClick={() => setSelectedId(team.id)}
          className={cx(
            "text-left font-medium hover:underline",
            current?.id === team.id ? "text-accent-text" : "text-fg",
          )}
        >
          {team.name}
        </button>
      ),
    },
    {
      key: "members",
      title: "Members",
      width: "7rem",
      render: (team) => <span className="text-muted tnum">{team.members}</span>,
    },
    {
      key: "upstreams",
      title: "Assigned provider connections",
      render: (team) => {
        const teamConns = connectionsByTeam.get(team.id) ?? [];
        const activeCount = teamConns.filter((c) => c.is_active).length;
        if (!connectionsReady) {
          return (
            <div className="flex flex-wrap items-center gap-2 text-small">
              <span
                className="text-caption text-faint"
                title={
                  connections.isError
                    ? "the provider connections could not be loaded"
                    : undefined
                }
              >
                {connections.isError ? "unknown" : "checking…"}
              </span>
              {isAdmin ? (
                <Link
                  to={`/providers?team=${encodeURIComponent(team.id)}`}
                  className="whitespace-nowrap text-caption font-medium text-[var(--color-accent-text)] hover:underline"
                >
                  View →
                </Link>
              ) : null}
            </div>
          );
        }
        return (
          <div className="flex flex-wrap items-center gap-2 text-small">
            {teamConns.length === 0 ? (
              <Badge tone="warn" title="Team keys fail with 'no eligible upstream' until a provider connection is assigned">
                <span className="font-mono tnum">0</span> assigned
              </Badge>
            ) : (
              <Badge tone={activeCount > 0 ? "pos" : "warn"}>
                <span className="font-mono tnum">
                  {activeCount}/{teamConns.length}
                </span>{" "}
                active
              </Badge>
            )}
            {isAdmin ? (
              <Link
                to={`/providers?team=${encodeURIComponent(team.id)}`}
                className="whitespace-nowrap text-caption font-medium text-[var(--color-accent-text)] hover:underline"
              >
                {teamConns.length === 0 ? "Assign →" : "View →"}
              </Link>
            ) : null}
          </div>
        );
      },
    },
    {
      key: "budget",
      title: "Budget",
      render: (team) => <BudgetCell team={team} />,
    },
    {
      key: "spend",
      title: "Spend",
      render: (team) => (
        <span className="whitespace-nowrap text-small">
          <span className="text-muted tnum">{compact(team.spend.tokens)} tokens</span>
          <span className="text-faint"> · </span>
          <span className="text-muted tnum">{usd(team.spend.cost_micros)}</span>
          <span className="text-faint"> · </span>
          <span className="text-faint tnum">{team.spend.requests} req</span>
        </span>
      ),
    },
    ...(isAdmin
      ? [
          {
            key: "actions",
            title: "",
            align: "right" as const,
            render: (team: Team) => (
              <span className="flex items-center justify-end gap-1.5">
                <Button variant="quiet" onClick={() => setRenaming(team)}>
                  Rename
                </Button>
                <Button
                  variant="danger"
                  onClick={() => {
                    remove.reset();
                    setDeleting(team);
                  }}
                >
                  Delete
                </Button>
              </span>
            ),
          },
        ]
      : []),
  ];

  return (
    <>
      <ConfirmDialog
        open={deleting !== null}
        title="Delete team"
        message={
          <>
            Delete <span className="font-medium">{deleting?.name}</span>? Its keys are
            released to instance-wide rather than deleted, and usage already recorded stays
            attributed to this team in the request log.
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

      <PageHeader
        title="Teams"
        subtitle={
          isAdmin
            ? "Group keys under a team, cap its spend and decide who can see it."
            : "The teams you belong to, with their budgets and spend."
        }
        actions={
          isAdmin ? (
            <Button variant="primary" onClick={() => setCreating(true)}>
              New team
            </Button>
          ) : undefined
        }
      />

      <QueryContent query={teams} label="teams">
        <Card className="mb-6">
          <CardHeader
            title="All teams"
            action={
              <span className="text-caption text-faint tnum">
                {rows.length} {rows.length === 1 ? "team" : "teams"}
              </span>
            }
          />
          {rows.length === 0 ? (
            <EmptyState>
              {isAdmin
                ? "No teams yet. Create one, then assign keys to it from the API Keys page."
                : "You are not a member of any team. Ask an administrator to add you to one."}
            </EmptyState>
          ) : (
            <DataTable
              columns={columns}
              rows={rows}
              rowKey={(team) => team.id}
              selectedKey={current?.id}
            />
          )}
        </Card>
      </QueryContent>

      {current ? (
        <TeamDetail
          key={current.id}
          team={current}
          isAdmin={isAdmin}
          assignedConnections={connectionsByTeam.get(current.id) ?? []}
          connections={connectionsAvailability}
        />
      ) : null}
    </>
  );
}

function BudgetCell({ team }: { team: Team }) {
  const unlimited = team.budget_tokens === 0 && team.budget_micros === 0;
  if (unlimited) {
    return <span className="text-faint">unlimited</span>;
  }
  return (
    <span className="whitespace-nowrap text-small">
      {team.budget_tokens > 0 ? (
        <span className="text-muted tnum">{compact(team.budget_tokens)} tokens</span>
      ) : null}
      {team.budget_tokens > 0 && team.budget_micros > 0 ? (
        <span className="text-faint"> · </span>
      ) : null}
      {team.budget_micros > 0 ? (
        <span className="text-muted tnum">{usd(team.budget_micros)}</span>
      ) : null}
      {team.budget_window !== "total" ? (
        <>
          <span className="text-faint"> · </span>
          <span className="text-muted">{team.budget_window}</span>
        </>
      ) : null}
    </span>
  );
}

function TeamDetail({
  team,
  isAdmin,
  assignedConnections,
  connections,
}: {
  team: Team;
  isAdmin: boolean;
  assignedConnections: Connection[];
  connections: ConnectionsAvailability;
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

  const memberColumns: Array<Column<TeamMember>> = [
    {
      key: "who",
      title: "Member",
      render: (member) => (
        <div className="min-w-0">
          <div className="truncate font-medium text-fg">{member.name ?? "—"}</div>
          <div className="truncate text-caption text-faint">{member.email ?? member.user_id}</div>
        </div>
      ),
    },
    {
      key: "role",
      title: "Role",
      width: "8rem",
      render: (member) => (
        <Badge tone={member.role === "team_admin" ? "accent" : "neutral"}>
          {member.role.replaceAll("_", " ")}
        </Badge>
      ),
    },
    {
      key: "since",
      title: "Since",
      width: "9rem",
      render: (member) => (
        <span className="whitespace-nowrap text-muted tnum">{when(member.created_at)}</span>
      ),
    },
    ...(canManageMembers
      ? [
          {
            key: "actions",
            title: "",
            align: "right" as const,
            render: (member: TeamMember) =>
              member.user_id === me?.id ? (
                <span className="text-caption text-faint" title="a team admin cannot change their own membership">
                  you
                </span>
              ) : (
                <Button
                  variant="quiet"
                  disabled={removeMember.isPending}
                  onClick={() => {
                    setRemovingMemberId(member.user_id);
                    removeMember.mutate(
                      { id: team.id, userId: member.user_id },
                      { onSettled: () => setRemovingMemberId(null) },
                    );
                  }}
                >
                  {removingMemberId === member.user_id ? "removing…" : "remove"}
                </Button>
              ),
          },
        ]
      : []),
  ];

  const keyColumns: Array<Column<KeyResult>> = [
    {
      key: "name",
      title: "Key",
      render: (key) => (
        <span className="font-medium">
          {key.name ?? <span className="text-faint">unnamed</span>}
        </span>
      ),
    },
    {
      key: "scope",
      title: "Scope",
      width: "7rem",
      render: (key) => (
        <Badge tone={key.scope === "admin" ? "accent" : "neutral"}>{key.scope}</Badge>
      ),
    },
    {
      key: "limits",
      title: "Limits",
      render: (key) => {
        const parts = [
          key.rpm > 0 ? `${key.rpm} rpm` : null,
          key.tpm > 0 ? `${key.tpm} tpm` : null,
          key.budget_tokens > 0 ? `${compact(key.budget_tokens)} tokens` : null,
          key.budget_micros > 0 ? usd(key.budget_micros) : null,
        ].filter((part): part is string => part !== null);
        return (
          <span className="text-small text-muted tnum">
            {parts.length > 0 ? parts.join(" · ") : <span className="text-faint">unlimited</span>}
          </span>
        );
      },
    },
    {
      key: "spend",
      title: "Spend",
      render: (key) => (
        <span className="whitespace-nowrap text-small text-muted tnum">
          {compact(key.spent_tokens)} tokens · {usd(key.spent_micros)}
        </span>
      ),
    },
  ];

  return (
    <div className="flex flex-col gap-6">
      {failure ? <ErrorNote error={failure} /> : null}

      <Card>
        <CardHeader
          title={`${team.name} · budget`}
          action={
            <span className="text-caption text-faint">
              resets {team.budget_window === "total" ? "never" : team.budget_window}
            </span>
          }
        />
        <div className="grid gap-3 px-6 pb-5 sm:grid-cols-3">
          <Field label="token budget" hint="0 = unlimited">
            <Input
              type="number"
              value={tokens}
              onChange={setTokens}
              ariaLabel="team token budget"
              disabled={!isAdmin}
            />
          </Field>
          <Field label="spend budget (USD)" hint="0 = unlimited">
            <Input
              value={budget}
              onChange={setBudget}
              ariaLabel="team spend budget"
              disabled={!isAdmin}
            />
          </Field>
          <Field label="window">
            <Select
              value={window}
              onChange={(v) => setWindow(v as BudgetWindow)}
              ariaLabel="team budget window"
              disabled={!isAdmin}
            >
              <option value="total">total (never)</option>
              <option value="daily">daily</option>
              <option value="weekly">weekly</option>
              <option value="monthly">monthly</option>
            </Select>
          </Field>
          {problem ? (
            <span role="alert" className="text-caption text-neg sm:col-span-3">
              {problem}
            </span>
          ) : null}
        </div>
        {isAdmin ? (
          <div className="flex items-center justify-between gap-3 border-t border-line px-6 py-3">
            <span className="text-caption text-faint tnum">
              {team.spend.requests} requests · {compact(team.spend.tokens)} tokens ·{" "}
              {usd(team.spend.cost_micros)} this window
            </span>
            <Button variant="primary" onClick={save} disabled={update.isPending}>
              {update.isPending ? "Saving…" : "Save budget"}
            </Button>
          </div>
        ) : (
          <div className="border-t border-line px-6 py-3 text-caption text-faint tnum">
            {team.spend.requests} requests · {compact(team.spend.tokens)} tokens ·{" "}
            {usd(team.spend.cost_micros)} this window
          </div>
        )}
      </Card>

      <Card>
        <CardHeader
          title="Model allowlist"
          action={
            <span className="text-caption text-faint">
              {team.allowed_models && team.allowed_models.length > 0
                ? `${team.allowed_models.length} ref${team.allowed_models.length === 1 ? "" : "s"} · every key in the team`
                : "no team restriction"}
            </span>
          }
        />
        <div className="px-6 pb-5">
          <Field
            label="models"
            hint="One ref per line: provider/model is exact, provider/* is a whole provider, a bare id matches that id on any provider. Empty means no team restriction."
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
          <p className="mt-2 text-caption leading-relaxed text-faint">
            A key in this team can use only models both this list and the key&apos;s own
            allowlist permit. Keys without their own list inherit this one.
          </p>
        </div>
        {isAdmin ? (
          <div className="flex items-center justify-between gap-3 border-t border-line px-6 py-3">
            <span className="text-caption text-faint">
              enforced for every request made with a key in this team
            </span>
            <Button variant="primary" onClick={saveAllowlist} disabled={update.isPending}>
              {update.isPending ? "Saving…" : "Save allowlist"}
            </Button>
          </div>
        ) : null}
      </Card>

      <Card>
        <CardHeader
          title="Assigned provider connections"
          action={
            connections.status === "success" ? (
              <div className="flex flex-wrap items-center gap-3">
                <span className="text-caption text-faint tnum">
                  {assignedConnections.filter((c) => c.is_active).length} active of{" "}
                  {assignedConnections.length} assigned
                </span>
                {isAdmin ? (
                  <Link
                    to={`/providers?team=${encodeURIComponent(team.id)}`}
                    className="text-caption font-medium text-[var(--color-accent-text)] hover:underline"
                  >
                    Manage in Providers →
                  </Link>
                ) : null}
              </div>
            ) : (
              <span className="text-caption text-faint">
                {connections.status === "error"
                  ? "connection list unavailable"
                  : "checking assignments…"}
              </span>
            )
          }
        />
        <div className="px-6 pb-5">
          {connections.status === "error" ? (
            <ErrorNote
              title="Could not load the provider connections"
              error={connections.error}
              onRetry={connections.retry}
            />
          ) : connections.status === "pending" ? (
            <p role="status" className="text-small text-muted">
              Checking which provider connections are assigned…
            </p>
          ) : assignedConnections.filter((c) => c.is_active).length === 0 ? (
            <div className="rounded-[var(--radius-card)] border border-[var(--color-warn-line)] bg-[var(--color-warn-tint)] px-3.5 py-2.5 text-small text-[var(--color-warn-ink)]">
              <span className="font-medium">No active provider connections assigned.</span>{" "}
              Team-scoped keys will fail with <span className="font-mono">no eligible upstream</span>{" "}
              until at least one active connection is assigned to this team.
              {isAdmin ? (
                <>
                  {" "}
                  <Link
                    to={`/providers?team=${encodeURIComponent(team.id)}`}
                    className="font-medium underline"
                  >
                    Assign provider connections →
                  </Link>
                </>
              ) : null}
            </div>
          ) : (
            <ul className="divide-y divide-[var(--color-rule)]">
              {assignedConnections.map((c) => (
                <li key={c.id} className="flex flex-wrap items-center gap-2.5 py-2 text-body">
                  <Dot tone={!c.is_active ? "muted" : c.backoff_level > 0 ? "warn" : "pos"} />
                  <span className="min-w-0 flex-1 truncate font-medium text-fg">
                    {c.name ?? c.email ?? c.provider}
                  </span>
                  <span className="font-mono text-caption text-faint">{c.provider}</span>
                  {c.backoff_level > 0 ? (
                    <Badge tone="warn">
                      <span className="font-mono tnum">backoff {c.backoff_level}</span>
                    </Badge>
                  ) : null}
                  <Badge tone={c.is_active ? "pos" : "neutral"}>
                    {c.is_active ? "active" : "disabled"}
                  </Badge>
                  {isAdmin ? (
                    <Link
                      to={`/providers?inspect=${encodeURIComponent(c.id)}`}
                      className="text-caption text-[var(--color-accent-text)] hover:underline"
                    >
                      Inspect →
                    </Link>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
        </div>
      </Card>

      <Card>
        <CardHeader
          title="Members"
          action={
            <span className="text-caption text-faint tnum">
              {members.data?.length ?? team.members}
            </span>
          }
        />
        {members.isError ? (
          <div className="px-6 pb-5">
            <ErrorNote error={members.error} onRetry={() => void members.refetch()} />
          </div>
        ) : (
          <DataTable
            columns={memberColumns}
            rows={members.data ?? []}
            rowKey={(member) => member.user_id}
            loading={members.isLoading}
            empty="No members yet."
          />
        )}
        {removeMember.isError ? (
          <div className="px-6 pb-4 pt-3">
            <ErrorNote
              title="Could not remove the member"
              error={removeMember.error}
            />
          </div>
        ) : null}
        {canManageMembers ? (
          <div className="flex flex-wrap items-end gap-3 border-t border-line px-6 py-4">
            <div className="min-w-[220px] flex-1">
              <Field label="email" hint="they must already have a dashboard account">
                <Input
                  value={email}
                  onChange={setEmail}
                  placeholder="teammate@example.com"
                  ariaLabel="member email"
                />
              </Field>
            </div>
            <div className="w-[148px]">
              <Field label="role">
                <Select value={role} onChange={setRole} ariaLabel="member role">
                  {ROLES.map((option) => (
                    <option key={option.id} value={option.id}>
                      {option.label}
                    </option>
                  ))}
                </Select>
              </Field>
            </div>
            <Button
              variant="primary"
              onClick={addMember}
              disabled={add.isPending || email.trim() === ""}
            >
              {add.isPending ? "adding…" : "add member"}
            </Button>
          </div>
        ) : null}
      </Card>

      {canManageMembers ? (
        <Card>
          <CardHeader
            title="Keys"
            action={
              <span className="text-caption text-faint">
                read-only · an administrator creates and edits keys
              </span>
            }
          />
          {keys.isError ? (
            <div className="px-6 pb-5">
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
        </Card>
      ) : null}
    </div>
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
            cancel
          </Button>
          <Button variant="primary" onClick={submit} disabled={create.isPending}>
            {create.isPending ? "creating…" : "create team"}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="name" hint="unique across this gateway">
          <Input value={name} onChange={setName} placeholder="core-platform" ariaLabel="team name" />
        </Field>
        <div className="grid grid-cols-2 gap-3">
          <Field label="token budget" hint="empty = unlimited">
            <Input type="number" value={tokens} onChange={setTokens} ariaLabel="team token budget" />
          </Field>
          <Field label="spend budget (USD)" hint="empty = unlimited">
            <Input value={budget} onChange={setBudget} ariaLabel="team spend budget" />
          </Field>
        </div>
        <Field label="window" hint="when the counters reset">
          <Select
            value={window}
            onChange={(v) => setWindow(v as BudgetWindow)}
            ariaLabel="team budget window"
          >
            <option value="total">total (never)</option>
            <option value="daily">daily</option>
            <option value="weekly">weekly</option>
            <option value="monthly">monthly</option>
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
            cancel
          </Button>
          <Button
            variant="primary"
            onClick={submit}
            disabled={update.isPending || name.trim() === "" || name.trim() === team.name}
          >
            {update.isPending ? "saving…" : "rename"}
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        <Field label="name" hint="unique across this gateway">
          <Input value={name} onChange={setName} ariaLabel="team name" />
        </Field>
        {update.isError ? <ErrorNote error={update.error} /> : null}
      </div>
    </Modal>
  );
}
