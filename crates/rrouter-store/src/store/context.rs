use crate::backend::{sql_u64, DbValue};
use crate::db_params;
use crate::store::{context_filter, opt_uuid_col, uuid_col, Store};
use rrouter_core::Result;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSnapshotRecord {
    pub request_id: Uuid,
    pub ts: i64,
    pub key_id: Option<Uuid>,
    pub session_key: String,
    pub client: String,
    pub dialect: String,
    pub model: String,
    pub total_tokens: u64,
    pub system_tokens: u64,
    pub tools_tokens: u64,
    pub messages_count: u64,
    pub results_tokens: u64,
    pub oversized_results_count: u64,
    pub oversized_results_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolGroupRecord {
    pub request_id: Uuid,
    pub group_name: String,
    pub group_kind: String,
    pub declared_tools: u64,
    pub declared_tokens: u64,
    pub called_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSnapshotRow {
    pub request_id: Uuid,
    pub ts: i64,
    pub key_id: Option<Uuid>,
    pub team_id: Option<Uuid>,
    pub session_key: String,
    pub client: String,
    pub dialect: String,
    pub model: String,
    pub total_tokens: u64,
    pub system_tokens: u64,
    pub tools_tokens: u64,
    pub messages_count: u64,
    pub results_tokens: u64,
    pub oversized_results_count: u64,
    pub oversized_results_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolGroupRow {
    pub request_id: Uuid,
    pub session_key: String,
    pub client: String,
    pub group_name: String,
    pub group_kind: String,
    pub declared_tools: u64,
    pub declared_tokens: u64,
    pub called_count: u64,
    pub provider: Option<String>,
    pub usage_model: Option<String>,
    pub cost_micros: u64,
    pub usage_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ContextSnapshotSummary {
    pub requests: u64,
    pub sessions: u64,
    pub total_tokens: u64,
    pub system_tokens: u64,
    pub tools_tokens: u64,
    pub oversized_requests: u64,
    pub oversized_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextClientSummary {
    pub client: String,
    pub requests: u64,
    pub sessions: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextToolGroupSummary {
    pub group_name: String,
    pub group_kind: String,
    pub requests: u64,
    pub sessions: u64,
    pub declared_tools: u64,
    pub total_tokens: u64,
    pub calls: u64,
    pub called_sessions: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextToolGroupPricing {
    pub group_name: String,
    pub provider: Option<String>,
    pub usage_model: Option<String>,
    pub declared_tokens: u64,
    pub fallback_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextClientUnused {
    pub client: String,
    pub tokens: u64,
}

impl Store {
    pub async fn record_context_snapshot(
        &self,
        snapshot: &ContextSnapshotRecord,
        groups: &[ContextToolGroupRecord],
    ) -> Result<()> {
        let snapshot_owned = snapshot.clone();
        let groups_owned = groups.to_vec();
        self.write(move |s| -> Result<()> {
            let snapshot = &snapshot_owned;
            let request_id = snapshot.request_id.to_string();
            let key_id = snapshot.key_id.map(|id| id.to_string());
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO context_snapshots \
                 (request_id, ts, key_id, team_id, session_key, client, dialect, model, \
                  total_tokens, system_tokens, tools_tokens, messages_count, results_tokens, \
                  oversized_results_count, oversized_results_tokens) \
                 VALUES (?1, ?2, ?3, (SELECT team_id FROM api_keys WHERE id = ?3), ?4, ?5, \
                         ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                db_params![
                    request_id.as_str(),
                    snapshot.ts,
                    key_id,
                    snapshot.session_key.as_str(),
                    snapshot.client.as_str(),
                    snapshot.dialect.as_str(),
                    snapshot.model.as_str(),
                    sql_u64(snapshot.total_tokens),
                    sql_u64(snapshot.system_tokens),
                    sql_u64(snapshot.tools_tokens),
                    sql_u64(snapshot.messages_count),
                    sql_u64(snapshot.results_tokens),
                    sql_u64(snapshot.oversized_results_count),
                    sql_u64(snapshot.oversized_results_tokens),
                ],
            )?;
            for group in &groups_owned {
                tx.execute(
                    "INSERT INTO context_tool_groups \
                     (request_id, group_name, group_kind, declared_tools, declared_tokens, \
                      called_count) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    db_params![
                        request_id.as_str(),
                        group.group_name.as_str(),
                        group.group_kind.as_str(),
                        sql_u64(group.declared_tools),
                        sql_u64(group.declared_tokens),
                        sql_u64(group.called_count),
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub async fn context_snapshot_rows(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextSnapshotRow>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<Vec<ContextSnapshotRow>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT s.request_id, s.ts, s.key_id, s.team_id, s.session_key, s.client, \
                            s.dialect, s.model, s.total_tokens, s.system_tokens, s.tools_tokens, \
                            s.messages_count, s.results_tokens, s.oversized_results_count, \
                            s.oversized_results_tokens \
                     FROM context_snapshots s WHERE {where_sql} \
                     ORDER BY s.ts ASC, s.request_id ASC"
                ),
                &args,
                |r| {
                    let request_id: String = r.get(0)?;
                    let key_id: Option<String> = r.get(2)?;
                    let team_id: Option<String> = r.get(3)?;
                    Ok(ContextSnapshotRow {
                        request_id: uuid_col(request_id)?,
                        ts: r.get(1)?,
                        key_id: opt_uuid_col(key_id)?,
                        team_id: opt_uuid_col(team_id)?,
                        session_key: r.get(4)?,
                        client: r.get(5)?,
                        dialect: r.get(6)?,
                        model: r.get(7)?,
                        total_tokens: r.get_u64(8)?,
                        system_tokens: r.get_u64(9)?,
                        tools_tokens: r.get_u64(10)?,
                        messages_count: r.get_u64(11)?,
                        results_tokens: r.get_u64(12)?,
                        oversized_results_count: r.get_u64(13)?,
                        oversized_results_tokens: r.get_u64(14)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_tool_group_rows(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextToolGroupRow>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<Vec<ContextToolGroupRow>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT g.request_id, s.session_key, s.client, g.group_name, g.group_kind, \
                            g.declared_tools, g.declared_tokens, g.called_count, \
                            u.provider, u.model, \
                            CAST(COALESCE(u.cost_micros, 0) AS BIGINT), \
                            CAST(COALESCE(u.input_tokens, 0) + COALESCE(u.output_tokens, 0) + \
                                 COALESCE(u.cache_read_tokens, 0) + \
                                 COALESCE(u.cache_write_tokens, 0) AS BIGINT) \
                     FROM context_tool_groups g \
                     JOIN context_snapshots s ON s.request_id = g.request_id \
                     LEFT JOIN usage u ON u.request_id = s.request_id \
                     WHERE {where_sql} \
                     ORDER BY g.request_id ASC, g.group_name ASC"
                ),
                &args,
                |r| {
                    let request_id: String = r.get(0)?;
                    Ok(ContextToolGroupRow {
                        request_id: uuid_col(request_id)?,
                        session_key: r.get(1)?,
                        client: r.get(2)?,
                        group_name: r.get(3)?,
                        group_kind: r.get(4)?,
                        declared_tools: r.get_u64(5)?,
                        declared_tokens: r.get_u64(6)?,
                        called_count: r.get_u64(7)?,
                        provider: r.get(8)?,
                        usage_model: r.get(9)?,
                        cost_micros: r.get_u64(10)?,
                        usage_tokens: r.get_u64(11)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_snapshot_summary(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<ContextSnapshotSummary> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<ContextSnapshotSummary> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            let rows = conn.query_all(
                &format!(
                    "SELECT COUNT(*), \
                            CAST(COUNT(DISTINCT s.session_key) AS BIGINT), \
                            CAST(COALESCE(SUM(s.total_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(s.system_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(s.tools_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(CASE WHEN s.oversized_results_count > 0 \
                                THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(s.oversized_results_tokens), 0) AS BIGINT) \
                     FROM context_snapshots s WHERE {where_sql}"
                ),
                &args,
                |r| {
                    Ok(ContextSnapshotSummary {
                        requests: r.get_u64(0)?,
                        sessions: r.get_u64(1)?,
                        total_tokens: r.get_u64(2)?,
                        system_tokens: r.get_u64(3)?,
                        tools_tokens: r.get_u64(4)?,
                        oversized_requests: r.get_u64(5)?,
                        oversized_tokens: r.get_u64(6)?,
                    })
                },
            )?;
            Ok(rows.into_iter().next().unwrap_or_default())
        })
        .await
    }

    pub async fn context_client_summaries(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextClientSummary>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<Vec<ContextClientSummary>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT s.client, COUNT(*), \
                            CAST(COUNT(DISTINCT s.session_key) AS BIGINT), \
                            CAST(COALESCE(SUM(s.total_tokens), 0) AS BIGINT) \
                     FROM context_snapshots s WHERE {where_sql} \
                     GROUP BY s.client \
                     ORDER BY COUNT(*) DESC, s.client ASC"
                ),
                &args,
                |r| {
                    Ok(ContextClientSummary {
                        client: r.get(0)?,
                        requests: r.get_u64(1)?,
                        sessions: r.get_u64(2)?,
                        total_tokens: r.get_u64(3)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_tool_group_summaries(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextToolGroupSummary>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(
            move |_s, conn| -> Result<Vec<ContextToolGroupSummary>> {
                let (where_sql, args) = context_filter(
                    "s",
                    since,
                    teams_owned.as_deref(),
                    key_id,
                    client_owned.as_deref(),
                );
                conn.query_all(
                    &format!(
                        "WITH filtered AS ( \
                            SELECT g.group_name, g.group_kind, g.declared_tools, \
                                   g.declared_tokens, g.called_count, s.session_key \
                            FROM context_tool_groups g \
                            JOIN context_snapshots s ON s.request_id = g.request_id \
                            WHERE {where_sql} \
                         ), session_calls AS ( \
                            SELECT group_name, session_key, MAX(called_count) AS max_calls \
                            FROM filtered GROUP BY group_name, session_key \
                         ), totals AS ( \
                            SELECT group_name, MAX(group_kind) AS group_kind, \
                                   CAST(COUNT(*) AS BIGINT) AS requests, \
                                   CAST(COUNT(DISTINCT session_key) AS BIGINT) AS sessions, \
                                   CAST(MAX(declared_tools) AS BIGINT) AS declared_tools, \
                                   CAST(COALESCE(SUM(declared_tokens), 0) AS BIGINT) AS total_tokens \
                            FROM filtered GROUP BY group_name \
                         ) \
                         SELECT t.group_name, t.group_kind, t.requests, t.sessions, \
                                t.declared_tools, t.total_tokens, \
                                CAST(COALESCE(SUM(sc.max_calls), 0) AS BIGINT), \
                                CAST(COALESCE(SUM(CASE WHEN sc.max_calls > 0 \
                                    THEN 1 ELSE 0 END), 0) AS BIGINT) \
                         FROM totals t \
                         JOIN session_calls sc ON sc.group_name = t.group_name \
                         GROUP BY t.group_name, t.group_kind, t.requests, t.sessions, \
                                  t.declared_tools, t.total_tokens \
                         ORDER BY t.group_name ASC"
                    ),
                    &args,
                    |r| {
                        Ok(ContextToolGroupSummary {
                            group_name: r.get(0)?,
                            group_kind: r.get(1)?,
                            requests: r.get_u64(2)?,
                            sessions: r.get_u64(3)?,
                            declared_tools: r.get_u64(4)?,
                            total_tokens: r.get_u64(5)?,
                            calls: r.get_u64(6)?,
                            called_sessions: r.get_u64(7)?,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn context_tool_group_pricing(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextToolGroupPricing>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<Vec<ContextToolGroupPricing>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "SELECT g.group_name, u.provider, u.model, \
                            CAST(COALESCE(SUM(g.declared_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(SUM(CASE WHEN \
                                (COALESCE(u.input_tokens, 0) + COALESCE(u.output_tokens, 0) + \
                                 COALESCE(u.cache_read_tokens, 0) + \
                                 COALESCE(u.cache_write_tokens, 0)) > 0 THEN \
                                CAST(g.declared_tokens AS DOUBLE PRECISION) * \
                                (CAST(COALESCE(u.cost_micros, 0) AS DOUBLE PRECISION) / \
                                 CAST(COALESCE(u.input_tokens, 0) + \
                                      COALESCE(u.output_tokens, 0) + \
                                      COALESCE(u.cache_read_tokens, 0) + \
                                      COALESCE(u.cache_write_tokens, 0) \
                                      AS DOUBLE PRECISION)) / 1000000.0 \
                                ELSE 0.0 END), 0.0) AS DOUBLE PRECISION) \
                     FROM context_tool_groups g \
                     JOIN context_snapshots s ON s.request_id = g.request_id \
                     LEFT JOIN usage u ON u.request_id = s.request_id \
                     WHERE {where_sql} \
                     GROUP BY g.group_name, u.provider, u.model \
                     ORDER BY g.group_name ASC, u.provider ASC, u.model ASC"
                ),
                &args,
                |r| {
                    Ok(ContextToolGroupPricing {
                        group_name: r.get(0)?,
                        provider: r.get(1)?,
                        usage_model: r.get(2)?,
                        declared_tokens: r.get_u64(3)?,
                        fallback_usd: r.get(4)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_client_unused_group_tokens(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
    ) -> Result<Vec<ContextClientUnused>> {
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<Vec<ContextClientUnused>> {
            let (where_sql, args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            conn.query_all(
                &format!(
                    "WITH per AS ( \
                        SELECT s.client AS client, g.group_name AS group_name, \
                               CAST(COALESCE(SUM(g.declared_tokens), 0) AS BIGINT) AS tokens, \
                               CASE WHEN MAX(CASE WHEN g.called_count > 0 \
                                   THEN 1 ELSE 0 END) > 0 THEN 1 ELSE 0 END AS called \
                        FROM context_tool_groups g \
                        JOIN context_snapshots s ON s.request_id = g.request_id \
                        WHERE {where_sql} \
                        GROUP BY s.client, g.group_name \
                     ) \
                     SELECT client, \
                            CAST(COALESCE(SUM(CASE WHEN called = 0 THEN tokens ELSE 0 END), 0) \
                                AS BIGINT) \
                     FROM per GROUP BY client ORDER BY client ASC"
                ),
                &args,
                |r| {
                    Ok(ContextClientUnused {
                        client: r.get(0)?,
                        tokens: r.get_u64(1)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn context_tool_share_median(
        &self,
        since: i64,
        teams: Option<&[Uuid]>,
        key_id: Option<Uuid>,
        client: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<f64> {
        if limit <= 0 || offset < 0 {
            return Ok(0.0);
        }
        let teams_owned = teams.map(Vec::from);
        let client_owned = client.map(str::to_string);
        self.read(move |_s, conn| -> Result<f64> {
            let (where_sql, mut args) = context_filter(
                "s",
                since,
                teams_owned.as_deref(),
                key_id,
                client_owned.as_deref(),
            );
            let limit_idx = args.len() + 1;
            let offset_idx = args.len() + 2;
            args.push(DbValue::from(limit));
            args.push(DbValue::from(offset));
            let rows = conn.query_all(
                &format!(
                    "SELECT CAST(COALESCE(AVG(ratio), 0.0) AS DOUBLE PRECISION) FROM ( \
                        SELECT CASE WHEN s.total_tokens > 0 THEN \
                            CASE WHEN CAST(s.tools_tokens AS DOUBLE PRECISION) / \
                                CAST(s.total_tokens AS DOUBLE PRECISION) > 1.0 THEN 1.0 \
                                ELSE CAST(s.tools_tokens AS DOUBLE PRECISION) / \
                                     CAST(s.total_tokens AS DOUBLE PRECISION) END \
                            ELSE 0.0 END AS ratio \
                        FROM context_snapshots s WHERE {where_sql} \
                        ORDER BY ratio ASC LIMIT ?{limit_idx} OFFSET ?{offset_idx} \
                     ) m"
                ),
                &args,
                |r| {
                    let value: f64 = r.get(0)?;
                    Ok(value)
                },
            )?;
            Ok(rows.into_iter().next().unwrap_or(0.0))
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use crate::store::writer::UsageRecord;
    use crate::store::{ContextSnapshotRecord, ContextToolGroupRecord, Store};
    use crate::BudgetWindow;
    use uuid::Uuid;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn snapshot(
        request_id: Uuid,
        ts: i64,
        key_id: Option<Uuid>,
        session_key: &str,
        client: &str,
    ) -> ContextSnapshotRecord {
        ContextSnapshotRecord {
            request_id,
            ts,
            key_id,
            session_key: session_key.to_string(),
            client: client.to_string(),
            dialect: "openai_chat".to_string(),
            model: "gpt-4.1".to_string(),
            total_tokens: 100,
            system_tokens: 10,
            tools_tokens: 60,
            messages_count: 4,
            results_tokens: 20,
            oversized_results_count: 1,
            oversized_results_tokens: 15,
        }
    }

    fn group(
        request_id: Uuid,
        name: &str,
        kind: &str,
        declared_tools: u64,
        declared_tokens: u64,
        called_count: u64,
    ) -> ContextToolGroupRecord {
        ContextToolGroupRecord {
            request_id,
            group_name: name.to_string(),
            group_kind: kind.to_string(),
            declared_tools,
            declared_tokens,
            called_count,
        }
    }

    #[test]
    fn context_snapshots_and_groups_insert_filter_and_aggregate() {
        let store = Store::open_in_memory().expect("store");
        let team = block(store.create_team("alpha", 0, 0, BudgetWindow::Total)).expect("team");
        let (_, team_key) =
            block(store.create_api_key_in_team(Some("t"), Some(team.id))).expect("team key");
        let (_, global_key) = block(store.create_api_key(Some("g"))).expect("key");

        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let old = Uuid::new_v4();
        block(store.record_context_snapshot(
            &snapshot(first, 1_000, Some(team_key.id), "s1", "claude-code"),
            &[
                group(first, "linear", "mcp", 2, 60, 0),
                group(first, "github", "mcp", 3, 200, 2),
            ],
        ))
        .expect("first");
        block(store.record_context_snapshot(
            &snapshot(second, 2_000, Some(global_key.id), "s2", "codex"),
            &[group(second, "linear", "mcp", 2, 60, 1)],
        ))
        .expect("second");
        block(store.record_context_snapshot(
            &snapshot(old, 100, Some(team_key.id), "s3", "claude-code"),
            &[group(old, "linear", "mcp", 2, 60, 0)],
        ))
        .expect("old");
        block(store.record_usage(&UsageRecord {
            ts: 1_000,
            request_id: Some(first),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(team_key.id),
            cost_micros: 900_000,
            input_tokens: 300_000,
            status: 200,
            ..Default::default()
        }))
        .expect("usage");

        let rows = block(store.context_snapshot_rows(500, None, None, None)).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].request_id, first);
        assert_eq!(rows[0].team_id, Some(team.id));
        assert_eq!(rows[0].session_key, "s1");
        assert_eq!(rows[0].total_tokens, 100);
        assert_eq!(rows[0].oversized_results_tokens, 15);
        let scoped = block(store.context_snapshot_rows(500, Some(&[team.id]), None, None))
            .expect("team rows");
        assert_eq!(scoped.len(), 1);
        assert_eq!(scoped[0].request_id, first);
        assert!(
            block(store.context_snapshot_rows(500, Some(&[]), None, None))
                .expect("empty")
                .is_empty()
        );
        assert_eq!(
            block(store.context_snapshot_rows(500, None, Some(global_key.id), None))
                .expect("key rows")
                .len(),
            1
        );
        assert_eq!(
            block(store.context_snapshot_rows(500, None, None, Some("codex")))
                .expect("client rows")
                .len(),
            1
        );

        let groups = block(store.context_tool_group_rows(500, Some(&[team.id]), None, None))
            .expect("groups");
        assert_eq!(groups.len(), 2);
        let github = groups
            .iter()
            .find(|row| row.group_name == "github")
            .expect("github");
        assert_eq!(github.group_kind, "mcp");
        assert_eq!(github.declared_tools, 3);
        assert_eq!(github.declared_tokens, 200);
        assert_eq!(github.called_count, 2);
        assert_eq!(github.provider.as_deref(), Some("openai"));
        assert_eq!(github.usage_model.as_deref(), Some("gpt-4.1"));
        assert_eq!(github.cost_micros, 900_000);
        assert_eq!(github.usage_tokens, 300_000);
        let linear = groups
            .iter()
            .find(|row| row.group_name == "linear")
            .expect("linear");
        assert_eq!(linear.called_count, 0);
        let total_declared: u64 = groups.iter().map(|row| row.declared_tokens).sum();
        let calls: u64 = groups.iter().map(|row| row.called_count).sum();
        assert_eq!(total_declared, 260);
        assert_eq!(calls, 2);

        assert_eq!(block(store.prune_context(500)).expect("prune"), 1);
        assert_eq!(
            block(store.context_snapshot_rows(0, None, None, None))
                .expect("after prune")
                .len(),
            2
        );
        assert!(
            block(store.context_tool_group_rows(0, None, None, None))
                .expect("groups after prune")
                .iter()
                .all(|row| row.request_id != old),
            "groups of pruned snapshots must be removed"
        );
    }

    #[test]
    fn context_sql_aggregates_match_window_semantics() {
        let store = Store::open_in_memory().expect("store");
        let (_, key) = block(store.create_api_key(Some("k"))).expect("key");
        let ids: Vec<Uuid> = (0..5).map(|_| Uuid::new_v4()).collect();
        let specs = [
            (100, "s1", "claude-code", 100, 10, 60, 1, 15),
            (200, "s1", "claude-code", 80, 5, 20, 0, 0),
            (300, "s2", "claude-code", 60, 2, 42, 1, 5),
            (400, "s3", "claude-code", 40, 0, 0, 0, 0),
            (500, "s4", "codex", 100, 7, 50, 0, 0),
        ];
        for (index, (ts, session, client, total, system, tools, over_count, over_tokens)) in
            specs.iter().enumerate()
        {
            let mut snap = snapshot(ids[index], *ts, Some(key.id), session, client);
            snap.total_tokens = *total;
            snap.system_tokens = *system;
            snap.tools_tokens = *tools;
            snap.oversized_results_count = *over_count;
            snap.oversized_results_tokens = *over_tokens;
            let groups = match index {
                0 => vec![
                    group(ids[0], "linear", "mcp", 2, 30, 0),
                    group(ids[0], "github", "mcp", 1, 5, 0),
                ],
                1 => vec![
                    group(ids[1], "linear", "mcp", 2, 20, 2),
                    group(ids[1], "github", "mcp", 1, 5, 0),
                ],
                2 => vec![
                    group(ids[2], "linear", "mcp", 3, 40, 1),
                    group(ids[2], "github", "mcp", 1, 5, 0),
                ],
                3 => vec![
                    group(ids[3], "linear", "mcp", 1, 10, 0),
                    group(ids[3], "github", "mcp", 1, 5, 0),
                ],
                _ => vec![
                    group(ids[4], "linear", "mcp", 4, 50, 0),
                    group(ids[4], "github", "mcp", 1, 5, 0),
                ],
            };
            block(store.record_context_snapshot(&snap, &groups)).expect("snapshot");
        }
        block(store.record_usage(&UsageRecord {
            ts: 100,
            request_id: Some(ids[0]),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(key.id),
            cost_micros: 300_000,
            input_tokens: 300_000,
            status: 200,
            ..Default::default()
        }))
        .expect("usage one");
        block(store.record_usage(&UsageRecord {
            ts: 200,
            request_id: Some(ids[1]),
            provider: "openai".to_string(),
            model: "gpt-4.1".to_string(),
            key_id: Some(key.id),
            cost_micros: 600_000,
            input_tokens: 200_000,
            status: 200,
            ..Default::default()
        }))
        .expect("usage two");

        let summary = block(store.context_snapshot_summary(0, None, None, None)).expect("summary");
        assert_eq!(summary.requests, 5);
        assert_eq!(summary.sessions, 4);
        assert_eq!(summary.total_tokens, 380);
        assert_eq!(summary.system_tokens, 24);
        assert_eq!(summary.tools_tokens, 172);
        assert_eq!(summary.oversized_requests, 2);
        assert_eq!(summary.oversized_tokens, 20);

        let clients = block(store.context_client_summaries(0, None, None, None)).expect("clients");
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0].client, "claude-code");
        assert_eq!(clients[0].requests, 4);
        assert_eq!(clients[0].sessions, 3);
        assert_eq!(clients[0].total_tokens, 280);
        assert_eq!(clients[1].client, "codex");
        assert_eq!(clients[1].requests, 1);
        assert_eq!(clients[1].sessions, 1);
        assert_eq!(clients[1].total_tokens, 100);

        let groups =
            block(store.context_tool_group_summaries(0, None, None, None)).expect("groups");
        let linear = groups
            .iter()
            .find(|row| row.group_name == "linear")
            .expect("linear");
        assert_eq!(linear.group_kind, "mcp");
        assert_eq!(linear.requests, 5);
        assert_eq!(linear.sessions, 4);
        assert_eq!(linear.declared_tools, 4);
        assert_eq!(linear.total_tokens, 150);
        assert_eq!(linear.calls, 3);
        assert_eq!(linear.called_sessions, 2);
        let github = groups
            .iter()
            .find(|row| row.group_name == "github")
            .expect("github");
        assert_eq!(github.requests, 5);
        assert_eq!(github.sessions, 4);
        assert_eq!(github.total_tokens, 25);
        assert_eq!(github.calls, 0);
        assert_eq!(github.called_sessions, 0);

        let pricing =
            block(store.context_tool_group_pricing(0, None, None, None)).expect("pricing");
        let linear_priced = pricing
            .iter()
            .find(|row| {
                row.group_name == "linear"
                    && row.provider.as_deref() == Some("openai")
                    && row.usage_model.as_deref() == Some("gpt-4.1")
            })
            .expect("linear priced");
        assert_eq!(linear_priced.declared_tokens, 50);
        assert!((linear_priced.fallback_usd - 0.00009).abs() < 1e-12);
        let linear_unpriced = pricing
            .iter()
            .find(|row| row.group_name == "linear" && row.provider.is_none())
            .expect("linear unpriced");
        assert_eq!(linear_unpriced.declared_tokens, 100);
        assert_eq!(linear_unpriced.fallback_usd, 0.0);

        let unused =
            block(store.context_client_unused_group_tokens(0, None, None, None)).expect("unused");
        assert_eq!(unused.len(), 2);
        assert_eq!(unused[0].client, "claude-code");
        assert_eq!(unused[0].tokens, 20);
        assert_eq!(unused[1].client, "codex");
        assert_eq!(unused[1].tokens, 55);

        let overall_median = block(store.context_tool_share_median(0, None, None, None, 1, 2))
            .expect("overall median");
        assert!((overall_median - 0.5).abs() < 1e-12);
        let claude_median =
            block(store.context_tool_share_median(0, None, None, Some("claude-code"), 2, 1))
                .expect("claude median");
        assert!((claude_median - 0.425).abs() < 1e-12);
        let codex_median =
            block(store.context_tool_share_median(0, None, None, Some("codex"), 1, 0))
                .expect("codex median");
        assert!((codex_median - 0.5).abs() < 1e-12);
    }
}
