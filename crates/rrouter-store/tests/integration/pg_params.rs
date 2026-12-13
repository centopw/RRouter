use rrouter_store::{
    AuditCategory, BudgetWindow, StatusFilter, Store, UsageAttributionQuery, UsageDimension,
    UsageQuery, UsageRecord,
};
use uuid::Uuid;

const TEST_MASTER_KEY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

fn pg_url() -> Option<String> {
    std::env::var("RROUTER_TEST_POSTGRES_URL")
        .ok()
        .filter(|v| !v.trim().is_empty())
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
    let Some(url) = pg_url() else {
        return;
    };
    let store =
        Store::open_postgres(&url, Some(TEST_MASTER_KEY.to_string()), 4).expect("open postgres");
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
}
