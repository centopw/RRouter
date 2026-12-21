use crate::backend::{sql_u64, DbValue};
use crate::db_params;
use crate::store::{now, since_filter, team_filter, uuid_col, Store};
use rrouter_core::Result;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub request_id: Uuid,
    pub ts: i64,
    pub request_headers: Option<String>,
    pub request_body: String,
    pub response_body: Option<String>,
    pub request_bytes: u64,
    pub response_bytes: u64,
    pub request_truncated: bool,
    pub response_truncated: bool,
    pub request_anatomy: Option<String>,
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn record_capture_request(
        &self,
        request_id: Uuid,
        ts: i64,
        headers: Option<&str>,
        body: &str,
        bytes: u64,
        truncated: bool,
        anatomy: Option<&str>,
    ) -> Result<()> {
        let headers_owned = headers.map(str::to_owned);
        let body_owned = body.to_string();
        let anatomy_owned = anatomy.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let headers = headers_owned.as_deref();
            let body = body_owned.as_str();
            let anatomy = anatomy_owned.as_deref();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, request_headers, request_body, request_bytes, \
                  request_truncated, request_anatomy, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   ts = excluded.ts, request_headers = excluded.request_headers, \
                   request_body = excluded.request_body, \
                   request_bytes = excluded.request_bytes, \
                   request_truncated = excluded.request_truncated, \
                   request_anatomy = excluded.request_anatomy, \
                   updated_at = excluded.updated_at",
                db_params![
                    request_id.to_string(),
                    ts,
                    headers,
                    body,
                    sql_u64(bytes),
                    truncated as i64,
                    anatomy
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn record_capture_response(
        &self,
        request_id: Uuid,
        body: &str,
        bytes: u64,
        truncated: bool,
    ) -> Result<()> {
        let body_owned = body.to_string();
        self.write(move |s| -> Result<()> {
            let body = body_owned.as_str();

            let now = now();
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO request_captures \
                 (request_id, ts, response_body, response_bytes, response_truncated, \
                  created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?2, ?2) \
                 ON CONFLICT(request_id) DO UPDATE SET \
                   response_body = excluded.response_body, \
                   response_bytes = excluded.response_bytes, \
                   response_truncated = excluded.response_truncated, \
                   updated_at = excluded.updated_at",
                db_params![
                    request_id.to_string(),
                    now,
                    body,
                    sql_u64(bytes),
                    truncated as i64
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn capture_by_request(&self, request_id: Uuid) -> Result<Option<CaptureRecord>> {
        self.write(move |s| -> Result<Option<CaptureRecord>> {
            let mut conn = s.db_conn()?;
            conn.query_optional(
                "SELECT request_id, ts, request_headers, request_body, response_body, \
                        request_bytes, response_bytes, request_truncated, response_truncated, \
                        request_anatomy \
                 FROM request_captures WHERE request_id = ?1",
                db_params![request_id.to_string()],
                |r| {
                    Ok(CaptureRecord {
                        request_id: uuid_col(r.get(0)?)?,
                        ts: r.get(1)?,
                        request_headers: r.get(2)?,
                        request_body: r.get(3)?,
                        response_body: r.get(4)?,
                        request_bytes: r.get_u64(5)?,
                        response_bytes: r.get_u64(6)?,
                        request_truncated: r.get::<i64>(7)? != 0,
                        response_truncated: r.get::<i64>(8)? != 0,
                        request_anatomy: r.get(9)?,
                    })
                },
            )
        })
        .await
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use crate::store::writer::{AttemptRecord, UsageRecord};
    use crate::store::Store;
    use uuid::Uuid;

    fn block<F: std::future::Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    pub(crate) fn usage(request_id: Uuid, ts: i64) -> UsageRecord {
        UsageRecord {
            id: None,
            ts,
            request_id: Some(request_id),
            trace_id: Some("4bf92f3577b34da6a3ce929d0e0e4736".into()),
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            connection_id: None,
            endpoint: Some("/v1/chat/completions".into()),
            key_id: None,
            cost_micros: 0,
            input_tokens: 1,
            output_tokens: 1,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            latency_ms: 5,
            ttft_ms: 0,
            upstream_ms: 0,
            status: 200,
            streamed: false,
            error: None,
            requested_model: None,
            finish_reason: Some("stop".into()),
            reasoning_effort: None,
            reasoning_tokens: 0,
            session_id: None,
            end_user: None,
            tag: None,
            fallback_reason: None,
            unrouted_reason: None,
            resolved_ref: None,
            route_trail: None,
        }
    }

    fn attempt(request_id: Uuid, ts: i64) -> AttemptRecord {
        AttemptRecord {
            id: None,
            request_id,
            ts,
            attempt: 1,
            provider: "openai".into(),
            model: "gpt-4o-mini".into(),
            connection_id: None,
            status: 200,
            error: None,
            latency_ms: 5,
            key_id: None,
        }
    }

    #[test]
    fn capture_upserts_and_reads_back() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_capture_request(
            rid,
            ts,
            Some(r#"{"authorization":"[redacted]"}"#),
            r#"{"messages":[]}"#,
            15,
            false,
            None,
        ))
        .expect("request half");
        block(store.record_capture_request(
            rid,
            ts,
            None,
            r#"{"messages":[1]}"#,
            16,
            true,
            Some(r#"{"total":{"bytes":16}}"#),
        ))
        .expect("retry");
        block(store.record_capture_response(rid, "data: {}\n\n", 10, false))
            .expect("response half");

        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, r#"{"messages":[1]}"#);
        assert_eq!(captured.response_body.as_deref(), Some("data: {}\n\n"));
        assert!(captured.request_truncated);
        assert!(!captured.response_truncated);
        assert_eq!(captured.request_bytes, 16);
        assert_eq!(captured.response_bytes, 10);
        assert_eq!(
            captured.request_anatomy.as_deref(),
            Some(r#"{"total":{"bytes":16}}"#)
        );

        let rows: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM request_captures", [], |r| r.get(0))
            .expect("count");
        assert_eq!(rows, 1);
    }

    #[test]
    fn response_half_inserts_when_request_half_is_missing() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        block(store.record_capture_response(rid, "{}", 2, false)).expect("response");
        let captured = block(store.capture_by_request(rid))
            .expect("read")
            .expect("row");
        assert_eq!(captured.request_body, "");
        assert_eq!(captured.response_body.as_deref(), Some("{}"));
    }

    #[test]
    fn delete_usage_removes_capture_and_attempts() {
        let store = Store::open_in_memory().expect("store");
        let rid = Uuid::new_v4();
        let ts = 1_700_000_000;
        block(store.record_usage(&usage(rid, ts))).expect("usage");
        block(store.record_attempt(&attempt(rid, ts))).expect("attempt");
        block(store.record_capture_request(rid, ts, None, "prompt", 6, false, None))
            .expect("capture");
        let id = block(store.usage_by_request(rid))
            .expect("read usage")
            .expect("row")
            .id
            .expect("id");

        assert!(block(store.delete_usage(id)).expect("delete"));
        assert!(block(store.usage_by_request(rid)).expect("usage").is_none());
        assert!(block(store.capture_by_request(rid))
            .expect("capture")
            .is_none());
        assert!(block(store.attempts_for(rid)).expect("attempts").is_empty());
        assert!(!block(store.delete_usage(id)).expect("missing id"));
    }

    #[test]
    fn retention_prunes_captures_with_usage() {
        let store = Store::open_in_memory().expect("store");
        let old = Uuid::new_v4();
        let kept = Uuid::new_v4();
        for (rid, ts) in [(old, 100), (kept, 10_000)] {
            block(store.record_usage(&usage(rid, ts))).expect("usage");
            block(store.record_capture_request(rid, ts, None, "body", 4, false, None))
                .expect("capture");
        }
        let usage = block(store.prune_usage(500)).expect("prune");
        assert_eq!(usage, 1);
        assert!(
            block(store.capture_by_request(old)).expect("old").is_some(),
            "captures have their own switch"
        );
        assert_eq!(block(store.prune_captures(500)).expect("captures"), 1);
        assert!(block(store.capture_by_request(old)).expect("old").is_none());
        assert!(block(store.capture_by_request(kept))
            .expect("kept")
            .is_some());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressionEvent {
    pub ts: i64,
    pub request_id: Option<Uuid>,
    pub key_id: Option<Uuid>,
    pub rtk_before: u64,
    pub rtk_after: u64,
    pub caveman: bool,
    pub context_before: u64,
    pub context_after: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CompressionSummary {
    pub requests: u64,
    pub rtk_requests: u64,
    pub rtk_before: u64,
    pub rtk_after: u64,
    pub caveman_requests: u64,
    pub context_requests: u64,
    pub context_before: u64,
    pub context_after: u64,
}

impl Store {
    pub async fn record_compression(&self, event: &CompressionEvent) -> Result<()> {
        let event_owned = event.clone();
        self.write(move |s| -> Result<()> {
            let event = &event_owned;

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO compression_events \
                 (ts, request_id, key_id, team_id, rtk_before, rtk_after, caveman, \
                  context_before, context_after) \
                 VALUES (?1, ?2, ?3, (SELECT team_id FROM api_keys WHERE id = ?3), ?4, ?5, ?6, ?7, ?8)",
                db_params![
                    event.ts,
                    event.request_id.map(|id| id.to_string()),
                    event.key_id.map(|id| id.to_string()),
                    sql_u64(event.rtk_before),
                    sql_u64(event.rtk_after),
                    event.caveman as i64,
                    sql_u64(event.context_before),
                    sql_u64(event.context_after),
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn compression_summary(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<CompressionSummary> {
        let teams_owned = teams.map(Vec::from);
        self.write(move |s| -> Result<CompressionSummary> {
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 2);
            let mut args: Vec<DbValue> = vec![since.into()];
            args.extend(team_args);
            let mut conn = s.db_conn()?;
            conn.query_row(
                &format!(
                    "SELECT count(*), \
                            CAST(COALESCE(sum(CASE WHEN rtk_before > 0 THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(rtk_before), 0) AS BIGINT), \
                            CAST(COALESCE(sum(rtk_after), 0) AS BIGINT), \
                            CAST(COALESCE(sum(caveman), 0) AS BIGINT), \
                            CAST(COALESCE(sum(CASE WHEN context_before > 0 THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(context_before), 0) AS BIGINT), \
                            CAST(COALESCE(sum(context_after), 0) AS BIGINT) \
                     FROM compression_events \
                     WHERE {} {team_sql}",
                    since_filter(1)
                ),
                &args,
                |r| {
                    Ok(CompressionSummary {
                        requests: r.get_u64(0)?,
                        rtk_requests: r.get_u64(1)?,
                        rtk_before: r.get_u64(2)?,
                        rtk_after: r.get_u64(3)?,
                        caveman_requests: r.get_u64(4)?,
                        context_requests: r.get_u64(5)?,
                        context_before: r.get_u64(6)?,
                        context_after: r.get_u64(7)?,
                    })
                },
            )
        })
        .await
    }
}

#[cfg(test)]
mod compression_tests {
    use std::future::Future;

    use crate::store::{CompressionEvent, Store};
    use crate::BudgetWindow;
    use uuid::Uuid;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn event(
        ts: i64,
        key: Option<Uuid>,
        before: u64,
        after: u64,
        caveman: bool,
        context_before: u64,
        context_after: u64,
    ) -> CompressionEvent {
        CompressionEvent {
            ts,
            request_id: Some(Uuid::new_v4()),
            key_id: key,
            rtk_before: before,
            rtk_after: after,
            caveman,
            context_before,
            context_after,
        }
    }

    #[test]
    fn records_and_sums_compression() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 1000, 400, false, 0, 0))).expect("rtk");
        block(store.record_compression(&event(200, None, 0, 0, true, 0, 0))).expect("caveman");
        block(store.record_compression(&event(300, None, 800, 700, true, 0, 0))).expect("both");

        let all = block(store.compression_summary(None, None)).expect("summary");
        assert_eq!(all.requests, 3);
        assert_eq!(all.rtk_requests, 2, "only rows where RTK removed something");
        assert_eq!((all.rtk_before, all.rtk_after), (1800, 1100));
        assert_eq!(all.caveman_requests, 2);
        assert_eq!(all.context_requests, 0);
        assert_eq!((all.context_before, all.context_after), (0, 0));

        let recent = block(store.compression_summary(Some(200), None)).expect("recent");
        assert_eq!(recent.requests, 2);
        assert_eq!(recent.rtk_before, 800);

        let none = block(store.compression_summary(None, Some(&[]))).expect("scoped to none");
        assert_eq!(none, super::CompressionSummary::default());
    }

    #[test]
    fn records_and_sums_context_mode() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 1000, 400, false, 0, 0)))
            .expect("rtk only");
        block(store.record_compression(&event(200, None, 0, 0, true, 0, 0))).expect("caveman only");
        block(store.record_compression(&event(300, None, 0, 0, false, 5000, 2000)))
            .expect("context only");
        block(store.record_compression(&event(400, None, 800, 700, true, 1200, 300)))
            .expect("all three");

        let all = block(store.compression_summary(None, None)).expect("summary");
        assert_eq!(all.requests, 4);
        assert_eq!(all.context_requests, 2, "only rows with context_before > 0");
        assert_eq!((all.context_before, all.context_after), (6200, 2300));
        assert_eq!(all.rtk_requests, 2);
        assert_eq!((all.rtk_before, all.rtk_after), (1800, 1100));
        assert_eq!(all.caveman_requests, 2);

        let recent = block(store.compression_summary(Some(300), None)).expect("recent");
        assert_eq!(recent.requests, 2);
        assert_eq!(recent.context_requests, 2);
        assert_eq!((recent.context_before, recent.context_after), (6200, 2300));
    }

    #[test]
    fn team_comes_from_the_key_at_insert() {
        let store = Store::open_in_memory().expect("store");
        let alpha = block(store.create_team("alpha", 0, 0, BudgetWindow::Total)).expect("alpha");
        let beta = block(store.create_team("beta", 0, 0, BudgetWindow::Total)).expect("beta");
        let (_, alpha_key) =
            block(store.create_api_key_in_team(Some("a"), Some(alpha.id))).expect("alpha key");
        let (_, beta_key) =
            block(store.create_api_key_in_team(Some("b"), Some(beta.id))).expect("beta key");
        let (_, global_key) = block(store.create_api_key(Some("g"))).expect("global key");

        block(store.record_compression(&event(100, Some(alpha_key.id), 100, 50, false, 0, 0)))
            .expect("alpha row");
        block(store.record_compression(&event(100, Some(beta_key.id), 10, 5, true, 0, 0)))
            .expect("beta row");
        block(store.record_compression(&event(100, Some(global_key.id), 1, 1, true, 0, 0)))
            .expect("unowned row");

        let only_alpha =
            block(store.compression_summary(None, Some(&[alpha.id]))).expect("alpha scope");
        assert_eq!(only_alpha.requests, 1);
        assert_eq!(only_alpha.rtk_before, 100);
        assert_eq!(only_alpha.caveman_requests, 0);

        let both =
            block(store.compression_summary(None, Some(&[alpha.id, beta.id]))).expect("both teams");
        assert_eq!(both.requests, 2);
        assert_eq!(both.rtk_before, 110);
        assert_eq!(
            block(store.compression_summary(None, None))
                .expect("unscoped")
                .requests,
            3,
            "an unscoped reader sees unowned rows too"
        );
    }

    #[test]
    fn retention_prunes_compression_by_cutoff() {
        let store = Store::open_in_memory().expect("store");
        block(store.record_compression(&event(100, None, 10, 5, false, 0, 0))).expect("old");
        block(store.record_compression(&event(10_000, None, 10, 5, false, 0, 0))).expect("kept");
        assert_eq!(block(store.prune_compression(500)).expect("prune"), 1);
        assert_eq!(
            block(store.compression_summary(None, None))
                .expect("summary")
                .requests,
            1
        );
    }
}
