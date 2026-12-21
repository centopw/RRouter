use super::{contains, creds, rt, TempDir};
use rrouter_store::{
    AccountQuota, BudgetWindow, Credentials, QuotaPing, QuotaPingMode, Store, KEY_FILE_NAME,
    MAX_CONNECTION_NAME,
};
use std::path::Path;
use uuid::Uuid;

#[test]
fn encryption_roundtrip_distinct_ciphertexts_and_tamper_error() {
    let dir = TempDir::new("tamper");
    let store = dir.store();

    let c = rt()
        .block_on(store.create_connection("claude", "oauth", creds("tok-A"), None))
        .expect("create");
    let got = rt()
        .block_on(store.get_connection(c.id))
        .expect("get")
        .expect("row");
    assert_eq!(got.credentials.access_token.as_deref(), Some("tok-A"));

    let blob_a = read_blob(&dir.db(), c.id);
    rt().block_on(store.merge_credentials(c.id, creds("tok-A")))
        .expect("merge");
    let blob_b = read_blob(&dir.db(), c.id);
    assert_eq!(blob_a.len(), blob_b.len(), "same plaintext length");
    assert_ne!(blob_a, blob_b, "two encryptions of one value must differ");

    flip_last_byte(&dir.db(), c.id);
    let err = rt().block_on(store.get_connection(c.id));
    assert!(err.is_err(), "tampered blob must error, got {err:?}");
    assert!(rt().block_on(store.list_connections(None)).is_err());
}

#[test]
fn key_file_is_0600_and_reused_across_opens() {
    let dir = TempDir::new("keyfile");
    {
        let s = dir.store();
        rt().block_on(s.create_connection("openai", "apikey", creds("tok"), None))
            .expect("create");
    }
    let key_path = dir.path().join(KEY_FILE_NAME);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path)
            .expect("stat key")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "key file must be created 0600");
    }
    let first = std::fs::read(&key_path).expect("read key");
    assert_eq!(first.len(), 32, "key file holds 32 raw bytes");

    {
        let s = dir.store();
        let n = rt().block_on(s.count_api_keys()).expect("count");
        assert_eq!(n, 0);
        rt().block_on(s.create_connection("openai", "apikey", creds("tok2"), None))
            .expect("create");
    }
    assert_eq!(
        std::fs::read(&key_path).expect("reread"),
        first,
        "key reused"
    );

    let bad = Store::open(&dir.db(), Some("abc123".to_string()));
    match bad {
        Err(e) => assert!(e.to_string().contains("master key"), "unexpected: {e}"),
        Ok(_) => panic!("short hex master key must be rejected"),
    }
    let hexkey = "11".repeat(32);
    let alt = TempDir::new("hexkey");
    Store::open(&alt.db(), Some(hexkey.clone())).expect("hex key");
    assert!(!alt.path().join(KEY_FILE_NAME).exists());
    let s = Store::open(&alt.db(), Some(hexkey)).expect("reopen");
    assert!(rt().block_on(s.list_connections(None)).is_ok());
}

#[test]
fn concurrent_merges_do_not_lose_updates() {
    let dir = TempDir::new("merge");
    let store = dir.store();
    let c = rt()
        .block_on(store.create_connection("claude", "oauth", Credentials::default(), None))
        .expect("create");
    let id = c.id;
    let store = &store;

    let expected_extra: Vec<String> = (9..20).map(|n| format!("field_{n}")).collect();
    rt().block_on(async {
        let setter = |i: usize, s: Store| async move {
            let mut patch = Credentials::default();
            match i {
                0 => patch.access_token = Some("AT".into()),
                1 => patch.refresh_token = Some("RT".into()),
                2 => patch.api_key = Some("AK".into()),
                3 => patch.id_token = Some("ID".into()),
                4 => patch.expires_at = Some(1_700_000_000),
                5 => patch.copilot_token = Some("CP".into()),
                6 => patch.copilot_expires_at = Some(1_700_000_100),
                7 => patch.account_label = Some("a@b.c".into()),
                8 => patch.base_url_override = Some("http://127.0.0.1:11434".into()),
                n => {
                    patch
                        .extra
                        .insert(format!("field_{n}"), serde_json::json!(n));
                }
            }
            s.merge_credentials(id, patch).await
        };

        let mut handles = Vec::with_capacity(20);
        for i in 0..20 {
            let s = store.clone();
            handles.push(tokio::spawn(setter(i, s)));
        }
        for h in handles {
            h.await.expect("task join").expect("merge");
        }
    });

    let final_row = rt()
        .block_on(store.get_connection(id))
        .expect("get")
        .expect("row");
    let k = &final_row.credentials;
    assert_eq!(k.access_token.as_deref(), Some("AT"));
    assert_eq!(k.refresh_token.as_deref(), Some("RT"));
    assert_eq!(k.api_key.as_deref(), Some("AK"));
    assert_eq!(k.id_token.as_deref(), Some("ID"));
    assert_eq!(k.expires_at, Some(1_700_000_000));
    assert_eq!(k.copilot_token.as_deref(), Some("CP"));
    assert_eq!(k.copilot_expires_at, Some(1_700_000_100));
    assert_eq!(k.account_label.as_deref(), Some("a@b.c"));
    assert_eq!(
        k.base_url_override.as_deref(),
        Some("http://127.0.0.1:11434")
    );
    assert_eq!(k.extra.len(), expected_extra.len(), "extra: {:?}", k.extra);
    for field in &expected_extra {
        assert!(k.extra.contains_key(field), "lost update on {field}");
    }
    assert_eq!(final_row.email.as_deref(), Some("a@b.c"));
}

#[test]
fn connection_weight_is_clamped_into_the_supported_range() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("openai", "api_key", creds("k"), Some("w"))
            .await
            .expect("connection");
        assert_eq!(
            c.weight, 100,
            "new connections join the weighted cycle evenly"
        );

        store
            .set_connection_weight(c.id, 0)
            .await
            .expect("clamp low");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            read.weight, 1,
            "zero would starve an account that must still serve"
        );

        store
            .set_connection_weight(c.id, 10_000)
            .await
            .expect("clamp high");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.weight, 1000);

        assert!(
            store
                .set_connection_weight(Uuid::new_v4(), 5)
                .await
                .is_err(),
            "an unknown connection is reported, not silently ignored"
        );
    });
}

#[test]
fn connection_name_is_trimmed_cleared_and_bounded() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("openai", "api_key", creds("k"), None)
            .await
            .expect("connection");
        assert_eq!(c.name, None, "an unnamed account starts without a label");

        store
            .set_connection_name(c.id, Some("  My Claude  "))
            .await
            .expect("rename");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            read.name.as_deref(),
            Some("My Claude"),
            "the value is trimmed"
        );

        store
            .set_connection_name(c.id, Some("   "))
            .await
            .expect("blank clears");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.name, None, "whitespace stores NULL, not a blank label");

        store
            .set_connection_name(c.id, Some("Team key"))
            .await
            .expect("rename");
        store
            .set_connection_name(c.id, None)
            .await
            .expect("none clears");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.name, None);

        let exact = "y".repeat(MAX_CONNECTION_NAME);
        store
            .set_connection_name(c.id, Some(&exact))
            .await
            .expect("a name at the limit is accepted");
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(read.name.as_deref(), Some(exact.as_str()));

        let long = "x".repeat(MAX_CONNECTION_NAME + 1);
        assert!(
            store.set_connection_name(c.id, Some(&long)).await.is_err(),
            "an over-long name is refused, not truncated"
        );
        let read = store
            .get_connection(c.id)
            .await
            .expect("read")
            .expect("exists");
        assert_eq!(
            read.name.as_deref(),
            Some(exact.as_str()),
            "a refused rename leaves the stored name alone"
        );

        assert!(
            store
                .set_connection_name(Uuid::new_v4(), Some("ghost"))
                .await
                .is_err(),
            "an unknown connection is reported, not silently ignored"
        );
    });
}

#[test]
fn latency_ewma_is_old_times_zero_point_eight_plus_sample_times_zero_point_two() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("openai", "api_key", creds("k"), Some("fast"))
            .await
            .expect("connection");

        store
            .record_connection_latency(c.id, 100)
            .await
            .expect("first");
        let ewma = store.connection_latencies().await.expect("latencies");
        assert_eq!(ewma.get(&c.id).copied(), Some(100.0));

        store
            .record_connection_latency(c.id, 200)
            .await
            .expect("second");
        let ewma = store.connection_latencies().await.expect("latencies");
        assert_eq!(ewma.get(&c.id).copied(), Some(120.0), "100*0.8 + 200*0.2");

        store
            .record_connection_latency(c.id, 300)
            .await
            .expect("third");
        let ewma = store.connection_latencies().await.expect("latencies");
        assert_eq!(ewma.get(&c.id).copied(), Some(156.0), "120*0.8 + 300*0.2");

        assert!(store.delete_connection(c.id).await.expect("delete"));
        assert!(store
            .connection_latencies()
            .await
            .expect("latencies")
            .is_empty());
    });
}

#[test]
fn delete_connection_removes_configuration_rows_atomically() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let c = store
            .create_connection("claude", "oauth", Credentials::default(), Some("gone"))
            .await
            .expect("connection");
        store
            .set_account_quota(&AccountQuota {
                connection_id: c.id,
                window: BudgetWindow::Daily,
                max_requests: 10,
                max_tokens: 1_000,
                max_cost_micros: 5_000,
            })
            .await
            .expect("quota");
        let mut ping = QuotaPing::defaults(c.id);
        ping.mode = QuotaPingMode::Schedule;
        store.upsert_quota_ping(&ping).await.expect("ping");
        store
            .insert_quota_ping_sample(c.id, "window-1", 42.0, None, 1)
            .await
            .expect("sample");

        assert!(store.delete_connection(c.id).await.expect("delete"));
        assert!(store.account_quotas().await.expect("quotas").is_empty());
        assert!(store.quota_pings().await.expect("pings").is_empty());
        assert!(store
            .connection_latencies()
            .await
            .expect("latencies")
            .is_empty());
        assert!(!store.delete_connection(c.id).await.expect("delete again"));
    });
}

#[test]
fn credentials_never_stored_in_plaintext() {
    let dir = TempDir::new("secret");
    let store = dir.store();
    let c = rt()
        .block_on(store.create_connection(
            "claude",
            "oauth",
            Credentials {
                access_token: Some("SECRET-XYZ".to_string()),
                refresh_token: Some("REFRESH-SECRET-ABC".to_string()),
                ..Credentials::default()
            },
            Some("acct"),
        ))
        .expect("create");
    let back = rt()
        .block_on(store.get_connection(c.id))
        .expect("get")
        .expect("row");
    assert_eq!(back.credentials.access_token.as_deref(), Some("SECRET-XYZ"));

    drop(store);
    let bytes = std::fs::read(dir.db()).expect("read db");
    assert!(
        !contains(&bytes, b"SECRET-XYZ"),
        "access_token leaked to disk"
    );
    assert!(
        !contains(&bytes, b"REFRESH-SECRET-ABC"),
        "refresh token leaked"
    );
    let key = std::fs::read(dir.path().join(KEY_FILE_NAME)).expect("key");
    assert!(!contains(&key, b"SECRET-XYZ"));
}

#[test]
fn connection_crud_status_and_list_filter() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let a = s
            .create_connection("claude", "oauth", creds("a"), Some("one"))
            .await
            .expect("a");
        let b = s
            .create_connection("groq", "apikey", creds("b"), None)
            .await
            .expect("b");
        assert!(a.is_active);
        assert_eq!(a.priority, 0);
        assert_eq!(a.backoff_level, 0);
        assert!(a.last_error.is_none());
        assert!(a.created_at > 0);

        assert_eq!(s.list_connections(None).await.expect("all").len(), 2);
        let claude = s.list_connections(Some("claude")).await.expect("filtered");
        assert_eq!(claude.len(), 1);
        assert_eq!(claude[0].id, a.id);
        assert_eq!(claude[0].name.as_deref(), Some("one"));
        assert!(s
            .list_connections(Some("nope"))
            .await
            .expect("none")
            .is_empty());

        s.update_connection_status(a.id, 2, Some("rate limited"), Some(429))
            .await
            .expect("status");
        let a2 = s.get_connection(a.id).await.expect("get").expect("row");
        assert_eq!(a2.backoff_level, 2);
        assert_eq!(a2.last_error.as_deref(), Some("rate limited"));
        assert_eq!(a2.last_error_code, Some(429));
        assert!(a2.last_error_at.is_some());
        assert!(s
            .update_connection_status(Uuid::new_v4(), 1, None, None)
            .await
            .is_err());

        s.merge_credentials(b.id, Credentials::default())
            .await
            .expect("noop merge");
        let b2 = s.get_connection(b.id).await.expect("get").expect("row");
        assert_eq!(b2.credentials.access_token.as_deref(), Some("b"));

        assert!(s.delete_connection(a.id).await.expect("del"));
        assert!(!s.delete_connection(a.id).await.expect("del again"));
        assert!(s.get_connection(a.id).await.expect("get").is_none());
    });
}

#[test]
fn a_terminated_connection_records_why_it_left_rotation() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let conn = s
            .create_connection("google-antigravity", "oauth", creds("a"), None)
            .await
            .expect("connection");
        assert_eq!(conn.refusal, None, "a fresh account has no refusal");
        assert!(conn.is_active);

        s.terminate_connection(
            conn.id,
            "account_suspended",
            Some("upstream account suspended: disabled for a terms-of-service violation"),
            Some(403),
        )
        .await
        .expect("terminate");

        let retired = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(!retired.is_active, "a terminated account leaves routing");
        assert_eq!(
            retired.refusal.as_deref(),
            Some("account_suspended"),
            "the class is stored, not inferred from is_active"
        );
        assert_eq!(retired.last_error_code, Some(403));
        assert!(
            retired
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("terms-of-service")),
            "the provider's own wording is what makes the row actionable"
        );
        assert_eq!(retired.backoff_level, 0, "a retired row needs no cooldown");
        assert_eq!(s.list_connections(None).await.expect("list").len(), 1);

        s.set_connection_active(conn.id, true)
            .await
            .expect("enable");
        let back = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(back.is_active);
        assert_eq!(back.refusal, None);

        s.set_connection_active(conn.id, false)
            .await
            .expect("disable");
        let off = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(!off.is_active);
        assert_eq!(off.refusal, None);

        assert!(s
            .terminate_connection(Uuid::new_v4(), "account_suspended", None, Some(403))
            .await
            .is_err());
    });
}

#[test]
fn a_recoverable_refusal_records_its_reason_and_keeps_routing() {
    let dir = TempDir::new("refusal-reason");
    let store = dir.store();
    let s = &store;
    rt().block_on(async {
        let conn = s
            .create_connection("google-antigravity", "oauth", creds("a"), None)
            .await
            .expect("connection");
        let reason = "upstream account needs verification: verify your account to continue";

        s.record_connection_refusal_reason(
            conn.id,
            "account_verification_required",
            Some(reason),
            Some(403),
        )
        .await
        .expect("record");

        let row = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(
            row.is_active,
            "a verification prompt is a cooldown, not a retirement"
        );
        assert_eq!(
            row.refusal, None,
            "`refusal` is the permanent verdict's column and must stay NULL"
        );
        assert_eq!(
            row.backoff_level, 0,
            "the breaker owns the cooldown; this write must not touch it"
        );
        let stored = row
            .last_error
            .as_deref()
            .expect("the reason survives a restart");
        assert!(
            stored.starts_with("account_verification_required: "),
            "the token leads, so the class is readable without `refusal`: {stored}"
        );
        assert!(
            stored.contains("verify your account to continue"),
            "the provider's own wording makes the row actionable: {stored}"
        );
        assert_eq!(row.last_error_code, Some(403));
        assert!(row.last_error_at.is_some());

        let listed = s
            .list_connections(Some("google-antigravity"))
            .await
            .expect("list");
        assert_eq!(listed.len(), 1);
        assert!(listed[0].is_active, "the account still serves the planner");

        let first = row.last_error_at;
        assert!(first.is_some(), "a fresh reason is stamped");
        {
            let raw = rusqlite::Connection::open(dir.db()).expect("raw");
            raw.execute(
                "UPDATE connections SET last_error_at = 1_000 WHERE id = ?1",
                [conn.id.to_string()],
            )
            .expect("age the refusal stamp");
        }
        s.record_connection_refusal_reason(
            conn.id,
            "account_verification_required",
            Some(reason),
            Some(403),
        )
        .await
        .expect("record again");
        let again = s.get_connection(conn.id).await.expect("get").expect("row");
        assert_eq!(
            again.last_error_at,
            Some(1_000),
            "an unchanged refusal must write nothing"
        );
        assert_eq!(
            again.last_error, row.last_error,
            "and must not pile the token up twice"
        );

        s.record_connection_refusal_reason(
            conn.id,
            "account_verification_required",
            Some("verify with a phone number"),
            Some(403),
        )
        .await
        .expect("record changed");
        let changed = s.get_connection(conn.id).await.expect("get").expect("row");
        assert!(
            changed
                .last_error
                .as_deref()
                .is_some_and(|e| e.contains("phone number")),
            "a refreshed reason replaces the old one"
        );
        assert!(changed.last_error_at >= first);
        assert!(changed.is_active, "a rewritten reason still keeps routing");

        assert!(
            s.record_connection_refusal_reason(
                Uuid::new_v4(),
                "account_verification_required",
                Some("verify your account to continue"),
                Some(403),
            )
            .await
            .is_err(),
            "an unknown row still fails like every other connection write"
        );
    });
}

fn read_blob(db: &Path, id: Uuid) -> Vec<u8> {
    let c = rusqlite::Connection::open(db).expect("open");
    c.query_row(
        "SELECT data FROM connections WHERE id = ?1",
        [id.to_string()],
        |r| r.get(0),
    )
    .expect("blob")
}

fn flip_last_byte(db: &Path, id: Uuid) {
    let mut blob = read_blob(db, id);
    let last = blob.len() - 1;
    blob[last] ^= 0x01;
    let c = rusqlite::Connection::open(db).expect("open");
    c.execute(
        "UPDATE connections SET data = ?2 WHERE id = ?1",
        rusqlite::params![id.to_string(), blob],
    )
    .expect("tamper");
}
