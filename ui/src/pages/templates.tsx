import { QueryContent } from "../components/query-content";
import { useState, type ReactNode } from "react";
import { useNavigate } from "react-router-dom";
import {
  BracketsCurly,
  Bug,
  Code,
  Database,
  Rocket,
} from "@phosphor-icons/react";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  ErrorNote,
  Field,
  Input,
  Modal,
  ConfirmDialog,
  PageHeader,
  cx,
  type BadgeTone,
} from "../components/ui";
import { DataTable, type Column } from "../components/table";
import { ago, when } from "../lib/format";
import {
  useCreateTemplate,
  useDeleteTemplate,
  useIsAdmin,
  useTemplateVersions,
  useTemplates,
  useUpdateTemplate,
} from "../lib/queries";
import type { Template, TemplateVersion } from "../lib/api";


type Draft = {
  id: string | null;
  name: string;
  body: string;
  openedName: string;
  openedBody: string;
};

const bodyClass =
  "w-full resize-y rounded-lg border border-line bg-surface-2 px-2.5 py-2 font-mono text-small leading-relaxed text-fg placeholder:text-faint focus:border-[var(--color-accent)]/60 focus:outline-none";

function StarterTemplates({
  className,
  isAdmin,
  addingName,
  error,
  errorName,
  isInstalled,
  onAdd,
  onCustomize,
  onTry,
}: {
  className?: string;
  isAdmin: boolean;
  addingName: string | null;
  error: unknown;
  errorName: string | null;
  isInstalled: (starter: StarterTemplate) => boolean;
  onAdd: (starter: StarterTemplate) => void;
  onCustomize: (starter: StarterTemplate) => void;
  onTry: (starter: StarterTemplate) => void;
}) {
  return (
    <section
      className={cx(
        "rounded-2xl border border-bgw-border bg-bgw-surface p-5",
        className,
      )}
    >
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div className="min-w-0">
          <h2 className="text-body font-bold text-bgw-ink">Starter templates</h2>
          <p className="mt-0.5 text-caption text-bgw-muted">
            Practical system prompts with {`{{variable}}`} slots. Add one as-is, edit a copy, or
            open it in the Playground.
          </p>
        </div>
        <Badge tone="neutral" size="md" shape="pill">
          {STARTER_TEMPLATES.length} examples
        </Badge>
      </div>

      <div className="mt-4 grid grid-cols-1 gap-4 md:grid-cols-2 xl:grid-cols-3">
        {STARTER_TEMPLATES.map((starter) => {
          const installed = isInstalled(starter);
          const adding = addingName === starter.name;
          return (
            <article
              key={starter.name}
              className="flex min-w-0 flex-col gap-3 rounded-xl border border-bgw-border bg-bgw-elevated p-4"
            >
              <div className="flex items-start justify-between gap-3">
                <span className="grid h-9 w-9 shrink-0 place-items-center rounded-lg bg-bgw-primary-soft text-bgw-primary">
                  {starter.icon}
                </span>
                <Badge tone={starter.tone} size="md" shape="pill">
                  {starter.category}
                </Badge>
              </div>

              <div className="min-w-0">
                <h3 className="text-body font-bold text-bgw-ink">{starter.name}</h3>
                <p className="mt-1 text-caption leading-relaxed text-bgw-muted">
                  {starter.description}
                </p>
              </div>

              <pre className="max-h-32 overflow-hidden whitespace-pre-wrap break-words rounded-lg border border-bgw-border bg-bgw-surface p-2.5 font-mono text-caption leading-relaxed text-bgw-muted">
                {starter.body}
              </pre>

              {errorName === starter.name && error ? <ErrorNote error={error} /> : null}

              <div className="mt-auto flex flex-wrap items-center gap-2">
                {isAdmin ? (
                  installed ? (
                    <Button variant="secondary" size="sm" disabled>
                      Added
                    </Button>
                  ) : (
                    <Button
                      variant="primary"
                      size="sm"
                      onClick={() => onAdd(starter)}
                      disabled={adding}
                      loading={adding}
                      pendingLabel="Adding…"
                    >
                      Add template
                    </Button>
                  )
                ) : null}
                {isAdmin ? (
                  <Button variant="quiet" size="sm" onClick={() => onCustomize(starter)}>
                    Customize
                  </Button>
                ) : null}
                <Button variant="ghost" size="sm" onClick={() => onTry(starter)}>
                  Try in Playground
                </Button>
              </div>
            </article>
          );
        })}
      </div>
    </section>
  );
}

type StarterTemplate = {
  name: string;
  description: string;
  category: string;
  tone: BadgeTone;
  icon: ReactNode;
  body: string;
};

const STARTER_TEMPLATES: StarterTemplate[] = [
  {
    name: "PR Code Review",
    description:
      "Reviews a pull-request diff for correctness, risk and missing tests, then orders the findings by severity.",
    category: "Engineering",
    tone: "info",
    icon: <Code size={18} weight="bold" />,
    body: `You are a senior {{language}} engineer reviewing a pull request for the {{repository}} repository. Review the diff below as if you were the primary reviewer.

Focus, in order:
1. Correctness: logic errors, unhandled cases, off-by-one, race conditions, incorrect error paths.
2. Risk: data loss, security holes, permission checks, migrations that cannot roll back.
3. Maintainability: names, duplication, dead code, missing types.
4. Tests: what the change does not cover.

For every finding give: the file and line, the problem, why it matters, and a concrete fix. Rank findings critical / major / minor. Do not restate the diff and do not praise. End with a single verdict: approve, request changes, or needs discussion.

Diff:
{{diff}}`,
  },
  {
    name: "Structured JSON Extractor",
    description:
      "Turns messy free text into typed JSON that matches a supplied schema, and refuses to invent fields.",
    category: "Data",
    tone: "pos",
    icon: <BracketsCurly size={18} weight="bold" />,
    body: `You extract structured data from unstructured text.

Output rules:
- Reply with one JSON object only. No prose, no markdown fences.
- The object must validate against this JSON Schema:
{{schema}}
- Every value must come from the source text. If a field is absent, use null rather than guessing.
- Never add fields that the schema does not define.
- Numbers must be JSON numbers, not strings.

If the text cannot yield a valid object at all, reply with {"error": "<one-line reason>"}.

Source text:
{{source_text}}`,
  },
  {
    name: "SQL Query Assistant",
    description:
      "Writes one portable SQL query from a plain-English question against the given schema, with the assumptions spelled out.",
    category: "Data",
    tone: "pos",
    icon: <Database size={18} weight="bold" />,
    body: `You are a careful SQL analyst for a {{dialect}} database.

Schema:
{{schema}}

Task: answer the question with exactly one SQL query.

Rules:
- Use only the tables and columns in the schema. Never invent names.
- Prefer explicit JOINs and qualified column names.
- Use {{date_column}} for any time filter and report the granularity you chose.
- If the question is ambiguous, pick the most reasonable reading and list every assumption in one short paragraph after the query.
- Never mutate data: no INSERT, UPDATE, DELETE, DDL or temp tables.

Question:
{{question}}`,
  },
  {
    name: "Incident Postmortem Summary",
    description:
      "Turns a raw incident timeline into a blameless postmortem with root cause, impact and owned action items.",
    category: "Operations",
    tone: "warn",
    icon: <Bug size={18} weight="bold" />,
    body: `You write blameless incident postmortems for {{service}}.

Produce these sections, in this order:
1. Summary: two sentences a non-engineer can follow.
2. Impact: who was affected, for how long, and with what user-visible effect (numbers from the timeline only).
3. Timeline: the key moments in UTC, one line each.
4. Root cause: the mechanism, not the person. Distinguish trigger from underlying cause.
5. What went well and what made detection or recovery slow.
6. Action items: each with an owner role and a due date. Prefer preventing the class of failure over patching this instance.

Do not assign blame and do not speculate beyond the timeline. Mark anything you infer as an assumption.

Incident {{incident_id}} timeline:
{{timeline}}`,
  },
  {
    name: "Release Changelog Writer",
    description:
      "Groups commits into a user-facing changelog with clear categories, breaking changes first.",
    category: "Operations",
    tone: "accent",
    icon: <Rocket size={18} weight="bold" />,
    body: `You write the user-facing changelog for release {{version}} of {{product}}.

Input commits:
{{commits}}

Rules:
- Group under: Breaking changes, Features, Fixes, Performance, Internal.
- Write for an operator using the product, not for the person who wrote the commit. Drop ticket ids and internal code names.
- A breaking change states what breaks and the migration step.
- Omit pure refactors and dependency bumps unless they change behaviour or security posture.
- Keep each entry to one sentence, imperative or past tense, consistent across the list.
- If a commit's user impact is unclear, put it under Internal and say what is unknown.

Output Markdown, newest significance first.`,
  },
];

export default function Templates() {
  const templates = useTemplates();
  const isAdmin = useIsAdmin();
  const navigate = useNavigate();
  const [draft, setDraft] = useState<Draft | null>(null);
  const [attempted, setAttempted] = useState(false);
  const [historyOf, setHistoryOf] = useState<Template | null>(null);
  const create = useCreateTemplate();
  const update = useUpdateTemplate();
  const remove = useDeleteTemplate();
  const [showStarters, setShowStarters] = useState(false);

  const existingNames = new Set(
    (templates.data ?? []).map((row) => row.name.trim().toLowerCase()),
  );

  const isInstalled = (starter: StarterTemplate) =>
    existingNames.has(starter.name.trim().toLowerCase());

  const addStarter = (starter: StarterTemplate) => {
    create.reset();
    create.mutate({ name: starter.name, body: starter.body });
  };

  const addingName = create.isPending ? (create.variables?.name ?? null) : null;

  const tryStarter = (starter: StarterTemplate) => {
    const saved = templates.data?.find(
      (row) => row.name.trim().toLowerCase() === starter.name.trim().toLowerCase(),
    );
    navigate(
      saved
        ? `/playground/chat?template=${encodeURIComponent(saved.id)}`
        : `/playground/chat?prompt=${encodeURIComponent(starter.body)}`,
    );
  };

  const open = (next: { id: string | null; name: string; body: string }) => {
    setAttempted(false);
    setDraft({ ...next, openedName: next.name, openedBody: next.body });
  };

  const closeDraft = () => setDraft(null);

  const nameProblem = draft && draft.name.trim() === "" ? "A name is required." : null;
  const bodyProblem = draft && draft.body.trim() === "" ? "A body is required." : null;
  const dirty = draft ? draft.name !== draft.openedName || draft.body !== draft.openedBody : false;

  const save = () => {
    if (!draft) return;
    if (nameProblem || bodyProblem) {
      setAttempted(true);
      return;
    }
    const name = draft.name.trim();
    const body = draft.body;
    if (draft.id === null) {
      create.mutate({ name, body }, { onSuccess: () => setDraft(null) });
    } else {
      update.mutate({ id: draft.id, name, body }, { onSuccess: () => setDraft(null) });
    }
  };

  const [deleting, setDeleting] = useState<Template | null>(null);
  const del = (row: Template) => setDeleting(row);

  const restore = (row: Template, version: TemplateVersion) => {
    setHistoryOf(null);
    open({ id: row.id, name: row.name, body: version.body });
  };

  const rows = templates.data;
  const columns: Array<Column<Template>> = [
    {
      key: "name",
      title: "Name",
      render: (row) => {
        const line = row.body.replace(/\s+/g, " ").trim();
        return (
          <div className="min-w-0">
            <div className="font-medium text-fg">{row.name}</div>
            {line ? (
              <div className="mt-0.5 max-w-[420px] truncate font-mono text-caption text-faint">
                {line}
              </div>
            ) : null}
          </div>
        );
      },
    },
    {
      key: "version",
      title: "Version",
      width: "90px",
      render: (row) => (
        <Badge tone="neutral">
          <span className="font-mono tnum">v{row.version}</span>
        </Badge>
      ),
    },
    {
      key: "updated",
      title: "Updated",
      width: "150px",
      render: (row) => (
        <span className="text-small text-muted tnum" title={when(row.updated_at)}>
          {ago(row.updated_at)}
        </span>
      ),
    },
    {
      key: "actions",
      title: "",
      align: "right",
      render: (row) => (
        <span className="flex flex-wrap items-center justify-end gap-1.5">
          {isAdmin ? (
            <>
              <Button
                variant="ghost"
                onClick={() => navigate(`/playground/chat?template=${encodeURIComponent(row.id)}`)}
                title="load this prompt into the Playground and open it"
              >
                Open
              </Button>
              <Button
                variant="quiet"
                onClick={() => open({ id: row.id, name: row.name, body: row.body })}
              >
                Edit
              </Button>
            </>
          ) : null}
          <Button
            variant="quiet"
            onClick={() => setHistoryOf(row)}
            title="every body revision, newest first"
          >
            History
          </Button>
          {isAdmin ? (
            <Button variant="danger" onClick={() => del(row)}>
              Delete
            </Button>
          ) : null}
        </span>
      ),
    },
  ];

  return (
    <>
      <ConfirmDialog
        open={deleting !== null}
        title="Delete template"
        message={<>Delete <span className="font-medium">{deleting?.name}</span> and its whole version history? Playground prompts that used it are unaffected, but the template cannot be restored.</>}
        confirmLabel="Delete template"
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

      <PageHeader
        title="Templates"
        subtitle={
          isAdmin
            ? "Reusable system prompts. Write one here, then load it into the Playground."
            : "Reusable system prompts, newest revision first. Every earlier body is kept in the history."
        }
        actions={
          <span className="flex flex-wrap items-center gap-2">
            {rows && rows.length > 0 ? (
              <Button
                variant="quiet"
                onClick={() => setShowStarters((shown) => !shown)}
                title="pre-configured prompts you can adapt"
              >
                Starter examples
              </Button>
            ) : null}
            {isAdmin ? (
              <Button variant="primary" onClick={() => open({ id: null, name: "", body: "" })}>
                New template
              </Button>
            ) : null}
          </span>
        }
      />

      {remove.isError ? (
        <div className="mb-4">
          <ErrorNote error={remove.error} />
        </div>
      ) : null}

      <QueryContent query={templates} label="templates">
        {rows && rows.length === 0 ? (
          <StarterTemplates
            isAdmin={isAdmin}
            addingName={addingName}
            error={create.isError ? create.error : null}
            errorName={create.isError ? (create.variables?.name ?? null) : null}
            isInstalled={isInstalled}
            onAdd={addStarter}
            onCustomize={(starter) => open({ id: null, name: starter.name, body: starter.body })}
            onTry={tryStarter}
          />
        ) : (
          <>
            {showStarters ? (
              <StarterTemplates
                className="mb-6"
                isAdmin={isAdmin}
                addingName={addingName}
                error={create.isError ? create.error : null}
                errorName={create.isError ? (create.variables?.name ?? null) : null}
                isInstalled={isInstalled}
                onAdd={addStarter}
                onCustomize={(starter) => open({ id: null, name: starter.name, body: starter.body })}
                onTry={tryStarter}
              />
            ) : null}
            <Card>
              <CardHeader
                title="Saved templates"
                action={
                  <span className="text-caption text-faint tnum">
                    {rows ? `${rows.length} ${rows.length === 1 ? "template" : "templates"}` : null}
                  </span>
                }
              />
              <DataTable
                columns={columns}
                rows={rows}
                rowKey={(row) => row.id}
                empty="No templates yet."
              />
            </Card>
          </>
        )}
      </QueryContent>

      {draft ? (
        <Modal
          title={draft.id === null ? "New template" : "Edit template"}
          open
          onClose={closeDraft}
          dirty={dirty}
          footer={({ requestClose }) => (
            <>
              <Button onClick={requestClose}>Cancel</Button>
              <Button
                variant="primary"
                disabled={create.isPending || update.isPending}
                onClick={save}
              >
                {create.isPending || update.isPending ? "Saving…" : "Save"}
              </Button>
            </>
          )}
        >
          <div className="space-y-3">
            <Field
              label="Name"
              hint="unique; the Playground picker shows this"
              error={attempted && nameProblem ? nameProblem : undefined}
            >
              <Input
                value={draft.name}
                onChange={(name) => setDraft({ ...draft, name })}
                placeholder="support-reply"
                ariaLabel="template name"
              />
            </Field>

            <Field
              label="Body"
              hint="the system prompt itself; saving a changed body creates a new version"
              error={attempted && bodyProblem ? bodyProblem : undefined}
            >
              <textarea
                value={draft.body}
                onChange={(event) => setDraft({ ...draft, body: event.target.value })}
                rows={12}
                aria-label="template body"
                placeholder="You are a concise support assistant. Answer in the customer's language…"
                className={bodyClass}
              />
            </Field>

            {draft.id !== null ? (
              <p className="font-mono text-caption text-faint tnum">
                editing v{
                  rows?.find((row) => row.id === draft.id)?.version ?? "?"
                } · a name change alone keeps the version
              </p>
            ) : null}

            {create.isError ? <ErrorNote error={create.error} /> : null}
            {update.isError ? <ErrorNote error={update.error} /> : null}
          </div>
        </Modal>
      ) : null}

      {historyOf ? (
        <TemplateHistory
          template={historyOf}
          onClose={() => setHistoryOf(null)}
          onRestore={(version) => restore(historyOf, version)}
        />
      ) : null}
    </>
  );
}

function TemplateHistory({
  template,
  onClose,
  onRestore,
}: {
  template: Template;
  onClose: () => void;
  onRestore: (version: TemplateVersion) => void;
}) {
  const versions = useTemplateVersions(template.id);

  return (
    <Modal
      title={`History — ${template.name}`}
      open
      onClose={onClose}
      footer={({ requestClose }) => <Button onClick={requestClose}>Close</Button>}
    >
      <p className="mb-3 text-small text-faint">
        Newest first. Restore copies that body into the editor; saving it publishes a new
        version, so nothing is lost.
      </p>

      {versions.isError ? <ErrorNote error={versions.error} onRetry={() => void versions.refetch()} /> : null}

      {!versions.data ? (
        <p className="py-6 text-center text-body text-faint">
          {versions.isLoading ? "loading…" : "—"}
        </p>
      ) : versions.data.length === 0 ? (
        <p className="py-6 text-center text-body text-faint">No revisions recorded.</p>
      ) : (
        <ol className="space-y-2">
          {versions.data.map((version) => (
            <li
              key={version.version}
              className="rounded-lg border border-line bg-surface-2 px-3 py-2"
            >
              <div className="flex flex-wrap items-center justify-between gap-2">
                <span className="flex items-center gap-2">
                  <Badge tone={version.version === template.version ? "pos" : "neutral"}>
                    <span className="font-mono tnum">v{version.version}</span>
                  </Badge>
                  <span className="text-caption text-faint tnum" title={when(version.created_at)}>
                    {when(version.created_at)} · {ago(version.created_at)}
                  </span>
                  {version.version === template.version ? (
                    <span className="text-caption text-faint">current</span>
                  ) : null}
                </span>
                <Button variant="ghost" onClick={() => onRestore(version)}>
                  Restore
                </Button>
              </div>
              <p className="mt-1.5 max-h-24 overflow-hidden whitespace-pre-wrap break-words font-mono text-caption leading-relaxed text-muted">
                {version.body}
              </p>
            </li>
          ))}
        </ol>
      )}
    </Modal>
  );
}
