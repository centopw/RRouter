import { QueryContent } from "../components/query-content";
import { useState, type FormEvent } from "react";
import {
  Badge,
  Button,
  CopyChip,
  ConfirmDialog,
  ErrorNote,
  Field,
  Input,
  Modal,
  PageHeader,
  Select,
} from "../components/ui";
import { Plus } from "@phosphor-icons/react";
import { PeopleArt } from "../components/hero-art";
import { HERO_PRIMARY, HeroTile, Tile, TileGrid } from "../components/molecules/Tile";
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

function roleLabel(role: UserRole): string {
  return ROLES.find((entry) => entry.id === role)?.label ?? role;
}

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

  const people = users.data ?? [];
  const myId = me.data?.user?.id;
  const patched = update.variables;
  const disableError =
    update.isError &&
    disabling !== null &&
    patched !== undefined &&
    patched.id === disabling.id &&
    patched.patch?.disabled === true
      ? update.error
      : null;

  return (
    <>
      <PageHeader title="Users" />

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
        title="Turn off this account?"
        message={
          <>
            Turn off <span className="font-medium">{disabling?.email}</span>? Their sessions end
            immediately, and they cannot sign in until you turn it on again.
          </>
        }
        confirmLabel="Turn off account"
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
        <div className="mb-2.5">
          <ErrorNote title="Could not update the account" error={update.error} />
        </div>
      ) : null}

      <QueryContent query={users} label="accounts">
        <TileGrid>
          <HeroTile
            tone="blue"
            title={people.length === 1 ? "1 person" : `${people.length} people`}
            detail="They can sign in to this dashboard. API keys for your apps are separate."
            art={<PeopleArt />}
          >
            <button type="button" className={HERO_PRIMARY} onClick={() => setInviting(true)}>
              <Plus size={18} aria-hidden />
              Invite someone
            </button>
          </HeroTile>
          <Tile title="Invitations" span="col-span-12 min-[1180px]:col-span-4">
            <QueryContent query={invites} label="invitations">
              {invites.data?.length ? (
                <ul className="grid grid-cols-1 gap-3">
                  {invites.data.map((invite) => (
                    <li key={invite.id} className="flex items-center gap-3">
                      <div className="min-w-0 flex-1">
                        <p className="truncate text-body font-medium" title={invite.email}>{invite.email}</p>
                        <p className="text-small text-muted tnum">{roleLabel(invite.role)}, expires {when(invite.expires_at)}</p>
                      </div>
                      <Button
                        variant="secondary"
                        disabled={revoke.isPending}
                        onClick={() => {
                          revoke.reset();
                          setRevoking(invite);
                        }}
                      >
                        Revoke
                      </Button>
                    </li>
                  ))}
                </ul>
              ) : (
                <p className="text-body text-muted">No one is waiting to join. An invitation link works once and lasts 7 days.</p>
              )}
            </QueryContent>
          </Tile>
          <Tile title="People">
            <ul className="grid grid-cols-1 gap-5">
              {people.map((user) => (
                <li key={user.id} className="flex flex-wrap items-center gap-x-4 gap-y-3">
                  <span aria-hidden className="grid size-[38px] shrink-0 place-items-center rounded-xl bg-tile-blue text-body font-bold text-tile-ink">
                    {user.name.charAt(0).toUpperCase()}
                  </span>
                  <div className="min-w-0 flex-1 basis-[180px]">
                    <p className="flex items-center gap-2 text-body font-medium">
                      <span className="truncate">{user.name}</span>
                      {user.id === myId ? <Badge tone="neutral">You</Badge> : null}
                      {user.disabled ? <Badge tone="warn">Turned off</Badge> : null}
                    </p>
                    <p className="truncate text-small text-muted" title={user.email}>{user.email}</p>
                  </div>
                  <p className="text-small text-muted tnum sm:w-[190px]">
                    {user.last_sign_in_at ? `Signed in ${when(user.last_sign_in_at)}` : "Never signed in"}
                  </p>
                  {user.is_owner ? (
                    <p className="text-body font-medium lg:w-[330px]">Owner</p>
                  ) : (
                    <div className="flex flex-wrap items-center gap-2 lg:w-[330px]">
                      <div className="w-[130px]">
                        <Select
                          className="h-11"
                          value={user.role}
                          onChange={(role) => update.mutate({ id: user.id, patch: { role: role as UserRole } })}
                          ariaLabel={`role for ${user.email}`}
                          disabled={update.isPending}
                        >
                          {ROLES.map((role) => (
                            <option key={role.id} value={role.id}>
                              {role.label}
                            </option>
                          ))}
                        </Select>
                      </div>
                      {user.disabled ? (
                        <Button variant="secondary" disabled={update.isPending} onClick={() => update.mutate({ id: user.id, patch: { disabled: false } })}>
                          Turn on
                        </Button>
                      ) : user.id !== myId ? (
                        <Button
                          variant="secondary"
                          disabled={update.isPending}
                          onClick={() => {
                            update.reset();
                            setDisabling(user);
                          }}
                        >
                          Turn off
                        </Button>
                      ) : null}
                      <Button
                        variant="danger"
                        onClick={() => {
                          remove.reset();
                          setRemoving(user);
                        }}
                      >
                        Remove
                      </Button>
                    </div>
                  )}
                </li>
              ))}
            </ul>
          </Tile>
        </TileGrid>
      </QueryContent>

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
          const base = import.meta.env.BASE_URL.replace(/\/$/, "");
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
        <Field label="Email" hint="Sign-up is invite-only; this address is fixed on the invitation.">
          <Input size="lg" value={email} onChange={setEmail} ariaLabel="invite email" disabled={created} />
        </Field>
        <Field label="Role" hint="Roles can be changed later from this page.">
          <Select
            className="h-11"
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
              Send this to {email.trim()}. It signs them in once and is not shown again.
            </span>
            <CopyChip value={link} label="invite link" className="w-full" />
          </div>
        ) : null}
        {failure ? <ErrorNote error={failure} /> : null}
      </form>
    </Modal>
  );
}
