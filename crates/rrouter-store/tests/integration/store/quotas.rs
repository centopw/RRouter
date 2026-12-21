use super::{creds, rt, TempDir};
use rrouter_store::{window_start, AccountQuota, ApiKeyPatch, BudgetWindow, Store, UsageRecord};
use uuid::Uuid;

#[test]
fn quota_ping_config_round_trips_validates_and_samples_prune() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let id = Uuid::new_v4();
        assert!(s.quota_ping(id).await.expect("none").is_none());
        let mut ping = rrouter_store::QuotaPing::defaults(id);
        ping.mode = rrouter_store::QuotaPingMode::Smart;
        ping.anchor = "07:15".into();
        ping.timezone = "Europe/Berlin".into();
        ping.window_hours = 5.0;
        ping.slots_per_day = 4;
        ping.ping_model = Some("claude-haiku-4-5".into());
        let saved = s.upsert_quota_ping(&ping).await.expect("upsert");
        assert_eq!(saved.mode, rrouter_store::QuotaPingMode::Smart);
        assert_eq!(saved.anchor, "07:15");
        assert_eq!(saved.timezone, "Europe/Berlin");
        assert_eq!(saved.slots_per_day, 4);
        assert!(saved.updated_at > 0);
        assert_eq!(s.quota_pings().await.expect("list"), vec![saved.clone()]);

        s.record_quota_ping(id, Some(10), None, Some("slot:1"), None)
            .await
            .expect("record");
        let mut changed = saved.clone();
        changed.mode = rrouter_store::QuotaPingMode::Off;
        let changed = s.upsert_quota_ping(&changed).await.expect("update");
        assert_eq!(changed.mode, rrouter_store::QuotaPingMode::Off);
        assert_eq!(changed.last_ping_at, Some(10));
        assert_eq!(changed.last_ping_slot.as_deref(), Some("slot:1"));

        for invalid in [
            {
                let mut p = ping.clone();
                p.anchor = "9:30".into();
                p
            },
            {
                let mut p = ping.clone();
                p.window_hours = 0.4;
                p
            },
            {
                let mut p = ping.clone();
                p.slots_per_day = 5;
                p
            },
        ] {
            assert!(s.upsert_quota_ping(&invalid).await.is_err());
        }

        let now = 1_800_000_000;
        for at in [now - 31 * 86_400, now - 10] {
            s.insert_quota_ping_sample(id, "five_hour", 42.0, Some(now + 60), at)
                .await
                .expect("sample");
        }
        assert_eq!(
            s.prune_quota_ping_samples(now - 30 * 86_400)
                .await
                .expect("prune"),
            1
        );
        assert!(
            s.prune_quota_ping_samples(now - 30 * 86_400)
                .await
                .expect("again")
                == 0
        );

        s.clear_quota_ping_schedule(id).await.expect("clear");
        let cleared = s.quota_ping(id).await.expect("get").expect("row");
        assert_eq!(cleared.last_ping_slot, None);
        assert_eq!(cleared.last_ping_reset_at, None);
    });
}

#[test]
fn spend_since_counts_only_rows_inside_the_window() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, a) = s.create_api_key(Some("a")).await.expect("a");
        let rec = |key: Uuid, ts: i64, tokens: u32, micros: u64| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: None,
            endpoint: Some("/v1/messages".to_string()),
            key_id: Some(key),
            cost_micros: micros,
            input_tokens: tokens,
            output_tokens: 0,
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
        let since = 1_000;
        s.record_usage(&rec(a.id, 999, 40, 400))
            .await
            .expect("before");
        s.record_usage(&rec(a.id, 1_000, 10, 100))
            .await
            .expect("at boundary");
        s.record_usage(&rec(a.id, 2_000, 5, 50))
            .await
            .expect("inside");

        assert_eq!(
            s.api_key_spend(a.id, Some(since)).await.expect("tokens"),
            15
        );
        assert_eq!(
            s.api_key_cost_spend(a.id, Some(since))
                .await
                .expect("micros"),
            150
        );
        assert_eq!(s.api_key_spend(a.id, None).await.expect("all tokens"), 55);
        assert_eq!(
            s.api_key_cost_spend(a.id, None).await.expect("all micros"),
            550
        );

        let tokens_all = s.api_key_spend_all(Some(since)).await.expect("tokens all");
        assert_eq!(tokens_all.get(&a.id).copied(), Some(15));
        let micros_all = s
            .api_key_cost_spend_all(Some(since))
            .await
            .expect("micros all");
        assert_eq!(micros_all.get(&a.id).copied(), Some(150));
    });
}

#[test]
fn budget_window_round_trips_through_patch() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("w")).await.expect("create");
        assert_eq!(key.budget_window, rrouter_store::BudgetWindow::Total);
        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    budget_window: Some(rrouter_store::BudgetWindow::Monthly),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(patched.budget_window, rrouter_store::BudgetWindow::Monthly);
        let read = s.get_api_key(key.id).await.expect("read").expect("row");
        assert_eq!(read.budget_window, rrouter_store::BudgetWindow::Monthly);
    });
}

#[test]
fn account_quota_round_trips_and_unknown_windows_read_as_total() {
    let dir = TempDir::new("quota-crud");
    let store = dir.store();
    rt().block_on(async {
        let conn = store
            .create_connection("claude", "oauth", creds("t"), Some("acct"))
            .await
            .expect("connection");
        let quota = AccountQuota {
            connection_id: conn.id,
            window: BudgetWindow::Weekly,
            max_requests: 10,
            max_tokens: 1_000,
            max_cost_micros: 2_000,
        };
        store.set_account_quota(&quota).await.expect("set");
        assert_eq!(
            store.account_quotas().await.expect("read"),
            vec![quota.clone()]
        );

        let replaced = AccountQuota {
            window: BudgetWindow::Monthly,
            ..quota
        };
        store.set_account_quota(&replaced).await.expect("replace");
        assert_eq!(store.account_quotas().await.expect("read").len(), 1);
        assert_eq!(
            store.account_quotas().await.expect("read")[0].window,
            BudgetWindow::Monthly
        );

        store.clear_account_quota(conn.id).await.expect("clear");
        assert!(store.account_quotas().await.expect("read").is_empty());
        store
            .clear_account_quota(conn.id)
            .await
            .expect("clear is idempotent");
    });

    {
        let conn = rusqlite::Connection::open(dir.db()).expect("raw");
        conn.execute(
            "INSERT INTO account_quotas \n             (connection_id, window, max_requests, max_tokens, max_cost_micros, updated_at) \n             VALUES (?1, 'fortnight', 1, 0, 0, 1)",
            [Uuid::new_v4().to_string()],
        )
        .expect("insert unknown window");
    }
    let store = dir.store();
    let quotas = rt().block_on(store.account_quotas()).expect("read");
    assert_eq!(quotas[0].window, BudgetWindow::Total);
}

#[test]
fn account_quota_exhausts_only_on_usage_inside_its_window() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let daily = store
            .create_connection("claude", "oauth", creds("d"), Some("daily"))
            .await
            .expect("daily");
        let weekly = store
            .create_connection("claude", "oauth", creds("w"), Some("weekly"))
            .await
            .expect("weekly");
        let free = store
            .create_connection("claude", "oauth", creds("f"), Some("free"))
            .await
            .expect("free");

        store
            .set_account_quota(&AccountQuota {
                connection_id: daily.id,
                window: BudgetWindow::Daily,
                max_requests: 1,
                max_tokens: 0,
                max_cost_micros: 0,
            })
            .await
            .expect("daily quota");
        store
            .set_account_quota(&AccountQuota {
                connection_id: weekly.id,
                window: BudgetWindow::Weekly,
                max_requests: 1,
                max_tokens: 0,
                max_cost_micros: 0,
            })
            .await
            .expect("weekly quota");
        let starts = store.account_quota_states().await.expect("states");
        let reset_of = |connection: Uuid| -> i64 {
            starts
                .iter()
                .find(|s| s.quota.connection_id == connection)
                .and_then(|s| s.resets_at)
                .expect("a windowed quota advertises its reset")
        };
        const DAY: i64 = 86_400;
        let day_start = reset_of(daily.id) - DAY;
        let week_start = reset_of(weekly.id) - 7 * DAY;
        assert_eq!(
            window_start(BudgetWindow::Daily, day_start + 1),
            Some(day_start),
            "the store's reset settles on a daily window start"
        );

        let rec = |connection: Uuid, ts: i64| UsageRecord {
            id: None,
            ts,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: Some(connection),
            endpoint: Some("/v1/messages".to_string()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 5,
            output_tokens: 5,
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

        store
            .record_usage(&rec(daily.id, day_start - 1))
            .await
            .expect("old daily row");
        let states = store.account_quota_states().await.expect("states");
        let daily_state = states
            .iter()
            .find(|s| s.quota.connection_id == daily.id)
            .expect("daily");
        assert_eq!(
            daily_state.usage.requests, 0,
            "a row before the window start is not spend"
        );
        assert!(!daily_state.exhausted);

        store
            .record_usage(&rec(daily.id, day_start + 1))
            .await
            .expect("today row");
        let states = store.account_quota_states().await.expect("states");
        let daily_state = states
            .iter()
            .find(|s| s.quota.connection_id == daily.id)
            .expect("daily");
        assert_eq!(daily_state.usage.requests, 1);
        assert!(daily_state.exhausted, "1 request against a limit of 1");
        assert!(
            daily_state
                .resets_at
                .is_some_and(|reset| reset > day_start + 1),
            "the reset lies past the usage inside the window"
        );

        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(exhausted.connections.contains(&daily.id));
        assert!(
            !exhausted.connections.contains(&weekly.id),
            "a row outside the week is no spend"
        );
        assert!(
            !exhausted.connections.contains(&free.id),
            "no quota is unlimited"
        );
        assert!(exhausted.retry_after_secs.is_some_and(|wait| wait > 0));

        store
            .record_usage(&rec(weekly.id, week_start + 1))
            .await
            .expect("week row");
        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(exhausted.connections.contains(&weekly.id));
    });
}

#[test]
fn account_quota_enforces_token_and_cost_limits() {
    let store = Store::open_in_memory().expect("mem");
    rt().block_on(async {
        let cost = store
            .create_connection("claude", "oauth", creds("c"), Some("cost"))
            .await
            .expect("cost");
        let tokens = store
            .create_connection("claude", "oauth", creds("t"), Some("tokens"))
            .await
            .expect("tokens");
        store
            .set_account_quota(&AccountQuota {
                connection_id: cost.id,
                window: BudgetWindow::Daily,
                max_requests: 0,
                max_tokens: 0,
                max_cost_micros: 1_000,
            })
            .await
            .expect("cost quota");
        store
            .set_account_quota(&AccountQuota {
                connection_id: tokens.id,
                window: BudgetWindow::Daily,
                max_requests: 0,
                max_tokens: 100,
                max_cost_micros: 0,
            })
            .await
            .expect("token quota");
        let states = store.account_quota_states().await.expect("states");
        let day_start = states
            .iter()
            .find(|s| s.quota.connection_id == cost.id)
            .and_then(|s| s.resets_at)
            .expect("a daily quota advertises its reset")
            - 86_400;
        let rec = |connection: Uuid, cost_micros: u64, input: u32, output: u32| UsageRecord {
            id: None,
            ts: day_start + 10,
            request_id: Some(Uuid::new_v4()),
            trace_id: None,
            provider: "claude".to_string(),
            model: "haiku".to_string(),
            connection_id: Some(connection),
            endpoint: Some("/v1/messages".to_string()),
            key_id: None,
            cost_micros,
            input_tokens: input,
            output_tokens: output,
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
        store
            .record_usage(&rec(cost.id, 600, 1, 1))
            .await
            .expect("cost row 1");
        store
            .record_usage(&rec(tokens.id, 0, 60, 40))
            .await
            .expect("token row");
        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(
            !exhausted.connections.contains(&cost.id),
            "600 of 1000 micros is not spent up"
        );
        assert!(
            exhausted.connections.contains(&tokens.id),
            "100 tokens of 100"
        );

        store
            .record_usage(&rec(cost.id, 600, 1, 1))
            .await
            .expect("cost row 2");
        let exhausted = store.exhausted_accounts().await.expect("exhausted");
        assert!(exhausted.connections.contains(&cost.id));
        let costs = store
            .account_usage_by_connection(None)
            .await
            .expect("costs");
        assert_eq!(costs[&cost.id].cost_micros, 1_200);
        assert_eq!(costs[&tokens.id].tokens, 100);
    });
}
