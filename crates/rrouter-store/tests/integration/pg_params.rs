use rrouter_store::{
    AuditCategory, BudgetWindow, Credentials, StatusFilter, Store, UsageAttributionQuery,
    UsageDimension, UsageQuery, UsageRecord,
};
use uuid::Uuid;

const TEST_MASTER_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn pg_url() -> Option<String> {
    std::env::var("RROUTER_TEST_POSTGRES_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
}

struct PgTest {
    url: String,
    database: String,
    admin: String,
}

impl PgTest {
    fn new() -> Option<Self> {
        std::thread::spawn(Self::create).join().ok().flatten()
    }

    fn create() -> Option<Self> {
        let admin = pg_url()?;
        let database = format!("rrouter_t_{}", Uuid::new_v4().simple());
        let mut client = postgres::Client::connect(&admin, postgres::NoTls).ok()?;
        client
            .batch_execute(&format!("CREATE DATABASE {database}"))
            .ok()?;
        let url = match admin.rfind('/') {
            Some(idx) => format!("{}/{database}", &admin[..idx]),
            None => admin.clone(),
        };
        Some(Self {
            url,
            database,
            admin,
        })
    }

    fn drop_database(self) {
        let _ = std::thread::spawn(move || Self::drop_now(&self)).join();
    }

    fn drop_now(&self) {
        let Ok(mut client) = postgres::Client::connect(&self.admin, postgres::NoTls) else {
            return;
        };
        let _ = client.batch_execute(&format!(
            "DROP DATABASE IF EXISTS {} WITH (FORCE)",
            self.database
        ));
    }
}

fn pg_test() -> Option<PgTest> {
    PgTest::new()
}

fn exact_prefix(bytes: usize, seed: u64) -> String {
    let mut text = varied_prefix(bytes, seed);
    text.truncate(bytes);
    text
}

fn varied_prefix(bytes: usize, seed: u64) -> String {
    let mut text = String::with_capacity(bytes + 32);
    let mut state: u64 = seed.max(1);
    while text.len() < bytes {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        text.push_str(&format!("{:016x}", state.wrapping_mul(31)));
        if state.is_multiple_of(5) {
            text.push('\n');
        }
    }
    text
}

fn advisory_key_parts(key: i64) -> (u32, u32) {
    ((key >> 32) as u32, (key & 0xffff_ffff) as u32)
}

fn blocked_waiters(peer: &mut postgres::Client, key: i64) -> i64 {
    let (classid, objid) = advisory_key_parts(key);
    peer.query_one(
        "SELECT COUNT(*) FROM pg_locks WHERE locktype = 'advisory' AND objsubid = 1 \
           AND classid = $1 AND objid = $2 AND NOT granted \
           AND database = (SELECT oid FROM pg_database WHERE datname = current_database())",
        &[&classid, &objid],
    )
    .expect("pg_locks")
    .get(0)
}

fn wait_until_blocked(peer: &mut postgres::Client, key: i64, at_least: i64) -> bool {
    const TURNS: usize = 5_000;
    for _ in 0..TURNS {
        if blocked_waiters(peer, key) >= at_least {
            return true;
        }
    }
    false
}

fn usage_row(ts: i64, session: Option<&str>, user: Option<&str>, tag: Option<&str>) -> UsageRecord {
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

async fn seed(store: &Store, tag: &str, key_id: Uuid) -> Vec<Uuid> {
    let mut request_ids = Vec::new();
    let mut rows = vec![
        usage_row(1_700_000_000, Some("sess-a"), Some("alice"), Some(tag)),
        usage_row(1_700_000_300, Some("sess-b"), Some("bob"), Some(tag)),
        usage_row(1_700_000_600, None, None, None),
    ];
    let mut failed = usage_row(1_700_000_900, Some("sess-a"), Some("alice"), Some(tag));
    failed.status = 500;
    failed.error = Some("upstream failed".into());
    rows.push(failed);
    for mut row in rows {
        row.key_id = Some(key_id);
        if let Some(id) = row.request_id {
            request_ids.push(id);
        }
        store.record_usage(&row).await.expect("record usage");
    }
    store.drain().await.expect("drain writer");
    request_ids
}

async fn cleanup(store: &Store, request_ids: &[Uuid], key_id: Uuid, team_id: Uuid) {
    for id in request_ids {
        if let Ok(Some(record)) = store.usage_by_request(*id).await {
            if let Some(row_id) = record.id {
                let _ = store.delete_usage(row_id).await;
            }
        }
    }
    let _ = store.delete_api_key(key_id).await;
    let _ = store.delete_team(team_id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn usage_and_audit_queries_bind_nullable_filters_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let store =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("open postgres");
    let tag = format!("pg-params-{}", Uuid::new_v4());
    let team = store
        .create_team(
            &format!("pg-params-{}-team", &tag[10..18]),
            0,
            0,
            BudgetWindow::Total,
        )
        .await
        .expect("create team");
    let (_, key) = store
        .create_api_key_for(Some("pg-params-key"), Some(team.id), None)
        .await
        .expect("create key");
    let request_ids = seed(&store, &tag, key.id).await;

    let bare = UsageQuery {
        limit: 50,
        ..Default::default()
    };
    let recent = store.recent_usage(&bare).await.expect("recent_usage bare");
    assert!(recent
        .iter()
        .any(|r| r.tag.as_deref() == Some(tag.as_str())));

    let filtered = store
        .recent_usage(&UsageQuery {
            since: Some(1_700_000_000),
            before_ts: Some(1_700_000_900),
            before_id: Some(i64::MAX),
            provider: Some("openai".into()),
            model: Some("gpt-4.1".into()),
            bare_model: Some("gpt-4.1".into()),
            key_id: Some(key.id),
            status: Some(StatusFilter::Error),
            session_id: Some("sess-a".into()),
            end_user: Some("alice".into()),
            tag: Some(tag.clone()),
            limit: 50,
        })
        .await
        .expect("recent_usage filtered");
    assert_eq!(filtered.len(), 1, "{filtered:?}");

    let success = store
        .recent_usage(&UsageQuery {
            status: Some(StatusFilter::Success),
            session_id: Some("sess-b".into()),
            tag: Some(tag.clone()),
            limit: 50,
            ..Default::default()
        })
        .await
        .expect("recent_usage success");
    assert_eq!(success.len(), 1, "{success:?}");

    let in_teams = store
        .recent_usage_in_teams(
            &UsageQuery {
                tag: Some(tag.clone()),
                limit: 50,
                ..Default::default()
            },
            Some(&[team.id]),
        )
        .await
        .expect("recent_usage_in_teams");
    assert_eq!(in_teams.len(), 3, "{in_teams:?}");

    let none_teams = store
        .recent_usage_in_teams(&bare, None)
        .await
        .expect("recent_usage_in_teams none");
    assert!(!none_teams.is_empty());

    let all_none = UsageAttributionQuery {
        group_by: UsageDimension::Session,
        ..Default::default()
    };
    let grouped = store
        .usage_attribution(&all_none, None)
        .await
        .expect("usage_attribution bare");
    assert!(!grouped.is_empty());

    let scoped = UsageAttributionQuery {
        since: Some(1_700_000_000),
        until: Some(1_700_001_000),
        session_id: Some("sess-a".into()),
        end_user: Some("alice".into()),
        tag: Some(tag.clone()),
        group_by: UsageDimension::EndUser,
        limit: 50,
    };
    let scoped_rows = store
        .usage_attribution(&scoped, Some(&[team.id]))
        .await
        .expect("usage_attribution scoped");
    assert_eq!(scoped_rows.len(), 1, "{scoped_rows:?}");
    assert_eq!(scoped_rows[0].requests, 2);

    let empty_teams = store
        .usage_attribution(&all_none, Some(&[]))
        .await
        .expect("usage_attribution empty teams");
    assert!(empty_teams.is_empty());

    let since = 1_700_000_000;
    let buckets = store.usage_series(since, 3600).await.expect("usage_series");
    assert!(!buckets.is_empty());
    let model_buckets = store
        .usage_series_by_model(since, 3600)
        .await
        .expect("usage_series_by_model");
    assert!(!model_buckets.is_empty());

    for connection in [None, Some(Uuid::new_v4())] {
        store
            .usage_series_in_teams(since, 3600, None, connection)
            .await
            .expect("usage_series_in_teams none");
        store
            .usage_series_in_teams(since, 3600, Some(&[team.id]), connection)
            .await
            .expect("usage_series_in_teams team");
        store
            .usage_series_in_teams(since, 3600, Some(&[]), connection)
            .await
            .expect("usage_series_in_teams empty");
        let series = store
            .usage_series_by_model_in_teams(since, 3600, None, connection)
            .await
            .expect("usage_series_by_model_in_teams none");
        if connection.is_none() {
            assert!(!series.is_empty());
        }
        store
            .usage_series_by_model_in_teams(since, 3600, Some(&[team.id]), connection)
            .await
            .expect("usage_series_by_model_in_teams team");
    }

    store.usage_summary(None).await.expect("usage_summary bare");
    store
        .usage_summary(Some(since))
        .await
        .expect("usage_summary since");
    store
        .usage_summary_in_teams(None, None)
        .await
        .expect("usage_summary_in_teams none");
    store
        .usage_summary_in_teams(None, Some(&[team.id]))
        .await
        .expect("usage_summary_in_teams team");

    store
        .record_audit("pg-params-test", None, None, Some(&tag))
        .await
        .expect("record audit");
    let all_events = store
        .audit_events(None, None, 20, None)
        .await
        .expect("audit bare");
    assert!(!all_events.is_empty());
    let filtered_events = store
        .audit_events(Some("pg-params-test"), None, 20, None)
        .await
        .expect("audit kind");
    assert!(!filtered_events.is_empty());
    let category_events = store
        .audit_events(None, Some(AuditCategory::Auth), 20, None)
        .await
        .expect("audit category");
    assert!(!category_events.is_empty());
    store
        .audit_events(None, None, 5, Some(i64::MAX))
        .await
        .expect("audit before");
    store
        .audit_events(Some("pg-params-test"), None, 5, Some(i64::MAX))
        .await
        .expect("audit kind before");

    let capture_id = request_ids[0];
    store
        .record_capture_request(capture_id, 1_700_000_000, None, "body", 4, false, None)
        .await
        .expect("capture without anatomy");
    let plain = store
        .capture_by_request(capture_id)
        .await
        .expect("read capture")
        .expect("capture row");
    assert!(plain.request_anatomy.is_none());

    let anatomy = r#"{"total":{"bytes":4,"tokens":1,"count":1}}"#;
    store
        .record_capture_request(
            capture_id,
            1_700_000_000,
            None,
            "body",
            4,
            false,
            Some(anatomy),
        )
        .await
        .expect("capture with anatomy");
    let captured = store
        .capture_by_request(capture_id)
        .await
        .expect("read capture")
        .expect("capture row");
    assert_eq!(captured.request_anatomy.as_deref(), Some(anatomy));

    cleanup(&store, &request_ids, key.id, team.id).await;
    db.drop_database();
}

#[test]
fn block_key_list_chunks_a_reference_list() {
    let mut refs = Vec::new();
    refs.extend_from_slice(&[1u8; 16]);
    refs.extend_from_slice(&[2u8; 16]);
    assert_eq!(block_keys(&refs), vec![vec![1u8; 16], vec![2u8; 16]]);
}

fn block_keys(refs: &[u8]) -> Vec<Vec<u8>> {
    refs.chunks(16).map(<[u8]>::to_vec).collect()
}

#[test]
fn capture_blocks_round_trip_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("open postgres");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    let nonce = Uuid::new_v4();
    let prefix = format!("{nonce}").repeat(1500);
    let body = format!("{prefix}{nonce}\"call\":1");
    let anatomy = format!("{{\"total\":1}}{nonce}{}", "e".repeat(9000));
    let response = format!("data: {nonce}\n\n{}", "r".repeat(20_000));
    let ts = 1_700_000_000;

    let deleted = Uuid::new_v4();
    let kept = Uuid::new_v4();
    let unique = Uuid::new_v4();
    rt.block_on(async {
        for rid in [deleted, kept] {
            store
                .record_capture_request(
                    rid,
                    ts,
                    Some("{\"authorization\":\"[redacted]\"}"),
                    &body,
                    body.len() as u64,
                    false,
                    Some(&anatomy),
                )
                .await
                .expect("request half");
            store
                .record_capture_response(rid, &response, response.len() as u64, false)
                .await
                .expect("response half");
        }
        let unique_body = format!("aa{}", "€".repeat(9000));
        store
            .record_capture_request(
                unique,
                ts,
                None,
                &unique_body,
                unique_body.len() as u64,
                false,
                None,
            )
            .await
            .expect("unique capture");
    });

    let captured = rt
        .block_on(store.capture_by_request(kept))
        .expect("read capture")
        .expect("capture row");
    assert_eq!(captured.request_body, body);
    assert_eq!(captured.response_body.as_deref(), Some(response.as_str()));
    assert_eq!(captured.request_anatomy.as_deref(), Some(anatomy.as_str()));
    let unique_read = rt
        .block_on(store.capture_by_request(unique))
        .expect("read unique")
        .expect("unique row");
    assert_eq!(unique_read.request_body, format!("aa{}", "€".repeat(9000)));

    let mut lists: Vec<Vec<u8>> = Vec::new();
    for rid in [deleted, kept] {
        let row = peer
            .query_one(
                "SELECT request_body_blocks, response_body_blocks, request_anatomy_blocks \
                 FROM request_captures WHERE request_id = $1",
                &[&rid.to_string()],
            )
            .expect("block lists");
        for idx in 0..3 {
            if let Some(list) = row.get::<_, Option<Vec<u8>>>(idx) {
                lists.push(list);
            }
        }
    }
    let mut hashes: Vec<Vec<u8>> = lists.iter().flat_map(|list| block_keys(list)).collect();
    hashes.sort_unstable();
    hashes.dedup();
    let block_bytes: i64 = peer
        .query_one(
            "SELECT COALESCE(SUM(length(bytes)), 0) FROM capture_blocks \
             WHERE hash = ANY($1::bytea[])",
            &[&hashes],
        )
        .expect("block bytes")
        .get(0);
    let stored = block_bytes as usize + lists.iter().map(Vec::len).sum::<usize>();
    let plain = 2 * (body.len() + anatomy.len() + response.len());
    assert!(
        stored * 4 <= plain,
        "stored {stored} of {plain} plain bytes"
    );

    let unique_hashes = block_keys(
        &peer
            .query_one(
                "SELECT request_body_blocks FROM request_captures WHERE request_id = $1",
                &[&unique.to_string()],
            )
            .expect("unique refs")
            .get::<_, Vec<u8>>(0),
    );

    rt.block_on(async {
        for rid in [deleted, unique] {
            let mut row = usage_row(ts, None, None, Some("pg-capture-blocks"));
            row.request_id = Some(rid);
            store.record_usage(&row).await.expect("usage");
        }
        store.drain().await.expect("drain");
        for rid in [deleted, unique] {
            let id = store
                .usage_by_request(rid)
                .await
                .expect("usage read")
                .expect("usage row")
                .id
                .expect("id");
            assert!(store.delete_usage(id).await.expect("delete usage"));
        }
        store.capture_sweep(None).await.expect("sweep");
    });

    let kept_again = rt
        .block_on(store.capture_by_request(kept))
        .expect("read kept capture")
        .expect("kept capture survives cleanup");
    assert_eq!(kept_again.request_body, body);
    let kept_hashes = block_keys(
        &peer
            .query_one(
                "SELECT request_body_blocks FROM request_captures WHERE request_id = $1",
                &[&kept.to_string()],
            )
            .expect("kept refs")
            .get::<_, Vec<u8>>(0),
    );
    let mut distinct = kept_hashes.clone();
    distinct.sort_unstable();
    distinct.dedup();
    let present: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM capture_blocks WHERE hash = ANY($1::bytea[])",
            &[&kept_hashes],
        )
        .expect("kept blocks")
        .get(0);
    assert_eq!(present as usize, distinct.len());
    let gone: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM capture_blocks WHERE hash = ANY($1::bytea[])",
            &[&unique_hashes],
        )
        .expect("unique blocks")
        .get(0);
    assert_eq!(gone, 0, "orphaned blocks are removed");

    rt.block_on(async {
        if let Ok(Some(record)) = store.usage_by_request(kept).await {
            if let Some(id) = record.id {
                let _ = store.delete_usage(id).await;
            }
        }
        store.capture_sweep(None).await.expect("final sweep");
    });
    db.drop_database();
}

#[test]
fn captures_survive_the_sqlite_to_postgres_export() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-export-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");

    let rid = Uuid::new_v4();
    let body = format!("{rid}\"call\":1{}", "{\"role\":\"system\"}\n".repeat(800));
    let response = format!("data: {rid}\n\n{}", "r".repeat(9000));
    let anatomy = format!("{{\"total\":2}}{rid}{}", "e".repeat(5000));
    {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        rt.block_on(async {
            sqlite
                .record_capture_request(
                    rid,
                    1_700_000_000,
                    Some("{\"authorization\":\"[redacted]\"}"),
                    &body,
                    body.len() as u64,
                    false,
                    Some(&anatomy),
                )
                .await
                .expect("request half");
            sqlite
                .record_capture_response(rid, &response, response.len() as u64, false)
                .await
                .expect("response half");
            sqlite.drain().await.expect("drain");
        });
    }

    rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
        .expect("export to postgres");

    let pg = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("pg open");
    let captured = rt
        .block_on(pg.capture_by_request(rid))
        .expect("read capture")
        .expect("capture row");
    assert_eq!(captured.request_body, body);
    assert_eq!(captured.response_body.as_deref(), Some(response.as_str()));
    assert_eq!(captured.request_anatomy.as_deref(), Some(anatomy.as_str()));
    assert_eq!(
        captured.request_headers.as_deref(),
        Some("{\"authorization\":\"[redacted]\"}")
    );

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    peer.execute(
        "DELETE FROM request_captures WHERE request_id = $1",
        &[&rid.to_string()],
    )
    .expect("cleanup capture");
    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn the_move_to_postgres_keeps_the_default_preset_layout() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-preset-move-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    let source = {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        rt.block_on(async {
            let preset = sqlite
                .default_model_preset()
                .await
                .expect("read")
                .expect("default");
            let layout = serde_json::from_value(serde_json::json!({
                "schema_version": 1,
                "auto_include_new": false,
                "items": [{ "provider": "openai", "id": "gpt-5", "position": 0 }],
            }))
            .expect("layout");
            for revision in 1..=2 {
                sqlite
                    .update_model_preset_layout(preset.id, revision, &layout, "editor")
                    .await
                    .expect("save");
            }
            sqlite
                .get_model_preset(preset.id)
                .await
                .expect("read")
                .expect("exists")
        })
    };
    assert_eq!(source.revision, 3);

    let move_over = || {
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect("move to postgres")
    };
    move_over();
    let pg = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("pg open");
    let read = || {
        rt.block_on(pg.get_model_preset(source.id))
            .expect("read")
            .expect("exists")
    };
    let moved = read();
    assert_eq!(moved.revision, source.revision);
    assert_eq!(moved.layout, source.layout);

    rt.block_on(pg.update_model_preset_layout(source.id, 3, &source.layout, "editor"))
        .expect("save on postgres");
    move_over();
    assert_eq!(
        read().revision,
        4,
        "a repeated move keeps edits made on Postgres"
    );

    drop(pg);
    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn a_wrong_master_key_is_refused_before_postgres_is_touched() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-wrong-key-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        let credentials = Credentials {
            api_key: Some("sk-guarded-by-the-key".into()),
            ..Default::default()
        };
        rt.block_on(sqlite.create_connection("openai", "api_key", credentials, Some("guarded")))
            .expect("seed connection");
    }

    let wrong = "ab".repeat(32);
    assert_ne!(wrong, TEST_MASTER_KEY);
    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(wrong.as_str()))
            .expect_err("a wrong key must be refused")
            .to_string();
    assert!(
        message.contains("1 of 1 credentials do not open with this key"),
        "{message}"
    );
    assert!(message.contains("the key is wrong"), "{message}");
    assert!(
        message.contains(sqlite_path.to_str().expect("path")),
        "{message}"
    );
    assert!(message.contains("master.key"), "{message}");
    assert!(message.contains("od -An -v -tx1"), "{message}");
    assert!(!message.contains("storage failure"), "{message}");

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    let tables: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .expect("count tables")
        .get(0);
    assert_eq!(tables, 0, "a refused key leaves Postgres untouched");

    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn a_credential_whose_bytes_do_not_authenticate_stops_the_move() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-prefix-key-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    let id = {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        let credentials = Credentials {
            api_key: Some("sk-prefix-probe".into()),
            ..Default::default()
        };
        rt.block_on(sqlite.create_connection("openai", "api_key", credentials, Some("probe")))
            .expect("seed connection")
            .id
    };
    {
        let sqlite = rusqlite::Connection::open(&sqlite_path).expect("open the sqlite file");
        let mut blob: Vec<u8> = sqlite
            .query_row(
                "SELECT data FROM connections WHERE id = ?1",
                rusqlite::params![id.to_string()],
                |row| row.get(0),
            )
            .expect("read the sealed blob");
        blob[0] = b'{';
        sqlite
            .execute(
                "UPDATE connections SET data = ?1 WHERE id = ?2",
                rusqlite::params![blob, id.to_string()],
            )
            .expect("rewrite the first byte");
    }

    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect_err("a value that does not authenticate must not be skipped")
            .to_string();
    assert!(
        message.contains("1 of 1 credentials do not open with this key"),
        "{message}"
    );
    assert!(message.contains("the key is wrong"), "{message}");

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    let tables: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .expect("count tables")
        .get(0);
    assert_eq!(tables, 0, "nothing is written to Postgres");

    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn one_damaged_credential_among_good_ones_is_named_with_the_counts() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-damaged-row-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    let (_, damaged) = {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        let create = |name: &str| {
            let credentials = Credentials {
                api_key: Some(format!("sk-{name}")),
                ..Default::default()
            };
            rt.block_on(sqlite.create_connection("openai", "api_key", credentials, Some(name)))
                .expect("seed connection")
                .id
        };
        (create("kept"), create("broken"))
    };
    {
        let sqlite = rusqlite::Connection::open(&sqlite_path).expect("open the sqlite file");
        let mut blob: Vec<u8> = sqlite
            .query_row(
                "SELECT data FROM connections WHERE id = ?1",
                rusqlite::params![damaged.to_string()],
                |row| row.get(0),
            )
            .expect("read the sealed blob");
        blob[1] ^= 0xff;
        sqlite
            .execute(
                "UPDATE connections SET data = ?1 WHERE id = ?2",
                rusqlite::params![blob, damaged.to_string()],
            )
            .expect("damage the second credential");
    }

    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect_err("a row that does not open must stop the move")
            .to_string();
    assert!(
        message.contains("1 of 2 credentials do not open with this key"),
        "{message}"
    );
    assert!(message.contains("\"broken\""), "{message}");
    assert!(message.contains(&damaged.to_string()), "{message}");
    assert!(
        message.contains("these are damaged or were saved with another key"),
        "{message}"
    );
    assert!(
        message.contains(
            "reconnecting or deleting those accounts in the old instance lets the move continue"
        ),
        "{message}"
    );
    assert!(!message.contains("the key is wrong"), "{message}");
    assert!(!message.contains("\"kept\""), "{message}");
    assert!(!message.contains("od -An -v -tx1"), "{message}");
    assert!(!message.contains("sk-kept"), "{message}");
    assert!(!message.contains("sk-broken"), "{message}");

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    let tables: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .expect("count tables")
        .get(0);
    assert_eq!(tables, 0, "nothing is written to Postgres");

    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn at_most_ten_rows_are_named_in_the_refusal() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-many-damaged-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        for index in 0..12 {
            let name = format!("damaged-{index:02}");
            let credentials = Credentials {
                api_key: Some(format!("sk-{name}")),
                ..Default::default()
            };
            rt.block_on(sqlite.create_connection("openai", "api_key", credentials, Some(&name)))
                .expect("seed connection");
        }
    }
    {
        let sqlite = rusqlite::Connection::open(&sqlite_path).expect("open the sqlite file");
        let mut statement = sqlite
            .prepare("SELECT id, data FROM connections")
            .expect("prepare the read");
        let mut rows = statement.query([]).expect("read the credentials");
        let mut blobs: Vec<(String, Vec<u8>)> = Vec::new();
        while let Some(row) = rows.next().expect("row") {
            let id: String = row.get(0).expect("id");
            let mut blob: Vec<u8> = row.get(1).expect("blob");
            blob[1] ^= 0xff;
            blobs.push((id, blob));
        }
        drop(rows);
        drop(statement);
        for (id, blob) in blobs {
            sqlite
                .execute(
                    "UPDATE connections SET data = ?1 WHERE id = ?2",
                    rusqlite::params![blob, id],
                )
                .expect("damage the credential");
        }
    }

    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect_err("damaged rows must stop the move")
            .to_string();
    assert!(
        message.contains("12 of 12 credentials do not open with this key"),
        "{message}"
    );
    assert_eq!(
        message.matches("  - connection ").count(),
        10,
        "at most ten rows are named: {message}"
    );
    assert!(message.contains("... and 2 more"), "{message}");
    assert!(message.contains("the key is wrong"), "{message}");

    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn a_credential_too_short_to_check_is_named_instead_of_being_skipped() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-short-blob-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    let id = {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        let credentials = Credentials {
            api_key: Some("sk-short-probe".into()),
            ..Default::default()
        };
        rt.block_on(sqlite.create_connection("openai", "api_key", credentials, Some("probe")))
            .expect("seed connection")
            .id
    };
    {
        let sqlite = rusqlite::Connection::open(&sqlite_path).expect("open the sqlite file");
        sqlite
            .execute(
                "UPDATE connections SET data = ?1 WHERE id = ?2",
                rusqlite::params![vec![0u8; 4], id.to_string()],
            )
            .expect("shorten the sealed blob");
    }

    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect_err("a value the key cannot check must not be skipped")
            .to_string();
    assert!(
        message.contains("too short to hold a sealed value"),
        "{message}"
    );
    assert!(message.contains(&id.to_string()), "{message}");
    assert!(
        message.contains("these are damaged or were saved with another key"),
        "{message}"
    );
    assert!(!message.contains("the key is wrong"), "{message}");
    assert!(!message.contains("storage failure"), "{message}");

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    let tables: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .expect("count tables")
        .get(0);
    assert_eq!(tables, 0, "nothing is written to Postgres");

    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn a_wrong_key_is_refused_for_a_system_key_only_source() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-system-key-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        rt.block_on(sqlite.ensure_system_api_key(rrouter_store::KeyKind::Playground, "Playground"))
            .expect("seed the sealed system key");
    }

    let wrong = "ab".repeat(32);
    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(wrong.as_str()))
            .expect_err("the sealed system key must be checked too")
            .to_string();
    assert!(
        message.contains("1 of 1 credentials do not open with this key"),
        "{message}"
    );
    assert!(message.contains("api key \"Playground\""), "{message}");
    assert!(message.contains("the key is wrong"), "{message}");

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    let tables: i64 = peer
        .query_one(
            "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .expect("count tables")
        .get(0);
    assert_eq!(tables, 0, "nothing is written to Postgres");

    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn the_original_master_key_copies_an_encrypted_credential() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-right-key-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    let id = {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        let credentials = Credentials {
            api_key: Some("sk-opened-by-the-key".into()),
            ..Default::default()
        };
        rt.block_on(sqlite.create_connection("openai", "api_key", credentials, Some("kept")))
            .expect("seed connection")
            .id
    };

    rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
        .expect("the original key migrates");

    let pg = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("pg open");
    let migrated = rt
        .block_on(pg.get_connection(id))
        .expect("read migrated connection")
        .expect("migrated connection exists");
    assert_eq!(
        migrated.credentials.api_key.as_deref(),
        Some("sk-opened-by-the-key")
    );

    rt.block_on(pg.delete_connection(id)).expect("cleanup");
    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn a_database_without_encrypted_rows_moves_with_any_valid_key() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let dir = std::env::temp_dir().join(format!("rrouter-no-creds-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let sqlite_path = dir.join("rrouter.db");
    let alias = format!("mig-no-creds-{}", Uuid::new_v4());
    {
        let sqlite =
            Store::open(&sqlite_path, Some(TEST_MASTER_KEY.to_string())).expect("sqlite open");
        rt.block_on(sqlite.upsert_alias(&alias, "openai/gpt-4o"))
            .expect("seed alias");
    }

    let other = "ab".repeat(32);
    let report =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(other.as_str()))
            .expect("no encrypted rows means no key check");
    assert!(report.total_rows >= 1, "{report:?}");

    let pg = Store::open_postgres(&db.url, Some(other), 2).expect("pg open");
    let aliases = rt.block_on(pg.list_aliases()).expect("list aliases");
    assert!(
        aliases
            .iter()
            .any(|row| row.alias == alias && row.target == "openai/gpt-4o"),
        "the alias moved"
    );

    rt.block_on(pg.delete_alias(&alias)).expect("cleanup");
    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn conversion_keeps_a_response_that_lands_first_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("open postgres");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    let rid = Uuid::new_v4();
    let ts: i64 = 1_700_000_100;
    let body = format!("{rid}\"call\":9{}", "{\"role\":\"system\"}\n".repeat(400));
    let response = format!("data: {rid}\n\n{}", "r".repeat(9_000));
    peer.execute(
        "INSERT INTO request_captures (request_id, ts, request_body, created_at, updated_at) \
         VALUES ($1, $2, $3, $2, $2)",
        &[&rid.to_string(), &ts, &body],
    )
    .expect("plain row");
    rt.block_on(async {
        store
            .record_capture_response(rid, &response, response.len() as u64, false)
            .await
            .expect("response lands before the conversion");
    });
    let mut converted = 0usize;
    while rt
        .block_on(store.convert_capture_blocks(10))
        .expect("convert")
        > 0
    {
        converted += 1;
    }
    assert!(converted > 0);
    let captured = rt
        .block_on(store.capture_by_request(rid))
        .expect("read")
        .expect("row");
    assert_eq!(captured.request_body, body);
    assert_eq!(captured.response_body.as_deref(), Some(response.as_str()));
    let refs: Option<Vec<u8>> = peer
        .query_one(
            "SELECT request_body_blocks FROM request_captures WHERE request_id = $1",
            &[&rid.to_string()],
        )
        .expect("refs")
        .get(0);
    assert!(
        refs.is_some_and(|refs| !refs.is_empty()),
        "the request half was converted from its text"
    );
    peer.execute(
        "DELETE FROM request_captures WHERE request_id = $1",
        &[&rid.to_string()],
    )
    .expect("cleanup capture");
    db.drop_database();
}

#[test]
fn a_shared_block_follows_the_last_capture_that_uses_it_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let writer =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("writer store");
    let sweeper =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("sweeper store");

    let nonce = Uuid::new_v4();
    let body = format!(
        "{nonce}\"shared\":1{}",
        "{\"role\":\"system\"}\n".repeat(800)
    );
    let ts: i64 = 1_700_000_000;
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    for rid in [a, b] {
        rt.block_on(async {
            let mut row = usage_row(ts, None, None, Some("pg-shared-block"));
            row.request_id = Some(rid);
            writer.record_usage(&row).await.expect("usage");
            writer.drain().await.expect("drain");
            writer
                .record_capture_request(rid, ts, None, &body, body.len() as u64, false, None)
                .await
                .expect("capture");
        });
    }
    let id_of = |rid: Uuid| {
        rt.block_on(writer.usage_by_request(rid))
            .expect("usage read")
            .expect("row")
            .id
            .expect("id")
    };
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");
    let blocks: i64 = peer
        .query_one("SELECT COUNT(*) FROM capture_blocks", &[])
        .expect("blocks")
        .get(0);
    assert!(blocks > 0);

    assert!(rt
        .block_on(writer.delete_usage(id_of(a)))
        .expect("delete a"));
    assert_eq!(
        rt.block_on(sweeper.capture_sweep(None))
            .expect("sweep")
            .blocks,
        0,
        "b still uses every block a shared"
    );
    let captured = rt
        .block_on(writer.capture_by_request(b))
        .expect("read")
        .expect("kept capture");
    assert_eq!(captured.request_body, body);

    assert!(rt
        .block_on(writer.delete_usage(id_of(b)))
        .expect("delete b"));
    assert_eq!(
        rt.block_on(sweeper.capture_sweep(None))
            .expect("sweep")
            .blocks,
        blocks as usize,
        "with both captures gone the shared blocks go"
    );
    let left: i64 = peer
        .query_one("SELECT COUNT(*) FROM capture_blocks", &[])
        .expect("blocks after")
        .get(0);
    assert_eq!(left, 0);
    db.drop_database();
}

#[test]
fn a_writer_and_a_sweep_take_turns_behind_the_capture_lock_on_postgres() {
    const CAPTURE_LOCK: i64 = 7_276_757_465_722;
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let writer =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("writer store");
    let sweeper =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("sweeper store");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    let ts: i64 = 1_700_000_000;
    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(800)
    );
    peer.batch_execute("BEGIN").expect("begin");
    peer.query("SELECT pg_advisory_xact_lock($1)", &[&CAPTURE_LOCK])
        .expect("hold the capture lock");

    let rid = Uuid::new_v4();
    let length = body.len() as u64;
    let (swept, written, both_blocked) = std::thread::scope(|scope| {
        let sweep = scope.spawn(|| rt.block_on(sweeper.capture_sweep(None)));
        let write = scope.spawn(|| {
            rt.block_on(writer.record_capture_request(rid, ts, None, &body, length, false, None))
        });
        let blocked = wait_until_blocked(&mut peer, CAPTURE_LOCK, 2);
        peer.batch_execute("COMMIT").expect("release the lock");
        (
            sweep.join().expect("sweep thread"),
            write.join().expect("writer thread"),
            blocked,
        )
    });
    assert!(
        both_blocked,
        "the sweep and the capture write both wait on the capture lock"
    );
    assert_eq!(swept.expect("sweep").blocks, 0, "nothing was unreferenced");
    written.expect("write");

    let captured = rt
        .block_on(writer.capture_by_request(rid))
        .expect("read")
        .expect("row");
    assert_eq!(captured.request_body, body);
    assert_eq!(
        rt.block_on(sweeper.capture_sweep(None))
            .expect("sweep")
            .blocks,
        0,
        "the blocks of the capture that waited are referenced"
    );
    let left: i64 = peer
        .query_one("SELECT COUNT(*) FROM capture_blocks", &[])
        .expect("blocks")
        .get(0);
    assert!(left > 0);
    db.drop_database();
}

#[test]
fn a_conversion_after_a_sweep_restores_the_blocks_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("store");
    let sweeper =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("sweeper store");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    let ts: i64 = 1_700_000_000;
    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(2000)
    );
    let deleted = Uuid::new_v4();
    let plain = Uuid::new_v4();
    rt.block_on(async {
        let mut row = usage_row(ts, None, None, Some("pg-turns"));
        row.request_id = Some(deleted);
        store.record_usage(&row).await.expect("usage");
        store.drain().await.expect("drain");
        store
            .record_capture_request(deleted, ts, None, &body, body.len() as u64, false, None)
            .await
            .expect("capture");
    });
    let id = rt
        .block_on(store.usage_by_request(deleted))
        .expect("usage read")
        .expect("row")
        .id
        .expect("id");
    assert!(rt.block_on(store.delete_usage(id)).expect("delete"));
    peer.execute(
        "INSERT INTO request_captures (request_id, ts, request_body, created_at, updated_at) \
         VALUES ($1, $2, $3, $2, $2)",
        &[&plain.to_string(), &ts, &body],
    )
    .expect("plain row");

    assert!(
        rt.block_on(sweeper.capture_sweep(None))
            .expect("sweep")
            .blocks
            > 0,
        "the sweep wins this order"
    );
    assert_eq!(
        rt.block_on(store.convert_capture_blocks(10))
            .expect("convert"),
        1
    );
    assert_eq!(
        rt.block_on(sweeper.capture_sweep(None))
            .expect("sweep")
            .blocks,
        0,
        "the converted capture references what it stores"
    );
    let captured = rt
        .block_on(store.capture_by_request(plain))
        .expect("read")
        .expect("row");
    assert_eq!(captured.request_body, body);
    db.drop_database();
}

#[test]
fn a_delete_and_a_write_of_one_capture_never_deadlock_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let writer =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("writer");
    let deleter =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("deleter");
    let ts: i64 = 1_700_000_800;
    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(2000)
    );

    for round in 0..25 {
        let rid = Uuid::new_v4();
        rt.block_on(async {
            let mut row = usage_row(ts, None, None, Some("pg-turns"));
            row.request_id = Some(rid);
            writer.record_usage(&row).await.expect("usage");
            writer.drain().await.expect("drain");
            writer
                .record_capture_request(rid, ts, None, &body, body.len() as u64, false, None)
                .await
                .expect("capture");
        });
        let id = rt
            .block_on(writer.usage_by_request(rid))
            .expect("usage read")
            .expect("row")
            .id
            .expect("id");
        let (responded, deleted) = std::thread::scope(|scope| {
            let respond = scope.spawn(|| {
                rt.block_on(writer.record_capture_response(rid, &body, body.len() as u64, false))
            });
            let delete = scope.spawn(|| rt.block_on(deleter.delete_usage(id)));
            (
                respond.join().expect("writer thread"),
                delete.join().expect("deleter thread"),
            )
        });
        responded.unwrap_or_else(|e| panic!("round {round}: the late response failed: {e}"));
        deleted.unwrap_or_else(|e| panic!("round {round}: the delete failed: {e}"));
    }
    db.drop_database();
}

#[test]
fn a_row_deleted_while_the_converter_waits_leaves_no_blocks_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    use sha2::{Digest, Sha256};

    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("store");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    let ts: i64 = 1_700_000_000;
    let rid = Uuid::new_v4();
    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(2000)
    );
    peer.execute(
        "INSERT INTO request_captures (request_id, ts, request_body, created_at, updated_at) \
         VALUES ($1, $2, $3, $2, $2)",
        &[&rid.to_string(), &ts, &body],
    )
    .expect("plain row");

    let digest = Sha256::digest(rid.to_string().as_bytes());
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    let key = (1_i64 << 48) | (i64::from_be_bytes(head) & ((1_i64 << 48) - 1));
    peer.batch_execute("BEGIN").expect("begin");
    peer.query("SELECT pg_advisory_xact_lock($1)", &[&key])
        .expect("hold the row lock");

    let (converted, blocked) = std::thread::scope(|scope| {
        let convert = scope.spawn(|| rt.block_on(store.convert_capture_blocks(5)));
        let blocked = wait_until_blocked(&mut peer, key, 1);
        peer.execute(
            "DELETE FROM request_captures WHERE request_id = $1",
            &[&rid.to_string()],
        )
        .expect("delete the row");
        peer.batch_execute("COMMIT").expect("release the row lock");
        (convert.join().expect("converter thread"), blocked)
    });
    assert!(
        blocked,
        "the converter waits for the row lock before it re-reads the row"
    );
    assert_eq!(
        converted.expect("convert"),
        0,
        "a row that is gone is not converted"
    );
    let blocks: i64 = peer
        .query_one("SELECT COUNT(*) FROM capture_blocks", &[])
        .expect("blocks")
        .get(0);
    assert_eq!(blocks, 0, "no block is stored for a row that vanished");
    db.drop_database();
}

#[test]
fn prune_and_a_write_take_turns_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let writer =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("writer");
    let pruner =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("pruner");
    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(2000)
    );
    let ts: i64 = 1_700_000_600;
    let cutoff = ts + 100;
    let write = |rid: Uuid, at: i64| {
        rt.block_on(writer.record_capture_request(
            rid,
            at,
            None,
            &body,
            body.len() as u64,
            false,
            None,
        ))
        .expect("capture");
    };

    let first = Uuid::new_v4();
    write(first, ts);
    let swept = rt
        .block_on(pruner.capture_sweep(Some(cutoff)))
        .expect("sweep");
    assert_eq!(swept.captures, 1, "the capture older than the cutoff goes");
    assert!(swept.blocks > 0, "its blocks go in the same transaction");
    let second = Uuid::new_v4();
    write(second, ts + 200);
    let captured = rt
        .block_on(writer.capture_by_request(second))
        .expect("read")
        .expect("row");
    assert_eq!(captured.request_body, body);

    let third = Uuid::new_v4();
    write(third, cutoff + 300);
    let swept = rt
        .block_on(pruner.capture_sweep(Some(cutoff)))
        .expect("sweep");
    assert_eq!(
        swept.captures, 0,
        "a capture written at or after the cutoff is kept"
    );
    assert_eq!(swept.blocks, 0, "and its blocks stay");
    let captured = rt
        .block_on(writer.capture_by_request(third))
        .expect("read")
        .expect("row");
    assert_eq!(captured.request_body, body);
    db.drop_database();
}

#[test]
fn capture_writes_do_not_starve_the_pool_behind_the_sweep_on_postgres() {
    const CAPTURE_LOCK: i64 = 7_276_757_465_722;
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("store");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    peer.batch_execute("BEGIN").expect("begin");
    peer.query("SELECT pg_advisory_xact_lock($1)", &[&CAPTURE_LOCK])
        .expect("hold the capture lock");

    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(2000)
    );
    let ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
    let length = body.len() as u64;
    let ts: i64 = 1_700_000_000;
    let (writers, waiting, read_finished) = std::thread::scope(|scope| {
        let handles: Vec<_> = ids
            .iter()
            .map(|id| {
                let store = &store;
                let body = body.as_str();
                let rt = &rt;
                scope.spawn(move || {
                    rt.block_on(
                        store.record_capture_request(*id, ts, None, body, length, false, None),
                    )
                })
            })
            .collect();

        let waiting = wait_until_blocked(&mut peer, CAPTURE_LOCK, 1);

        let reader = {
            let store = &store;
            let rt = &rt;
            scope.spawn(move || rt.block_on(store.get_kv_setting("probe")))
        };
        let mut read_finished = false;
        for _ in 0..5_000 {
            if reader.is_finished() {
                read_finished = true;
                break;
            }
            blocked_waiters(&mut peer, CAPTURE_LOCK);
        }

        peer.batch_execute("COMMIT").expect("release the lock");
        let read = reader.join().expect("reader thread");
        let writers: Vec<_> = handles
            .into_iter()
            .map(|handle| handle.join().expect("writer thread"))
            .collect();
        read.expect("the ordinary read");
        (writers, waiting, read_finished)
    });

    assert!(waiting, "no capture write reached the lock");
    assert!(
        read_finished,
        "an ordinary read must get a connection while capture writes wait"
    );
    for result in writers {
        result.expect("the capture stored after the lock was released");
    }
    for id in &ids {
        let captured = rt
            .block_on(store.capture_by_request(*id))
            .expect("read")
            .expect("capture");
        assert_eq!(captured.request_body, body);
    }
    db.drop_database();
}

#[test]
fn an_old_timestamp_writer_keeps_its_blocks_through_the_sweep_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store = Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 4).expect("store");
    let sweeper =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("sweeper");
    let old_ts: i64 = 1_700_000_000;
    let cutoff: i64 = 1_500_000_000;
    let body = format!(
        "{}{}",
        Uuid::new_v4(),
        "{\"role\":\"system\"}\n".repeat(2000)
    );
    for round in 0..20 {
        let rid = Uuid::new_v4();
        let length = body.len() as u64;
        let (written, swept) = std::thread::scope(|scope| {
            let write = scope.spawn(|| {
                rt.block_on(
                    store.record_capture_request(rid, old_ts, None, &body, length, false, None),
                )
            });
            let sweep = scope.spawn(|| rt.block_on(sweeper.capture_sweep(Some(cutoff))));
            (
                write.join().expect("writer thread"),
                sweep.join().expect("sweep thread"),
            )
        });
        written.expect("the old timestamp write");
        swept.expect("the sweep");
        let captured = rt
            .block_on(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(
            captured.request_body, body,
            "round {round}: a write with an old ts keeps its blocks through the sweep"
        );
    }
    db.drop_database();
}

#[test]
fn capture_block_storage_is_smaller_on_postgres() {
    let Some(db) = pg_test() else {
        return;
    };
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store =
        Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2).expect("open postgres");
    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("raw postgres");

    let captures = 200;
    let ts: i64 = 1_710_000_000;
    let shared = exact_prefix(56 * 1024, 0x51ed_270b);
    let bodies: Vec<String> = (0..captures)
        .map(|i| format!("{shared}{}", exact_prefix(8 * 1024, i + 1)))
        .collect();
    for (i, body) in bodies.iter().enumerate() {
        rt.block_on(store.record_capture_request(
            Uuid::new_v4(),
            ts,
            None,
            body,
            body.len() as u64,
            false,
            None,
        ))
        .expect("capture");
        assert_eq!(body.len(), 64 * 1024, "{i}");
    }
    rt.block_on(store.drain()).expect("drain");

    peer.batch_execute(
        "DROP TABLE IF EXISTS capture_plain_probe; \
         CREATE TABLE capture_plain_probe ( \
           request_id TEXT PRIMARY KEY, ts BIGINT NOT NULL, request_body TEXT NOT NULL);",
    )
    .expect("probe table");
    for (i, body) in bodies.iter().enumerate() {
        peer.execute(
            "INSERT INTO capture_plain_probe (request_id, ts, request_body) VALUES ($1, $2, $3)",
            &[&format!("probe-{i}"), &ts, body],
        )
        .expect("probe row");
    }
    for table in ["request_captures", "capture_blocks", "capture_plain_probe"] {
        peer.simple_query(&format!("VACUUM FULL {table}"))
            .expect("vacuum");
    }

    let blocked: i64 = peer
        .query_one(
            "SELECT pg_total_relation_size('request_captures') \
                  + pg_total_relation_size('capture_blocks')",
            &[],
        )
        .expect("sizes")
        .get(0);
    let plain: i64 = peer
        .query_one("SELECT pg_total_relation_size('capture_plain_probe')", &[])
        .expect("probe size")
        .get(0);
    println!(
        "capture_block_storage_is_smaller_on_postgres: {captures} captures of 64 KiB (56 KiB \
         shared start) cost {blocked} B with blocks against {plain} B plain, {}x, after VACUUM FULL \
         on both sides (request_captures + capture_blocks + indexes + toast)",
        plain / blocked.max(1)
    );
    assert!(
        blocked * 3 < plain,
        "blocks {blocked} B against plain {plain} B"
    );

    peer.execute("DROP TABLE capture_plain_probe", &[])
        .expect("drop probe");
    db.drop_database();
}

fn move_sqlite(path: &std::path::Path) {
    let rt = tokio::runtime::Runtime::new().expect("runtime");
    let store =
        Store::open(path, Some(TEST_MASTER_KEY.to_string())).expect("open the sqlite source");
    let credentials = Credentials {
        api_key: Some("sk-source".into()),
        ..Default::default()
    };
    rt.block_on(store.create_connection("openai", "api_key", credentials, Some("source")))
        .expect("seed connection");
}

fn move_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rrouter-{tag}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

#[test]
fn a_sqlite_source_from_a_newer_build_is_refused_for_the_move() {
    let Some(db) = pg_test() else {
        return;
    };
    let dir = move_dir("move-newer-source");
    let sqlite_path = dir.join("rrouter.db");
    move_sqlite(&sqlite_path);
    {
        let sqlite = rusqlite::Connection::open(&sqlite_path).expect("raw sqlite");
        sqlite
            .execute_batch(&format!(
                "PRAGMA user_version = {}",
                rrouter_store::SCHEMA_VERSION + 1
            ))
            .expect("a newer build raised the version");
    }

    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect_err("a newer source must be refused")
            .to_string();
    assert!(
        message.contains(&format!(
            "newer than this build supports ({})",
            rrouter_store::SCHEMA_VERSION
        )),
        "{message}"
    );
    assert!(
        message.contains("run it with the rrouter that upgraded the database"),
        "{message}"
    );
    assert!(
        message.contains(sqlite_path.to_str().expect("path")),
        "{message}"
    );

    let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("peer");
    let tables: i64 = peer
        .query_one(
            "SELECT count(*) FROM information_schema.tables WHERE table_schema = 'public'",
            &[],
        )
        .expect("tables")
        .get(0);
    assert_eq!(tables, 0, "the target must be untouched");
    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}

#[test]
fn a_postgres_target_from_a_newer_build_is_refused_for_the_move() {
    let Some(db) = pg_test() else {
        return;
    };
    let dir = move_dir("move-newer-target");
    let sqlite_path = dir.join("rrouter.db");
    move_sqlite(&sqlite_path);
    {
        drop(
            Store::open_postgres(&db.url, Some(TEST_MASTER_KEY.to_string()), 2)
                .expect("prepare the target"),
        );
        let mut peer = postgres::Client::connect(&db.url, postgres::NoTls).expect("peer");
        peer.execute(
            "UPDATE schema_version SET version = $1 WHERE id = 1",
            &[&(rrouter_store::SCHEMA_VERSION + 1)],
        )
        .expect("a newer build raised the version");
    }

    let message =
        rrouter_store::migrate_sqlite_to_postgres(&sqlite_path, &db.url, Some(TEST_MASTER_KEY))
            .expect_err("a newer target must be refused")
            .to_string();
    assert!(
        message.contains(&format!(
            "newer than this build supports ({})",
            rrouter_store::SCHEMA_VERSION
        )),
        "{message}"
    );
    assert!(
        message.contains("the Postgres database behind --postgres or RROUTER_DATABASE_URL"),
        "{message}"
    );
    assert!(
        message.contains("run it with the rrouter that upgraded the database"),
        "{message}"
    );
    std::fs::remove_dir_all(&dir).ok();
    db.drop_database();
}
