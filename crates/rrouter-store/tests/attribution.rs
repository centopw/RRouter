use std::path::{Path, PathBuf};

use rrouter_store::{
    ApiKeyPatch, BudgetScope, BudgetWindow, StatusFilter, Store, UsageAttributionQuery,
    UsageDimension, UsageQuery, UsageRecord,
};
use tokio::runtime::Runtime;
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "rrouter-attrib-{tag}-{}-{}",
            std::process::id(),
            Uuid::new_v4()
        ));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }

    fn db(&self) -> PathBuf {
        self.0.join("rrouter.db")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn rt() -> Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("runtime")
}

fn column_exists(conn: &rusqlite::Connection, table: &str, column: &str) -> bool {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .expect("prepare");
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .expect("columns")
        .flatten()
        .collect();
    names.iter().any(|name| name == column)
}

fn index_exists(conn: &rusqlite::Connection, table: &str, index: &str) -> bool {
    let mut stmt = conn
        .prepare(&format!("PRAGMA index_list({table})"))
        .expect("prepare");
    let names: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .expect("indexes")
        .flatten()
        .collect();
    names.iter().any(|name| name == index)
}

fn user_version(conn: &rusqlite::Connection) -> i64 {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("version")
}

fn row(ts: i64, session: Option<&str>, user: Option<&str>, tag: Option<&str>) -> UsageRecord {
    UsageRecord {
        ts,
        request_id: Some(Uuid::new_v4()),
        provider: "openai".into(),
        model: "gpt-4.1".into(),
        input_tokens: 10,
        output_tokens: 5,
        cost_micros: 100,
        latency_ms: 20,
        status: 200,
        session_id: session.map(str::to_owned),
        end_user: user.map(str::to_owned),
        tag: tag.map(str::to_owned),
        ..UsageRecord::default()
    }
}

fn open_at_previous_version(dir: &Path) -> Store {
    let store = Store::open(dir, None).expect("open at head");
    drop(store);

    let conn = rusqlite::Connection::open(dir).expect("reopen");
    conn.execute_batch(
        "INSERT INTO usage (ts, request_id, provider, model, status, input_tokens, output_tokens) \
         VALUES (1000, 'legacy-row', 'openai', 'gpt-4.1', 200, 3, 4);",
    )
    .expect("legacy usage row");
    conn.execute_batch(
        "DROP INDEX IF EXISTS idx_usage_session_ts; \
         DROP INDEX IF EXISTS idx_usage_end_user_ts; \
         DROP INDEX IF EXISTS idx_usage_tag_ts; \
         ALTER TABLE usage DROP COLUMN end_user; \
         ALTER TABLE usage DROP COLUMN tag; \
         ALTER TABLE combos DROP COLUMN tier; \
         ALTER TABLE teams DROP COLUMN allowed_models; \
         PRAGMA user_version = 52;",
    )
    .expect("rewind to v52");
    assert_eq!(user_version(&conn), 52);
    assert!(!column_exists(&conn, "usage", "end_user"));
    assert!(!column_exists(&conn, "usage", "tag"));

    Store::open(dir, None).expect("migrate to head")
}

#[test]
fn upgrades_a_v52_database_and_keeps_legacy_rows_null() {
    let dir = TempDir::new("migrate");
    let store = open_at_previous_version(&dir.db());

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    assert_eq!(user_version(&conn), rrouter_store::SCHEMA_VERSION);
    assert!(column_exists(&conn, "usage", "end_user"));
    assert!(column_exists(&conn, "usage", "tag"));
    assert!(column_exists(&conn, "combos", "tier"));
    assert!(column_exists(&conn, "teams", "allowed_models"));
    assert!(index_exists(&conn, "usage", "idx_usage_session_ts"));
    assert!(index_exists(&conn, "usage", "idx_usage_end_user_ts"));
    assert!(index_exists(&conn, "usage", "idx_usage_tag_ts"));

    let legacy: (Option<String>, Option<String>) = conn
        .query_row(
            "SELECT end_user, tag FROM usage WHERE request_id = 'legacy-row'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("legacy row survives");
    assert_eq!(legacy, (None, None));

    let att = UsageAttributionQuery {
        group_by: UsageDimension::EndUser,
        ..Default::default()
    };
    let grouped = rt()
        .block_on(store.usage_attribution(&att, None))
        .expect("group legacy rows");
    assert_eq!(grouped.len(), 1);
    assert_eq!(grouped[0].value, None);
    assert_eq!(grouped[0].requests, 1);
}

#[test]
fn writer_batch_persists_attribution_columns() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for i in 0..3 {
            store
                .record_usage(&row(1000 + i, Some("ses-1"), Some("alice"), Some("prod")))
                .await
                .expect("record");
        }
        store.drain().await.expect("drain");
        let rows = store
            .recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("recent");
        assert_eq!(rows.len(), 3);
        for r in rows {
            assert_eq!(r.session_id.as_deref(), Some("ses-1"));
            assert_eq!(r.end_user.as_deref(), Some("alice"));
            assert_eq!(r.tag.as_deref(), Some("prod"));
        }
    });
}

#[test]
fn recent_usage_filters_by_each_attribution_column() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        store
            .record_usage(&row(1000, Some("ses-a"), Some("alice"), Some("prod")))
            .await
            .expect("a");
        store
            .record_usage(&row(2000, Some("ses-b"), Some("bob"), Some("staging")))
            .await
            .expect("b");
        store
            .record_usage(&row(3000, None, None, None))
            .await
            .expect("bare");

        let by_session = store
            .recent_usage(&UsageQuery {
                session_id: Some("ses-b".into()),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("session filter");
        assert_eq!(by_session.len(), 1);
        assert_eq!(by_session[0].ts, 2000);

        let by_user = store
            .recent_usage(&UsageQuery {
                end_user: Some("alice".into()),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("user filter");
        assert_eq!(by_user.len(), 1);
        assert_eq!(by_user[0].session_id.as_deref(), Some("ses-a"));

        let by_tag = store
            .recent_usage(&UsageQuery {
                tag: Some("staging".into()),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("tag filter");
        assert_eq!(by_tag.len(), 1);
        assert_eq!(by_tag[0].end_user.as_deref(), Some("bob"));

        let combined = store
            .recent_usage(&UsageQuery {
                end_user: Some("bob".into()),
                tag: Some("prod".into()),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("combined filter");
        assert!(combined.is_empty());
    });
}

#[test]
fn attribution_groups_cost_by_dimension_over_a_time_range() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        store
            .record_usage(&row(1000, Some("ses-a"), Some("alice"), Some("prod")))
            .await
            .expect("a1");
        store
            .record_usage(&row(1500, Some("ses-a"), Some("alice"), Some("prod")))
            .await
            .expect("a2");
        store
            .record_usage(&row(2500, Some("ses-b"), Some("bob"), Some("prod")))
            .await
            .expect("b1");
        store
            .record_usage(&row(9000, Some("ses-c"), Some("carol"), Some("dev")))
            .await
            .expect("outside the range");

        let by_session = store
            .usage_attribution(
                &UsageAttributionQuery {
                    since: Some(1000),
                    until: Some(3000),
                    group_by: UsageDimension::Session,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("session grouping");
        assert_eq!(by_session.len(), 2);
        assert_eq!(by_session[0].value.as_deref(), Some("ses-a"));
        assert_eq!(by_session[0].requests, 2);
        assert_eq!(by_session[0].cost_micros, 200);
        assert_eq!(by_session[1].value.as_deref(), Some("ses-b"));
        assert_eq!(by_session[1].requests, 1);

        let by_user = store
            .usage_attribution(
                &UsageAttributionQuery {
                    since: Some(1000),
                    until: Some(3000),
                    group_by: UsageDimension::EndUser,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("user grouping");
        let alice = by_user
            .iter()
            .find(|g| g.value.as_deref() == Some("alice"))
            .expect("alice group");
        assert_eq!(alice.input_tokens, 20);
        assert_eq!(alice.output_tokens, 10);

        let by_tag = store
            .usage_attribution(
                &UsageAttributionQuery {
                    group_by: UsageDimension::Tag,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("tag grouping");
        assert_eq!(by_tag.len(), 2);
        assert_eq!(by_tag[0].value.as_deref(), Some("prod"));
        assert_eq!(by_tag[0].requests, 3);

        let scoped = store
            .usage_attribution(
                &UsageAttributionQuery {
                    end_user: Some("alice".into()),
                    group_by: UsageDimension::Tag,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("filtered grouping");
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].value.as_deref(), Some("prod"));
        assert_eq!(scoped[0].requests, 2);
    });
}

#[test]
fn attribution_grouping_honours_a_team_scope() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let team = store
            .create_team("attrib", 0, 0, BudgetWindow::Total)
            .await
            .expect("team");
        let other = store
            .create_team("other", 0, 0, BudgetWindow::Total)
            .await
            .expect("other");
        let (_, key) = store
            .create_api_key_in_team(Some("k"), Some(team.id))
            .await
            .expect("key");
        let (_, other_key) = store
            .create_api_key_in_team(Some("k2"), Some(other.id))
            .await
            .expect("key2");

        let mut mine = row(1000, Some("ses-a"), Some("alice"), Some("prod"));
        mine.key_id = Some(key.id);
        store.record_usage(&mine).await.expect("mine");
        let mut theirs = row(1000, Some("ses-a"), Some("alice"), Some("prod"));
        theirs.key_id = Some(other_key.id);
        store.record_usage(&theirs).await.expect("theirs");

        let all = store
            .usage_attribution(&UsageAttributionQuery::default(), None)
            .await
            .expect("all");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].requests, 2);

        let scoped = store
            .usage_attribution(&UsageAttributionQuery::default(), Some(&[team.id]))
            .await
            .expect("scoped");
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].requests, 1);

        let none = store
            .usage_attribution(&UsageAttributionQuery::default(), Some(&[]))
            .await
            .expect("empty scope");
        assert!(none.is_empty());
    });
}

#[test]
fn status_filter_still_applies_with_attribution_filters() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        store
            .record_usage(&row(1000, Some("ses-a"), Some("alice"), Some("prod")))
            .await
            .expect("ok");
        let mut failed = row(2000, Some("ses-a"), Some("alice"), Some("prod"));
        failed.status = 500;
        store.record_usage(&failed).await.expect("fail");

        let errors = store
            .recent_usage(&UsageQuery {
                end_user: Some("alice".into()),
                status: Some(StatusFilter::Error),
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("errors");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].ts, 2000);
    });
}

#[test]
fn budget_utilisation_reports_key_and_team_spend_against_their_windows() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let team = store
            .create_team("budgeted", 1_000, 5_000, BudgetWindow::Total)
            .await
            .expect("team");
        let (_, key) = store
            .create_api_key_in_team(Some("budgeted-key"), Some(team.id))
            .await
            .expect("key");
        store
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    budget_tokens: Some(100),
                    budget_micros: Some(1_000),
                    budget_window: Some(BudgetWindow::Total),
                    ..Default::default()
                },
            )
            .await
            .expect("patch");

        let (_, free_key) = store
            .create_api_key_in_team(Some("unbudgeted"), Some(team.id))
            .await
            .expect("free key");
        assert_eq!(free_key.budget_tokens, 0);

        for i in 0..2 {
            let mut r = row(1000 + i, None, None, None);
            r.key_id = Some(key.id);
            r.input_tokens = 30;
            r.output_tokens = 10;
            r.cost_micros = 400;
            store.record_usage(&r).await.expect("usage");
        }

        let utilisation = store.budget_utilisation().await.expect("utilisation");
        let team_row = utilisation
            .iter()
            .find(|u| u.scope == BudgetScope::Team && u.id == team.id)
            .expect("team row");
        assert_eq!(team_row.tokens_used, 80);
        assert_eq!(team_row.tokens_limit, 1_000);
        assert_eq!(team_row.cost_micros_used, 800);
        assert_eq!(team_row.cost_micros_limit, 5_000);
        assert_eq!(team_row.window_start, None);
        assert_eq!(team_row.resets_at, None);
        assert!((team_row.tokens_ratio().expect("ratio") - 0.08).abs() < 1e-9);

        let key_row = utilisation
            .iter()
            .find(|u| u.scope == BudgetScope::Key && u.id == key.id)
            .expect("key row");
        assert_eq!(key_row.team_id, Some(team.id));
        assert_eq!(key_row.name, "budgeted-key");
        assert_eq!(key_row.tokens_used, 80);
        assert_eq!(key_row.cost_micros_used, 800);
        assert!((key_row.ratio().expect("ratio") - 0.8).abs() < 1e-9);

        assert!(
            !utilisation.iter().any(|u| u.id == free_key.id),
            "keys without a budget carry no utilisation"
        );
        assert_eq!(utilisation[0].scope, BudgetScope::Key, "sorted by pressure");
    });
}

#[test]
fn budget_utilisation_stands_alone_for_an_unbudgeted_store() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let util = store.budget_utilisation().await.expect("utilisation");
        assert!(util.is_empty());
    });
}

#[test]
fn team_scoped_recent_usage_filters_by_each_attribution_column() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for (ts, session, user, tag) in [
            (1000, Some("ses-a"), Some("alice"), Some("prod")),
            (2000, Some("ses-b"), Some("bob"), Some("prod")),
            (3000, None, None, None),
        ] {
            store
                .record_usage(&row(ts, session, user, tag))
                .await
                .expect("record");
        }
        store.drain().await.expect("drain");

        let query = |session: Option<&str>, user: Option<&str>, tag: Option<&str>| UsageQuery {
            session_id: session.map(str::to_owned),
            end_user: user.map(str::to_owned),
            tag: tag.map(str::to_owned),
            limit: 10,
            ..Default::default()
        };

        let by_session = store
            .recent_usage_in_teams(&query(Some("ses-b"), None, None), None)
            .await
            .expect("by session");
        assert_eq!(by_session.len(), 1);
        assert_eq!(by_session[0].session_id.as_deref(), Some("ses-b"));

        let by_user = store
            .recent_usage_in_teams(&query(None, Some("alice"), None), None)
            .await
            .expect("by user");
        assert_eq!(by_user.len(), 1);
        assert_eq!(by_user[0].end_user.as_deref(), Some("alice"));

        let by_tag = store
            .recent_usage_in_teams(&query(None, None, Some("prod")), None)
            .await
            .expect("by tag");
        assert_eq!(by_tag.len(), 2);

        let unfiltered = store
            .recent_usage_in_teams(&query(None, None, None), None)
            .await
            .expect("unfiltered");
        assert_eq!(unfiltered.len(), 3);
    });
}
