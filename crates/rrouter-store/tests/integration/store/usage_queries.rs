use super::{query, rt};
use rrouter_store::{StatusFilter, Store, UsageQuery, UsageRecord};
use uuid::Uuid;

fn page_row(ts: i64, marker: &str) -> UsageRecord {
    UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: "claude".to_string(),
        model: marker.to_string(),
        connection_id: None,
        endpoint: None,
        key_id: None,
        cost_micros: 0,
        input_tokens: 1,
        output_tokens: 1,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 1,
        ttft_ms: 0,
        upstream_ms: 0,
        status: 200,
        streamed: false,
        error: None,
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        end_user: None,
        tag: None,
        requested_model: None,
        fallback_reason: None,
        unrouted_reason: None,
        resolved_ref: None,
        route_trail: None,
    }
}

fn walk_pages(s: &Store, limit: usize, since: Option<i64>) -> Vec<UsageRecord> {
    rt().block_on(async {
        let mut all = Vec::new();
        let mut cursor: Option<(i64, i64)> = None;
        loop {
            let (bt, bi) = match cursor {
                Some((t, i)) => (Some(t), Some(i)),
                None => (None, None),
            };
            let q = UsageQuery {
                limit,
                since,
                before_ts: bt,
                before_id: bi,
                ..Default::default()
            };
            let page = s.recent_usage(&q).await.expect("page");
            let short = page.len() < limit;
            cursor = page.last().map(|r| (r.ts, r.id.expect("id read back")));
            all.extend(page);
            if short {
                break;
            }
        }
        all
    })
}

#[test]
fn usage_cursor_pages_disjoint_and_ordered() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for (ts, m) in [(10, "a"), (20, "b"), (30, "c"), (40, "d"), (50, "e")] {
            store.record_usage(&page_row(ts, m)).await.expect("insert");
        }
        let first = store.recent_usage(&query(2)).await.expect("first");
        assert_eq!(first.iter().map(|r| r.ts).collect::<Vec<_>>(), vec![50, 40]);
        let cursor_ts = first.last().expect("row").ts;
        let cursor_id = first.last().expect("row").id.expect("id");
        let second = store
            .recent_usage(&UsageQuery {
                limit: 2,
                before_ts: Some(cursor_ts),
                before_id: Some(cursor_id),
                ..Default::default()
            })
            .await
            .expect("second");
        assert_eq!(
            second.iter().map(|r| r.ts).collect::<Vec<_>>(),
            vec![30, 20]
        );
    });
    let all = walk_pages(&store, 2, None);
    let ts: Vec<i64> = all.iter().map(|r| r.ts).collect();
    assert_eq!(ts, vec![50, 40, 30, 20, 10], "every row once, newest first");
    let mut ids: Vec<i64> = all.iter().map(|r| r.id.expect("id")).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 5, "no id repeats across pages");
}

#[test]
fn usage_cursor_equal_timestamps_neither_drop_nor_repeat() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for m in ["a", "b", "c", "d", "e"] {
            store.record_usage(&page_row(100, m)).await.expect("insert");
        }
        store
            .record_usage(&page_row(200, "newer"))
            .await
            .expect("insert");
    });
    let all = walk_pages(&store, 2, None);
    assert_eq!(all.len(), 6, "all rows returned: {all:?}");
    let mut ids: Vec<i64> = all.iter().map(|r| r.id.expect("id")).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), 6, "no row repeats across pages");
    assert_eq!(all[0].model, "newer");
    let tied: Vec<i64> = all
        .iter()
        .filter(|r| r.ts == 100)
        .map(|r| r.id.expect("id"))
        .collect();
    assert!(
        tied.windows(2).all(|w| w[0] > w[1]),
        "tied rows in id-desc order: {tied:?}"
    );
}

#[test]
fn usage_cursor_composes_with_hours_window() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for ts in [100, 200, 300, 400, 500] {
            store
                .record_usage(&page_row(ts, "x"))
                .await
                .expect("insert");
        }
        let at_400 = store
            .recent_usage(&UsageQuery {
                limit: 10,
                since: Some(400),
                ..Default::default()
            })
            .await
            .expect("400");
        let row_400 = at_400
            .iter()
            .find(|r| r.ts == 400)
            .expect("row 400")
            .id
            .expect("id");
        let page = store
            .recent_usage(&UsageQuery {
                limit: 2,
                since: Some(200),
                before_ts: Some(400),
                before_id: Some(row_400),
                ..Default::default()
            })
            .await
            .expect("page");
        assert_eq!(
            page.iter().map(|r| r.ts).collect::<Vec<_>>(),
            vec![300, 200]
        );
        let none = store
            .recent_usage(&UsageQuery {
                limit: 10,
                since: Some(600),
                before_ts: Some(600),
                ..Default::default()
            })
            .await
            .expect("none");
        assert!(none.is_empty(), "cursor and window agree on empty");
        let below = store
            .recent_usage(&UsageQuery {
                limit: 10,
                since: Some(200),
                before_ts: Some(200),
                before_id: Some(0),
                ..Default::default()
            })
            .await
            .expect("below");
        assert!(
            below.is_empty(),
            "nothing in the window is older than ts 200: {below:?}"
        );
    });
}

fn filter_row(
    ts: i64,
    provider: &str,
    model: &str,
    key: Option<Uuid>,
    status: u16,
    error: Option<&str>,
) -> UsageRecord {
    UsageRecord {
        provider: provider.to_string(),
        model: model.to_string(),
        key_id: key,
        status,
        error: error.map(str::to_string),
        ..page_row(ts, model)
    }
}

fn ts_of(s: &Store, q: &UsageQuery) -> Vec<i64> {
    rt().block_on(s.recent_usage(q))
        .expect("recent")
        .iter()
        .map(|r| r.ts)
        .collect()
}

fn walk_filtered(s: &Store, limit: usize, base: UsageQuery) -> Vec<UsageRecord> {
    rt().block_on(async {
        let mut all = Vec::new();
        let mut q = UsageQuery { limit, ..base };
        loop {
            let page = s.recent_usage(&q).await.expect("page");
            let short = page.len() < limit;
            if let Some(last) = page.last() {
                q.before_ts = Some(last.ts);
                q.before_id = last.id;
            }
            all.extend(page);
            if short {
                break;
            }
        }
        all
    })
}

#[test]
fn usage_filters_select_provider_model_key_and_status() {
    let store = Store::open_in_memory().expect("mem");
    let key = Uuid::new_v4();
    let other = Uuid::new_v4();
    rt().block_on(async {
        let rows = [
            filter_row(10, "openai", "gpt-4.1", Some(key), 200, None),
            filter_row(20, "openai", "gpt-4.1", Some(other), 500, None),
            filter_row(
                30,
                "anthropic",
                "claude",
                Some(key),
                200,
                Some("stream dropped"),
            ),
            filter_row(40, "openai", "gpt-4.1-mini", None, 200, None),
            filter_row(50, "openai", "openai/gpt-4.1", Some(key), 200, None),
        ];
        for r in &rows {
            store.record_usage(r).await.expect("insert");
        }
    });

    let openai = UsageQuery {
        provider: Some("openai".into()),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &openai), vec![50, 40, 20, 10]);
    let exact = UsageQuery {
        model: Some("gpt-4.1".into()),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &exact), vec![20, 10]);
    let both = UsageQuery {
        model: Some("openai/gpt-4.1".into()),
        bare_model: Some("gpt-4.1".into()),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &both), vec![50, 20, 10]);
    let by_key = UsageQuery {
        key_id: Some(key),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &by_key), vec![50, 30, 10]);
    let errors = UsageQuery {
        status: Some(StatusFilter::Error),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &errors), vec![30, 20]);
    let success = UsageQuery {
        status: Some(StatusFilter::Success),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &success), vec![50, 40, 10]);
    let openai_key = UsageQuery {
        provider: Some("openai".into()),
        key_id: Some(key),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &openai_key), vec![50, 10]);
    let key_error = UsageQuery {
        key_id: Some(key),
        status: Some(StatusFilter::Error),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &key_error), vec![30]);
    let openai_error = UsageQuery {
        provider: Some("openai".into()),
        status: Some(StatusFilter::Error),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &openai_error), vec![20]);
    let since_key = UsageQuery {
        since: Some(25),
        key_id: Some(key),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &since_key), vec![50, 30]);
    let model_success_key = UsageQuery {
        model: Some("gpt-4.1".into()),
        key_id: Some(key),
        status: Some(StatusFilter::Success),
        ..query(10)
    };
    assert_eq!(ts_of(&store, &model_success_key), vec![10]);
    let mismatch = UsageQuery {
        provider: Some("anthropic".into()),
        model: Some("gpt-4.1".into()),
        ..query(10)
    };
    assert!(
        ts_of(&store, &mismatch).is_empty(),
        "provider and model must agree"
    );
}

#[test]
fn usage_filters_compose_with_the_cursor() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        for (i, ts) in [100, 100, 100, 200, 200, 300, 300, 300]
            .into_iter()
            .enumerate()
        {
            let status = if i % 2 == 1 { 500 } else { 200 };
            store
                .record_usage(&filter_row(ts, "openai", "gpt-4.1", None, status, None))
                .await
                .expect("insert");
        }
    });
    let errors = UsageQuery {
        status: Some(StatusFilter::Error),
        ..query(2)
    };
    let first = rt().block_on(store.recent_usage(&errors)).expect("first");
    assert_eq!(first.len(), 2, "a full filtered page");
    let last = first.last().expect("row");
    let second = rt()
        .block_on(store.recent_usage(&UsageQuery {
            before_ts: Some(last.ts),
            before_id: last.id,
            ..errors.clone()
        }))
        .expect("second");
    assert_eq!(
        second.len(),
        2,
        "the filtered walk continues past the first page"
    );
    let first_ids: Vec<i64> = first.iter().map(|r| r.id.expect("id")).collect();
    let second_ids: Vec<i64> = second.iter().map(|r| r.id.expect("id")).collect();
    assert!(
        first_ids.iter().all(|i| !second_ids.contains(i)),
        "pages are disjoint"
    );
    assert!(
        first.iter().chain(&second).all(|r| r.status == 500),
        "every page stays filtered"
    );

    let filtered: Vec<i64> = walk_filtered(
        &store,
        2,
        UsageQuery {
            status: Some(StatusFilter::Error),
            ..Default::default()
        },
    )
    .iter()
    .map(|r| r.id.expect("id"))
    .collect();
    let oracle: Vec<i64> = walk_filtered(&store, 3, Default::default())
        .iter()
        .filter(|r| r.status == 500)
        .map(|r| r.id.expect("id"))
        .collect();
    assert_eq!(filtered, oracle, "same rows, same order");
    assert_eq!(filtered.len(), 4);
}

#[test]
fn usage_summary_by_connection_splits_and_sums() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let rec = |ts: i64, connection: Option<Uuid>, inp: u32, out: u32, st: u16| UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: "claude".to_string(),
        model: "sonnet".to_string(),
        connection_id: connection,
        endpoint: Some("/v1/messages".to_string()),
        key_id: None,
        cost_micros: 10,
        input_tokens: inp,
        output_tokens: out,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 100,
        ttft_ms: 0,
        upstream_ms: 0,
        status: st,
        streamed: false,
        error: (st >= 400).then(|| "upstream 500".to_string()),
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        end_user: None,
        tag: None,
        requested_model: None,
        fallback_reason: None,
        unrouted_reason: None,
        resolved_ref: None,
        route_trail: None,
    };
    rt().block_on(async {
        s.record_usage(&rec(100, Some(first), 10, 20, 200))
            .await
            .expect("first 1");
        s.record_usage(&rec(200, Some(first), 30, 40, 200))
            .await
            .expect("first 2");
        s.record_usage(&rec(300, Some(second), 5, 6, 200))
            .await
            .expect("second");
        s.record_usage(&rec(400, None, 7, 8, 429))
            .await
            .expect("unattributed");

        let rows = s
            .usage_summary_by_connection(None, None)
            .await
            .expect("summary by connection");
        assert_eq!(rows.len(), 3, "one row per (connection, provider, model)");

        assert_eq!(rows[0].connection_id, None);
        assert_eq!((rows[0].requests, rows[0].errors), (1, 1));
        assert_eq!((rows[0].input_tokens, rows[0].output_tokens), (7, 8));

        let first_row = rows
            .iter()
            .find(|r| r.connection_id == Some(first))
            .expect("first connection row");
        assert_eq!(first_row.provider, "claude");
        assert_eq!(first_row.model, "sonnet");
        assert_eq!(first_row.requests, 2);
        assert_eq!(first_row.errors, 0);
        assert_eq!((first_row.input_tokens, first_row.output_tokens), (40, 60));
        assert_eq!(first_row.cost_micros, 20);
        assert_eq!(first_row.avg_latency_ms, 100);

        let second_row = rows
            .iter()
            .find(|r| r.connection_id == Some(second))
            .expect("second connection row");
        assert_eq!((second_row.requests, second_row.input_tokens), (1, 5));

        let recent = s
            .usage_summary_by_connection(Some(250), None)
            .await
            .expect("since");
        assert_eq!(recent.len(), 2);
        assert!(recent.iter().all(|r| r.requests == 1));
    });
}

#[test]
fn unrouted_reasons_buckets_pre_dispatch_failures_by_reason() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let rec = |ts: i64, provider: &str, reason: Option<&str>| UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: provider.to_string(),
        model: "gpt-4.1".to_string(),
        connection_id: None,
        endpoint: Some("/v1/chat/completions".to_string()),
        key_id: None,
        cost_micros: 0,
        input_tokens: 0,
        output_tokens: 0,
        cache_read_tokens: 0,
        cache_write_tokens: 0,
        latency_ms: 1,
        ttft_ms: 0,
        upstream_ms: 0,
        status: 404,
        streamed: false,
        error: Some("no eligible upstream".to_string()),
        finish_reason: None,
        reasoning_effort: None,
        reasoning_tokens: 0,
        session_id: None,
        end_user: None,
        tag: None,
        requested_model: Some("gpt-4.1".to_string()),
        fallback_reason: None,
        unrouted_reason: reason.map(str::to_string),
        resolved_ref: None,
        route_trail: None,
    };
    rt().block_on(async {
        s.record_usage(&rec(100, "", Some("unknown_model")))
            .await
            .expect("unknown_model 1");
        s.record_usage(&rec(200, "", Some("unknown_model")))
            .await
            .expect("unknown_model 2");
        s.record_usage(&rec(300, "", Some("auth")))
            .await
            .expect("auth");
        s.record_usage(&rec(400, "", None)).await.expect("legacy");
        s.record_usage(&rec(500, "openai", None))
            .await
            .expect("served");

        let rows = s
            .unrouted_reasons_in_teams(None, None)
            .await
            .expect("breakdown");
        assert_eq!(rows.len(), 3, "rows: {rows:?}");
        let by_reason = |reason: &str| {
            rows.iter()
                .find(|r| r.reason == reason)
                .map(|r| r.requests)
                .unwrap_or(0)
        };
        assert_eq!(by_reason("unknown_model"), 2);
        assert_eq!(by_reason("auth"), 1);
        assert_eq!(by_reason("other"), 1, "legacy NULL reason folds into other");

        let unknown = rows.iter().find(|r| r.reason == "unknown_model").unwrap();
        assert_eq!(unknown.last_ts, Some(200));

        let recent = s
            .unrouted_reasons_in_teams(Some(250), None)
            .await
            .expect("since");
        assert_eq!(
            recent.iter().map(|r| r.requests).sum::<u64>(),
            2,
            "only ts>=250 rows"
        );
    });
}
