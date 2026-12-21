use super::{query, rt, TempDir};
use rrouter_store::{AttemptRecord, Store, UsageQuery, UsageRecord};
use uuid::Uuid;

#[test]
fn usage_model_columns_are_stored_folded() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let mut row = rrouter_store::UsageRecord {
            id: None,
            ts: 1,
            request_id: None,
            trace_id: None,
            provider: "openai".into(),
            model: "  DeepSeek-V4.1-Flash-1017 ".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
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
            requested_model: Some("Main  Combo".into()),
            finish_reason: None,
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        };
        s.record_usage(&row).await.expect("record");
        let events = s
            .recent_usage(&rrouter_store::UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
            .expect("usage");
        assert_eq!(events[0].model, "deepseek-v4.1-flash-1017");
        assert_eq!(events[0].requested_model.as_deref(), Some("main combo"));

        row.ts = 2;
        row.model = "openai/gpt-4.1".into();
        row.requested_model = None;
        s.record_usage(&row).await.expect("record again");
        let events = s
            .recent_usage(&rrouter_store::UsageQuery {
                limit: 5,
                ..Default::default()
            })
            .await
            .expect("usage");
        assert_eq!(events[0].model, "openai/gpt-4.1");
        assert_eq!(events[0].requested_model, None);
    });
}

#[test]
fn usage_records_summary_and_recent_order() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let conn_id = Uuid::new_v4();
    let rec =
        |ts: i64, provider: &str, model: &str, inp: u32, out: u32, ms: u32, st: u16| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::from_u128(ts as u128)),
            trace_id: None,
            provider: provider.to_string(),
            model: model.to_string(),
            connection_id: Some(conn_id),
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: None,
            cost_micros: 0,
            input_tokens: inp,
            output_tokens: out,
            cache_read_tokens: if ts == 100 { 900 } else { 0 },
            cache_write_tokens: if ts == 100 { 100 } else { 0 },
            latency_ms: ms,
            ttft_ms: if st == 200 { ms / 2 } else { 0 },
            upstream_ms: 0,
            status: st,
            streamed: true,
            error: (st >= 400).then(|| "upstream 429".to_string()),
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
        s.record_usage(&rec(100, "claude", "sonnet", 10, 20, 100, 200))
            .await
            .expect("r1");
        s.record_usage(&rec(300, "claude", "sonnet", 30, 40, 300, 200))
            .await
            .expect("r2");
        s.record_usage(&rec(200, "claude", "sonnet", 0, 0, 200, 429))
            .await
            .expect("r3");
        s.record_usage(&rec(400, "groq", "llama", 5, 5, 400, 200))
            .await
            .expect("r4");

        let recent = s.recent_usage(&query(3)).await.expect("recent");
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].ts, 400, "newest first");
        assert_eq!(recent[1].ts, 300);
        assert_eq!(recent[2].ts, 200);
        assert_eq!(recent[2].status, 429);
        assert!(recent[2].streamed);
        assert_eq!(recent[2].error.as_deref(), Some("upstream 429"));
        assert_eq!(recent[0].connection_id, Some(conn_id));
        let cached = s
            .recent_usage(&query(4))
            .await
            .expect("recent all")
            .into_iter()
            .find(|r| r.ts == 100)
            .expect("row 100");
        assert_eq!(cached.cache_read_tokens, 900);
        assert_eq!(cached.cache_write_tokens, 100);
        assert_eq!(cached.ttft_ms, 50, "first-output time round-trips");

        let sum = s.usage_summary(None).await.expect("summary");
        assert_eq!(sum.len(), 2);
        let claude = &sum[0];
        assert_eq!(
            (claude.provider.as_str(), claude.model.as_str()),
            ("claude", "sonnet")
        );
        assert_eq!(claude.requests, 3);
        assert_eq!(claude.errors, 1, "status >= 400 counts as an error");
        assert_eq!(claude.input_tokens, 40);
        assert_eq!(claude.output_tokens, 60);
        assert_eq!(claude.cache_read_tokens, 900);
        assert_eq!(claude.cache_write_tokens, 100);
        assert_eq!(claude.avg_latency_ms, 200, "(100+300+200)/3");
        let groq = &sum[1];
        assert_eq!(
            (groq.requests, groq.errors, groq.avg_latency_ms),
            (1, 0, 400)
        );

        let recent_only = s.usage_summary(Some(250)).await.expect("scoped");
        assert_eq!(recent_only.len(), 2);
        assert_eq!(recent_only[0].requests, 1, "claude rows at 300 only");
        assert_eq!(recent_only[1].requests, 1, "groq row at 400 only");

        let newest = &recent[0];
        assert!(
            newest.id.is_some(),
            "usage ids are exposed for the request log"
        );
        assert_eq!(newest.endpoint.as_deref(), Some("/v1/chat/completions"));
        assert_eq!(
            cached.request_id,
            Some(Uuid::from_u128(100)),
            "the request id the client saw round-trips"
        );

        let by_model = s.usage_series_by_model(0, 200).await.expect("by model");
        assert_eq!(by_model.len(), 3, "claude@0, claude@200+300, groq@400");
        let claude_bucket = by_model
            .iter()
            .find(|b| b.provider == "claude" && b.start == 200)
            .expect("bucket 200");
        assert_eq!((claude_bucket.requests, claude_bucket.errors), (2, 1));
        assert_eq!(claude_bucket.input_tokens, 30);
        assert_eq!(claude_bucket.output_tokens, 40);
    });
}

#[test]
fn usage_record_keeps_request_context() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let request_id = Uuid::new_v4();
    rt().block_on(async {
        s.record_usage(&UsageRecord {
            id: None,
            ts: 1_700_000_000,
            request_id: Some(request_id),
            trace_id: Some("0123456789abcdef0123456789abcdef".into()),
            provider: "openai".into(),
            model: "gpt-4.1".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 7,
            output_tokens: 3,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 12,
            ttft_ms: 4,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: Some("my-alias".into()),
            finish_reason: Some("tool_calls".into()),
            reasoning_effort: Some("minimal".into()),
            reasoning_tokens: 2,
            session_id: Some("ses_abc123".into()),
            end_user: None,
            tag: None,
            fallback_reason: Some("quota".into()),
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        })
        .await
        .expect("record");

        let row = s
            .usage_by_request(request_id)
            .await
            .expect("lookup")
            .expect("row");
        assert_eq!(row.model, "gpt-4.1");
        assert_eq!(row.requested_model.as_deref(), Some("my-alias"));
        assert_eq!(row.finish_reason.as_deref(), Some("tool_calls"));
        assert_eq!(row.reasoning_effort.as_deref(), Some("minimal"));
        assert_eq!(row.reasoning_tokens, 2);
        assert_eq!(row.session_id.as_deref(), Some("ses_abc123"));
        assert_eq!(row.fallback_reason.as_deref(), Some("quota"));

        let recent = s.recent_usage(&query(10)).await.expect("recent");
        assert_eq!(recent[0].fallback_reason.as_deref(), Some("quota"));

        let scoped = s
            .recent_usage_in_teams(&query(10), None)
            .await
            .expect("recent in teams");
        assert_eq!(scoped[0].fallback_reason.as_deref(), Some("quota"));
    });
}

#[test]
fn attempts_round_trip_under_the_request_id() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let request_id = Uuid::new_v4();
    let first_conn = Uuid::new_v4();
    let second_conn = Uuid::new_v4();
    let key = Uuid::new_v4();
    rt().block_on(async {
        for (attempt, conn, model, status, error, latency) in [
            (
                1u32,
                first_conn,
                "gpt-4.1",
                503u16,
                Some("upstream openai returned 503: overloaded"),
                12u32,
            ),
            (2, second_conn, "gpt-4.1-mini", 200, None, 40),
        ] {
            s.record_attempt(&AttemptRecord {
                id: None,
                request_id,
                ts: 1_700_000_000 + i64::from(attempt),
                attempt,
                provider: "openai".to_string(),
                model: model.to_string(),
                connection_id: Some(conn),
                status,
                error: error.map(str::to_string),
                latency_ms: latency,
                key_id: if attempt == 2 { Some(key) } else { None },
            })
            .await
            .expect("attempt");
        }
        s.record_attempt(&AttemptRecord {
            id: None,
            request_id: Uuid::new_v4(),
            ts: 1,
            attempt: 1,
            provider: "groq".to_string(),
            model: "llama".to_string(),
            connection_id: None,
            status: 0,
            error: Some("transport failure: connection refused".to_string()),
            latency_ms: 3,
            key_id: None,
        })
        .await
        .expect("other attempt");

        let rows = s.attempts_for(request_id).await.expect("attempts");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].attempt, 1);
        assert_eq!(
            rows[0].status, 503,
            "the failing attempt keeps its upstream status"
        );
        assert_eq!(
            rows[0].error.as_deref(),
            Some("upstream openai returned 503: overloaded"),
            "the client-visible message is what the log keeps"
        );
        assert_eq!(rows[0].connection_id, Some(first_conn));
        assert_eq!(rows[0].latency_ms, 12);
        assert_eq!(rows[0].key_id, None, "anonymous traffic has no key");
        assert_eq!(rows[1].attempt, 2);
        assert_eq!(rows[1].status, 200);
        assert_eq!(rows[1].error, None);
        assert_eq!(rows[1].key_id, Some(key));
        assert_eq!(rows[1].connection_id, Some(second_conn));
        assert!(rows.iter().all(|r| r.request_id == request_id));

        s.record_usage(&UsageRecord {
            id: None,
            ts: 1_700_000_010,
            request_id: Some(request_id),
            trace_id: None,
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: Some(second_conn),
            endpoint: Some("/v1/chat/completions".to_string()),
            key_id: Some(key),
            cost_micros: 0,
            input_tokens: 7,
            output_tokens: 3,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 52,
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
        })
        .await
        .expect("usage");

        let found = s
            .usage_by_request(request_id)
            .await
            .expect("usage by request")
            .expect("row for this request");
        assert_eq!(found.request_id, Some(request_id));
        assert_eq!(found.provider, "openai");
        assert!(
            s.usage_by_request(Uuid::new_v4())
                .await
                .expect("missing")
                .is_none(),
            "an unknown request id has no usage row"
        );
    });
}

#[test]
fn prune_usage_deletes_history_older_than_the_cutoff() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    let row = |ts: i64| UsageRecord {
        id: None,
        ts,
        request_id: Some(Uuid::from_u128(ts as u128)),
        trace_id: None,
        provider: "openai".to_string(),
        model: "gpt-4.1".to_string(),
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
    };
    let attempt_request = |ts: i64| Uuid::from_u128(0xa000 + ts as u128);
    rt().block_on(async {
        for ts in [100i64, 200, 300] {
            s.record_usage(&row(ts)).await.expect("usage");
            s.record_attempt(&AttemptRecord {
                id: None,
                request_id: attempt_request(ts),
                ts,
                attempt: 1,
                provider: "openai".to_string(),
                model: "gpt-4.1".to_string(),
                connection_id: None,
                status: 200,
                error: None,
                latency_ms: 1,
                key_id: None,
            })
            .await
            .expect("attempt");
        }

        assert_eq!(s.prune_usage(200).await.expect("prune"), 1);
        assert_eq!(
            s.prune_attempts(200).await.expect("attempts"),
            1,
            "attempts are pruned by their own cutoff"
        );

        let remaining: Vec<i64> = s
            .recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage")
            .into_iter()
            .map(|r| r.ts)
            .collect();
        assert_eq!(
            remaining,
            vec![300, 200],
            "the cutoff row and newer survive"
        );
        assert!(s
            .attempts_for(attempt_request(100))
            .await
            .expect("old")
            .is_empty());
        assert_eq!(
            s.attempts_for(attempt_request(200))
                .await
                .expect("boundary")
                .len(),
            1
        );
        assert_eq!(
            s.attempts_for(attempt_request(300))
                .await
                .expect("new")
                .len(),
            1
        );

        assert_eq!(
            s.prune_usage(200).await.expect("second sweep"),
            0,
            "a repeated sweep is a no-op"
        );
        assert_eq!(s.prune_attempts(200).await.expect("attempts again"), 0);
        assert_eq!(
            s.recent_usage(&UsageQuery {
                limit: 10,
                ..Default::default()
            })
            .await
            .expect("usage")
            .len(),
            2
        );

        s.optimize().await.expect("optimize");
    });
}

#[test]
fn usage_trace_id_roundtrips_and_absent_stays_null() {
    let dir = TempDir::new("usage-trace");
    let store = dir.store();
    let traced = Uuid::new_v4();
    let untraced = Uuid::new_v4();
    let trace = "4bf92f3577b34da6a3ce929d0e0e4736";
    for (request_id, trace_id) in [(traced, Some(trace)), (untraced, None)] {
        rt().block_on(store.record_usage(&UsageRecord {
            id: None,
            ts: 1_700_000_000,
            request_id: Some(request_id),
            trace_id: trace_id.map(str::to_owned),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".to_string()),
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
        }))
        .expect("record");
    }

    let row = rt()
        .block_on(store.usage_by_request(traced))
        .expect("read")
        .expect("row");
    assert_eq!(row.trace_id.as_deref(), Some(trace));
    let row = rt()
        .block_on(store.usage_by_request(untraced))
        .expect("read")
        .expect("row");
    assert_eq!(row.trace_id, None, "no trace context means NULL");
}
