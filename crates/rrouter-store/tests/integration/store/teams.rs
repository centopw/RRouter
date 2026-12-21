use super::{creds, rt, TempDir};
use rrouter_store::{BudgetWindow, ConnectionScope, Store};
use uuid::Uuid;

fn owned_connection(
    store: &Store,
    provider: &str,
    team: Option<Uuid>,
    token: &str,
) -> rrouter_store::Connection {
    rt().block_on(store.create_connection_owned(
        provider,
        "api_key",
        creds(token),
        None,
        team,
        None,
    ))
    .expect("connection")
}

#[test]
fn connection_scope_global_sees_shared_and_team_owned_accounts() {
    let dir = TempDir::new("conn-scope-global");
    let store = dir.store();
    let team = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("team");
    let shared = owned_connection(&store, "openai", None, "shared");
    let owned = owned_connection(&store, "claude", Some(team.id), "owned");

    assert_eq!(shared.team_id, None, "an unowned account is shared");
    assert_eq!(owned.team_id, Some(team.id), "the insert keeps its owner");
    assert_eq!(owned.owner_user_id, None);

    let all = rt().block_on(store.list_connections(None)).expect("list");
    assert_eq!(all.len(), 2, "global sees both accounts");
    let scoped = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Global, None))
        .expect("scoped list");
    assert_eq!(scoped.len(), 2, "Global is the admin/reporting view");
    let reread = rt()
        .block_on(store.get_connection(owned.id))
        .expect("read")
        .expect("row");
    assert_eq!(
        reread.team_id,
        Some(team.id),
        "team survives the read mapping"
    );
}

#[test]
fn connection_scope_team_isolates_tenants() {
    let dir = TempDir::new("conn-scope-team");
    let store = dir.store();
    let alpha = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("alpha");
    let beta = rt()
        .block_on(store.create_team("beta", 0, 0, BudgetWindow::Total))
        .expect("beta");
    let alpha_conn = owned_connection(&store, "openai", Some(alpha.id), "a");
    let beta_conn = owned_connection(&store, "openai", Some(beta.id), "b");
    let _shared = owned_connection(&store, "openai", None, "shared");

    let alpha_view = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Team(alpha.id), None))
        .expect("alpha");
    assert_eq!(
        alpha_view.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![alpha_conn.id],
        "alpha sees its own account and neither beta's nor the shared one"
    );
    let beta_view = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Team(beta.id), None))
        .expect("beta");
    assert_eq!(
        beta_view.iter().map(|c| c.id).collect::<Vec<_>>(),
        vec![beta_conn.id]
    );

    let alpha_claude = rt()
        .block_on(store.list_connections_scoped(ConnectionScope::Team(alpha.id), Some("claude")))
        .expect("alpha/claude");
    assert!(alpha_claude.is_empty());
    assert_eq!(
        rt().block_on(
            store.list_connections_scoped(ConnectionScope::Team(alpha.id), Some("openai"))
        )
        .expect("alpha/openai")
        .len(),
        1
    );
}

#[test]
fn connection_owner_can_be_reassigned_and_cleared() {
    let dir = TempDir::new("conn-scope-update");
    let store = dir.store();
    let team = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("team");
    let user = Uuid::new_v4();
    let conn = owned_connection(&store, "openai", None, "k");

    rt().block_on(store.set_connection_owner(conn.id, Some(team.id), Some(user)))
        .expect("assign");
    let read = rt()
        .block_on(store.get_connection(conn.id))
        .expect("read")
        .expect("row");
    assert_eq!(read.team_id, Some(team.id));
    assert_eq!(read.owner_user_id, Some(user), "attribution is stored");
    assert_eq!(
        rt().block_on(store.list_connections_scoped(ConnectionScope::Team(team.id), None))
            .expect("team view")
            .len(),
        1
    );

    rt().block_on(store.set_connection_owner(conn.id, None, None))
        .expect("clear");
    let read = rt()
        .block_on(store.get_connection(conn.id))
        .expect("read")
        .expect("row");
    assert_eq!(read.team_id, None, "cleared to shared/instance-wide");
    assert_eq!(read.owner_user_id, None);
    assert!(
        rt().block_on(store.list_connections_scoped(ConnectionScope::Team(team.id), None))
            .expect("team view")
            .is_empty(),
        "a cleared account leaves the team view"
    );

    let missing = rt().block_on(store.set_connection_owner(conn.id, Some(Uuid::new_v4()), None));
    assert!(
        missing.is_err(),
        "a connection cannot point at a missing team"
    );
}

#[test]
fn deleting_a_team_releases_its_provider_accounts() {
    let dir = TempDir::new("conn-scope-delete");
    let store = dir.store();
    let team = rt()
        .block_on(store.create_team("alpha", 0, 0, BudgetWindow::Total))
        .expect("team");
    let conn = owned_connection(&store, "openai", Some(team.id), "k");

    assert!(rt().block_on(store.delete_team(team.id)).expect("delete"));
    let read = rt()
        .block_on(store.get_connection(conn.id))
        .expect("read")
        .expect("the account survives");
    assert_eq!(read.team_id, None, "released to shared/instance-wide");
    assert_eq!(
        rt().block_on(store.list_connections(None))
            .expect("global")
            .len(),
        1
    );
}

#[test]
fn team_member_counts_batches_memberships_on_the_read_pool() {
    let dir = TempDir::new("team-member-counts");
    let store = dir.store();
    let rt = rt();
    rt.block_on(async {
        let empty = store.team_member_counts().await.expect("empty counts");
        assert!(empty.is_empty());

        let alpha = store
            .create_team("alpha", 0, 0, BudgetWindow::Total)
            .await
            .expect("alpha");
        let beta = store
            .create_team("beta", 0, 0, BudgetWindow::Daily)
            .await
            .expect("beta");
        let gamma = store
            .create_team("gamma", 0, 0, BudgetWindow::Weekly)
            .await
            .expect("gamma");

        let u1 = store
            .create_user(
                "One",
                "one@example.com",
                "hash",
                rrouter_store::UserRole::Member,
                false,
            )
            .await
            .expect("u1");
        let u2 = store
            .create_user(
                "Two",
                "two@example.com",
                "hash",
                rrouter_store::UserRole::Member,
                false,
            )
            .await
            .expect("u2");

        store
            .add_team_member(alpha.id, u1.id, rrouter_store::TeamRole::TeamAdmin)
            .await
            .expect("m1");
        store
            .add_team_member(alpha.id, u2.id, rrouter_store::TeamRole::Member)
            .await
            .expect("m2");
        store
            .add_team_member(beta.id, u1.id, rrouter_store::TeamRole::Viewer)
            .await
            .expect("m3");

        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let writer_store = store.clone();
        let holder = std::thread::spawn(move || {
            let _guard = writer_store.lock_writer_for_test();
            locked_tx.send(()).expect("signal locked");
            release_rx.recv().expect("wait release");
        });
        locked_rx.recv().expect("writer locked");

        let w0 = store.write_query_count();
        let r0 = store.read_query_count();
        let counts = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            store.team_member_counts(),
        )
        .await
        .expect("team_member_counts must not block on writer lock")
        .expect("counts");
        let members = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            store.team_members(alpha.id),
        )
        .await
        .expect("team_members must not block on writer lock")
        .expect("members");
        assert_eq!(store.write_query_count(), w0);
        assert_eq!(store.read_query_count() - r0, 2);

        release_tx.send(()).expect("release");
        holder.join().expect("join");

        assert_eq!(counts.get(&alpha.id), Some(&2));
        assert_eq!(counts.get(&beta.id), Some(&1));
        assert_eq!(counts.get(&gamma.id), None);
        assert_eq!(members.len(), 2);

        assert!(store
            .remove_team_member(alpha.id, u2.id)
            .await
            .expect("remove"));
        let after = store.team_member_counts().await.expect("after");
        assert_eq!(after.get(&alpha.id), Some(&1));
    });
}
