import { useEffect, useState } from "react";
import { Link } from "react-router-dom";
import { ArrowRight } from "@phosphor-icons/react";
import { Button, ErrorNote, Field, Input, PageHeader } from "../../components/ui";
import { SettingRow } from "../../components/molecules/SettingRow";
import { HeroTile, Tile, TileGrid } from "../../components/molecules/Tile";
import { useMe, useUpdateMe } from "../../lib/queries";
import { BadgeArt } from "../../components/hero-art";

export default function ProfileSettings() {
  const me = useMe();
  const update = useUpdateMe();
  const [name, setName] = useState("");
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<unknown>(null);

  useEffect(() => {
    if (me.data) setName(me.data.user.name);
  }, [me.data]);

  const user = me.data?.user;
  const sessions = me.data?.sessions ?? [];

  const saveName = () => {
    setFailure(null);
    setNotice(null);
    update.mutate(
      { name: name.trim() },
      { onSuccess: () => setNotice("Name updated."), onError: setFailure },
    );
  };

  return (
    <>
      <PageHeader title="Profile" />

      {me.isError ? (
        <div className="mb-2.5">
          <ErrorNote error={me.error} onRetry={() => void me.refetch()} />
        </div>
      ) : null}

      {user ? (
        <TileGrid>
          <HeroTile
            tone="blue"
            title={user.name}
            detail={`${user.email}. Signed in as ${user.role}.`}
            art={<BadgeArt initial={user.name.trim().slice(0, 1).toUpperCase() || "?"} />}
          />
          <Tile title="Signed-in devices" span="col-span-12 min-[1180px]:col-span-4">
            <p className="text-kpi font-bold tnum">{sessions.length}</p>
            <p className="text-small text-muted">{sessions.length === 1 ? "Only this one" : "Including this one"}</p>
            <Link to="/settings/sessions" className="mt-auto inline-flex min-h-11 items-center gap-1.5 self-start pt-2 text-body font-semibold text-accent-text">
              See and sign out devices
              <ArrowRight size={14} weight="bold" aria-hidden />
            </Link>
          </Tile>
          <Tile title="Your name" span="col-span-12 md:col-span-7">
            <Field label="Name" hint="Shown in the sidebar and next to your changes in the audit log.">
              <Input size="lg" value={name} onChange={setName} ariaLabel="display name" />
            </Field>
            <div className="mt-auto flex items-center justify-between gap-3 pt-4">
              <span role="status" className="text-small text-muted">
                {name.trim() !== user.name ? "Unsaved change" : notice ?? "Saved"}
              </span>
              <Button
                variant="primary"
                disabled={update.isPending || name.trim() === "" || name.trim() === user.name}
                onClick={saveName}
              >
                {update.isPending ? "Saving…" : "Save name"}
              </Button>
            </div>
          </Tile>
          <Tile title="Sign-in" span="col-span-12 md:col-span-5">
            <SettingRow label="Email" detail="Only an admin can change it.">
              <span className="truncate text-body font-medium">{user.email}</span>
            </SettingRow>
            <div className="mt-2.5">
              <SettingRow label="Password" detail="Changing it signs out your other devices.">
                <Link to="/settings/security" className="inline-flex min-h-11 items-center text-body font-semibold text-accent-text">Change</Link>
              </SettingRow>
            </div>
          </Tile>
        </TileGrid>
      ) : (
        <Tile>
          <p className="text-body text-muted" role="status">
            {me.isPending ? "Reading your profile…" : "Your profile could not be loaded. Try again above."}
          </p>
        </Tile>
      )}

      {failure ? (
        <div className="mt-2.5">
          <ErrorNote error={failure} title="Could not update profile" />
        </div>
      ) : null}
    </>
  );
}
