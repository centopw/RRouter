import { QueryContent } from "../components/query-content";
import { useState, type FormEvent } from "react";
import {
  Badge,
  Button,
  Card,
  CardHeader,
  CopyChip,
  ConfirmDialog,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  Select,
} from "../components/ui";
import { DataTable, type Column } from "../components/table";
import type { AuthUser, Invitation, UserRole } from "../lib/auth";
import {
  useAuthState,
  useCreateInvite,
  useInvites,
  useRemoveUser,
  useRevokeInvite,
  useUpdateUser,
  useUsers,
} from "../lib/queries";
import { when } from "../lib/format";

const ROLES: Array<{ id: UserRole; label: string }> = [
  { id: "admin", label: "Admin" },
  { id: "member", label: "Member" },
  { id: "viewer", label: "Viewer" },
];

/** Who can sign in to this RRouter, and the invitation links that let them. */
export default function Users() {
  const me = useAuthState();
  const users = useUsers(true);
  const invites = useInvites(true);
  const update = useUpdateUser();
  const remove = useRemoveUser();
  const revoke = useRevokeInvite();
  const [inviting, setInviting] = useState(false);
  const [removing, setRemoving] = useState<AuthUser | null>(null);
  const [disabling, setDisabling] = useState<AuthUser | null>(null);
  const [revoking, setRevoking] = useState<Invitation | null>(null);

  // One update mutation serves the role select, Enable and this confirm: only a failure of
  // *this* account's disable belongs in the dialog, everything else reads above the table.
  const patched = update.variables;
  const disableError =
    update.isError &&
    disabling !== null &&
    patched !== undefined &&
    patched.id === disabling.id &&
    patched.patch?.disabled === true
      ? update.error
      : null;

  const columns: Array<Column<AuthUser>> = [
    {
      key: "name",
      title: "name",
      render: (u) => (
        <span className="flex min-w-0 items-center gap-2">
          <span className="truncate font-medium">{u.name}</span>
          {u.is_owner ? <Badge tone="accent">owner</Badge> : null}
          {u.id === me.data?.user?.id ? <Badge tone="neutral">you</Badge> : null}
        </span>
      ),
    },
    { key: "email", title: "email", render: (u) => <span className="text-muted">{u.email}</span> },
    {
      key: "role",
      title: "role",
      render: (u) =>
        u.is_owner ? (
          <span className="text-muted">admin</span>
        ) : (
          <Select
            value={u.role}
            onChange={(role) => update.mutate({ id: u.id, patch: { role: role as UserRole } })}
            ariaLabel={`role for ${u.email}`}
            disabled={update.isPending}
          >
            {ROLES.map((role) => (
              <option key={role.id} value={role.id}>
                {role.label}
              </option>
            ))}
          </Select>
        ),
    },
    {
      key: "status",
      title: "status",
      render: (u) =>
        u.disabled ? <Badge tone="warn">disabled</Badge> : <Badge tone="pos">active</Badge>,
    },
    {
      key: "last",
      title: "last sign in",
      render: (u) => (
        <span className="text-muted tnum">{u.last_sign_in_at ? when(u.last_sign_in_at) : "never"}</span>
      ),
    },
    {
      key: "actions",
      title: "",
      align: "right",
      render: (u) => (
        <span className="flex items-center justify-end gap-1.5">
          {u.disabled ? (
            <Button
              disabled={u.is_owner || update.isPending}
              onClick={() => update.mutate({ id: u.id, patch: { disabled: false } })}
              title={u.is_owner ? "the owner cannot be disabled" : undefined}
            >
              Enable
            </Button>
          ) : u.id === me.data?.user?.id ? (
            <span className="text-caption text-faint" title="you cannot disable your own account">
              you
            </span>
          ) : (
            <Button
              disabled={update.isPending}
              title="ends their sessions"
              onClick={() => {
                update.reset();
                setDisabling(u);
              }}
            >
              Disable
            </Button>
          )}
          <Button
            variant="danger"
            disabled={u.is_owner}
            title={u.is_owner ? "the owner cannot be removed" : undefined}
            onClick={() => {
              remove.reset();
              setRemoving(u);
            }}
          >
            Remove
          </Button>
        </span>
      ),
    },
  ];

  const inviteColumns: Array<Column<Invitation>> = [
    { key: "email", title: "email", render: (i) => i.email },
    { key: "role", title: "role", render: (i) => <span className="capitalize">{i.role}</span> },
    {
      key: "expires",
      title: "expires",
      render: (i) => <span className="text-muted tnum">{when(i.expires_at)}</span>,
    },
    {
      key: "actions",
      title: "",
      align: "right",
      render: (i) => (
        <Button
          variant="danger"
          disabled={revoke.isPending}
          onClick={() => {
            revoke.reset();
            setRevoking(i);
          }}
        >
          Revoke
        </Button>
      ),
    },
  ];

  return (
    <>
      <PageHeader
        title="Users"
        subtitle="Accounts that can sign in to this dashboard. Gateway API keys are separate, on the Keys page."
        actions={
          <Button variant="primary" onClick={() => setInviting(true)}>
            Invite someone
          </Button>
        }
      />

      <ConfirmDialog
        open={removing !== null}
        title="Remove user"
        message={<>Remove <span className="font-medium">{removing?.email}</span>? Their sessions end immediately and the account cannot sign in again.</>}
        confirmLabel="Remove user"
        busy={remove.isPending}
        error={remove.error}
        onConfirm={() => {
          if (removing) {
            remove.mutate(removing.id, { onSuccess: () => setRemoving(null) });
          }
        }}
        onClose={() => {
          if (!remove.isPending) {
            remove.reset();
            setRemoving(null);
          }
        }}
      />

      <ConfirmDialog
        open={disabling !== null}
        title="Disable account"
        message={
          <>
            Disable <span className="font-medium">{disabling?.email}</span>? Their sessions end
            immediately, and they cannot sign in again until you enable the account.
          </>
        }
        confirmLabel="Disable account"
        busy={update.isPending}
        error={disableError}
        onConfirm={() => {
          if (disabling) {
            update.mutate(
              { id: disabling.id, patch: { disabled: true } },
              { onSuccess: () => setDisabling(null) },
            );
          }
        }}
        onClose={() => {
          if (!update.isPending) {
            update.reset();
            setDisabling(null);
          }
        }}
      />

      <ConfirmDialog
        open={revoking !== null}
        title="Revoke invitation"
        message={<>The link sent to <span className="font-medium">{revoking?.email}</span> stops working. They can be invited again.</>}
        confirmLabel="Revoke invitation"
        busy={revoke.isPending}
        error={revoke.error}
        onConfirm={() => {
          if (revoking) {
            revoke.mutate(revoking.id, { onSuccess: () => setRevoking(null) });
          }
        }}
        onClose={() => {
          if (!revoke.isPending) {
            revoke.reset();
            setRevoking(null);
          }
        }}
      />

      {update.isError && disableError === null ? (
        <div className="mb-4">
          <ErrorNote title="Could not update the account" error={update.error} />
        </div>
      ) : null}

      <QueryContent query={users} label="accounts">
        <Card>
          <CardHeader
            title="Accounts"
            action={<span className="text-caption text-faint tnum">{users.data?.length ?? 0} total</span>}
          />
          <DataTable
            columns={columns}
            rows={users.data}
            rowKey={(u) => u.id}
            empty="No accounts yet."
          />
        </Card>
      </QueryContent>

      <div className="mt-4">
        <QueryContent query={invites} label="invitations">
          <Card>
            <CardHeader
              title="Invitations"
              action={<span className="text-caption text-faint tnum">single use · expire in 7 days</span>}
            />
            <DataTable
              columns={inviteColumns}
              rows={invites.data}
              rowKey={(i) => i.id}
              empty="No pending invitations."
            />
          </Card>
        </QueryContent>
      </div>

      {inviting ? <InviteModal onClose={() => setInviting(false)} /> : null}
    </>
  );
}

function InviteModal({ onClose }: { onClose: () => void }) {
  const create = useCreateInvite();
  const [email, setEmail] = useState("");
  const [role, setRole] = useState<UserRole>("member");
  const [link, setLink] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);
  const created = link !== null;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (created) return;
    setFailure(null);
    create.mutate(
      { email: email.trim(), role },
      {
        onSuccess: (result) => {
          // The dashboard is mounted under the Vite base ("/app/"); the API returns a
          // route-relative path, so the app base is added here.
          const base = import.meta.env.BASE_URL.replace(/\/$/, "");
          // Stay open: this URL is the only copy of a single-use credential, and it is
          // shown in a CopyChip the operator can copy whole. Done dismisses the panel.
          setLink(`${window.location.origin}${base}${result.path}`);
        },
        onError: setFailure,
      },
    );
  };

  return (
    <Modal
      title={created ? "Invitation created" : "Invite someone"}
      open
      onClose={onClose}
      // The link is the only copy of a single-use credential, so Escape, the X and the scrim
      // ask before discarding it; Done below clears it and closes without the prompt.
      dirty={created}
      footer={
        created ? (
          <Button
            variant="primary"
            onClick={() => {
              setLink(null);
              onClose();
            }}
          >
            Done
          </Button>
        ) : (
          <>
            <Button onClick={onClose}>Close</Button>
            <Button
              variant="primary"
              disabled={create.isPending || email.trim() === ""}
              onClick={() => {
                const form = document.getElementById("invite-form") as HTMLFormElement | null;
                form?.requestSubmit();
              }}
            >
              {create.isPending ? "Creating…" : "Create invitation"}
            </Button>
          </>
        )
      }
    >
      <form id="invite-form" onSubmit={submit} className="flex flex-col gap-4">
        <Field label="email" hint="Sign-up is invite-only; this address is fixed on the invitation.">
          <Input value={email} onChange={setEmail} ariaLabel="invite email" disabled={created} />
        </Field>
        <Field label="role" hint="Roles can be changed later from this page.">
          <Select
            value={role}
            onChange={(v) => setRole(v as UserRole)}
            ariaLabel="invite role"
            disabled={created}
          >
            {ROLES.map((item) => (
              <option key={item.id} value={item.id}>
                {item.label}
              </option>
            ))}
          </Select>
        </Field>
        {link ? (
          <div className="flex flex-col gap-1.5">
            <span className="text-caption text-muted">
              Send this to {email.trim()} — it signs them in once and is not shown again.
            </span>
            <CopyChip value={link} label="invite link" className="w-full" />
          </div>
        ) : null}
        {failure ? <ErrorNote error={failure} /> : null}
      </form>
    </Modal>
  );
}
