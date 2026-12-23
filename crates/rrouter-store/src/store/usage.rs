use crate::backend::{sql_u64, DbRow, DbValue};
use crate::db_params;
use crate::store::writer::{AttemptRecord, UsageRecord};
use crate::store::{
    lock_captures_shared, lock_request, opt_uuid_col, since_filter, team_filter, Store,
};
use rrouter_core::Result;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusFilter {
    Success,
    Error,
}

impl StatusFilter {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageQuery {
    pub since: Option<i64>,
    pub before_ts: Option<i64>,
    pub before_id: Option<i64>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub bare_model: Option<String>,
    pub key_id: Option<Uuid>,
    pub status: Option<StatusFilter>,
    pub session_id: Option<String>,
    pub end_user: Option<String>,
    pub tag: Option<String>,
    pub limit: usize,
}

pub const MAX_ATTRIBUTION_ROWS: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageDimension {
    Session,
    EndUser,
    Tag,
}

impl UsageDimension {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::EndUser => "end_user",
            Self::Tag => "tag",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "session" | "session_id" => Some(Self::Session),
            "user" | "end_user" | "end-user" => Some(Self::EndUser),
            "tag" => Some(Self::Tag),
            _ => None,
        }
    }

    fn column(self) -> &'static str {
        match self {
            Self::Session => "session_id",
            Self::EndUser => "end_user",
            Self::Tag => "tag",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAttributionQuery {
    pub since: Option<i64>,
    pub until: Option<i64>,
    pub session_id: Option<String>,
    pub end_user: Option<String>,
    pub tag: Option<String>,
    pub group_by: UsageDimension,
    pub limit: usize,
}

impl Default for UsageAttributionQuery {
    fn default() -> Self {
        Self {
            since: None,
            until: None,
            session_id: None,
            end_user: None,
            tag: None,
            group_by: UsageDimension::Session,
            limit: MAX_ATTRIBUTION_ROWS,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageAttributionSummary {
    pub value: Option<String>,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageModelBucket {
    pub start: i64,
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSummary {
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSummaryByConnection {
    pub connection_id: Option<Uuid>,
    pub provider: String,
    pub model: String,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnroutedReason {
    pub reason: String,
    pub requests: u64,
    pub last_ts: Option<i64>,
    pub sample_model: Option<String>,
    pub sample_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBucket {
    pub start: i64,
    pub requests: u64,
    pub errors: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cost_micros: u64,
    pub avg_latency_ms: u32,
}

impl Store {
    pub async fn recent_request_counts(
        &self,
        since: i64,
    ) -> Result<std::collections::HashMap<Uuid, u64>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, u64>> {
                let rows = conn.query_all(
                    "SELECT connection_id, count(*) FROM usage \
                     WHERE connection_id IS NOT NULL AND ts >= ?1 GROUP BY connection_id",
                    db_params![since],
                    |r| Ok((r.get::<String>(0)?, r.get::<i64>(1)?)),
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, count) in rows {
                    if let Ok(id) = Uuid::parse_str(&raw) {
                        out.insert(id, count.max(0) as u64);
                    }
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn record_usage(&self, r: &UsageRecord) -> Result<()> {
        self.writer.usage(r).await
    }

    pub async fn record_attempt(&self, a: &AttemptRecord) -> Result<()> {
        self.writer.attempt(a).await
    }

    pub async fn attempts_for(&self, request_id: Uuid) -> Result<Vec<AttemptRecord>> {
        self.write(move |s| -> Result<Vec<AttemptRecord>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT id, ts, attempt, provider, model, connection_id, status, error, \
                        latency_ms, key_id \
                 FROM attempts WHERE request_id = ?1 ORDER BY attempt ASC, id ASC",
                db_params![request_id.to_string()],
                |r| {
                    let cid: Option<String> = r.get(5)?;
                    let kid: Option<String> = r.get(9)?;
                    Ok(AttemptRecord {
                        id: r.get(0)?,
                        request_id,
                        ts: r.get(1)?,
                        attempt: r.get(2)?,
                        provider: r.get(3)?,
                        model: r.get(4)?,
                        connection_id: cid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
                        status: r.get(6)?,
                        error: r.get(7)?,
                        latency_ms: r.get(8)?,
                        key_id: kid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_by_request(&self, request_id: Uuid) -> Result<Option<UsageRecord>> {
        self.write(move |s| -> Result<Option<UsageRecord>> {
            let mut conn = s.db_conn()?;
            conn.query_optional(
                &format!(
                    "SELECT {USAGE_COLUMNS} FROM usage WHERE request_id = ?1 ORDER BY id DESC"
                ),
                db_params![request_id.to_string()],
                row_to_usage,
            )
        })
        .await
    }

    pub async fn recent_usage(&self, query: &UsageQuery) -> Result<Vec<UsageRecord>> {
        let query_owned = query.clone();
        self.read(move |_s, conn| -> Result<Vec<UsageRecord>> {
            let query = &query_owned;

            let limit = i64::try_from(query.limit).unwrap_or(i64::MAX);
            let key_id = query.key_id.map(|k| k.to_string());
            let status = query.status.map(StatusFilter::as_sql);
            conn.query_all(
                &format!(
                    "SELECT {USAGE_COLUMNS} FROM usage \
                     WHERE {} \
                     AND (CAST(?3 AS BIGINT) IS NULL OR ts < ?3 OR (CAST(?4 AS BIGINT) IS NOT NULL AND ts = ?3 AND id < ?4)) \
                     AND (CAST(?5 AS TEXT) IS NULL OR provider = ?5) \
                     AND (CAST(?6 AS TEXT) IS NULL OR model = ?6 OR (CAST(?7 AS TEXT) IS NOT NULL AND model = ?7)) \
                     AND (CAST(?8 AS TEXT) IS NULL OR key_id = ?8) \
                     AND (CAST(?9 AS TEXT) IS NULL \
                          OR (?9 = 'success' AND status BETWEEN 200 AND 299 AND error IS NULL) \
                          OR (?9 = 'error' AND (status >= 400 OR error IS NOT NULL))) \
                     AND (CAST(?10 AS TEXT) IS NULL OR session_id = ?10) \
                     AND (CAST(?11 AS TEXT) IS NULL OR end_user = ?11) \
                     AND (CAST(?12 AS TEXT) IS NULL OR tag = ?12) \
                     ORDER BY ts DESC, id DESC LIMIT ?1",
                    since_filter(2)
                ),
                db_params![
                    limit,
                    query.since,
                    query.before_ts,
                    query.before_id,
                    query.provider.as_deref(),
                    query.model.as_deref(),
                    query.bare_model.as_deref(),
                    key_id.as_deref(),
                    status,
                    query.session_id.as_deref(),
                    query.end_user.as_deref(),
                    query.tag.as_deref(),
                ],
                row_to_usage,
            )
        })
        .await
    }

    pub async fn usage_summary(&self, since: Option<i64>) -> Result<Vec<UsageSummary>> {
        self.read(move |_s, conn| -> Result<Vec<UsageSummary>> {
            conn.query_all(
                &format!(
                    "SELECT provider, model, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE {} \
                     GROUP BY provider, model ORDER BY provider ASC, model ASC",
                    since_filter(1)
                ),
                db_params![since],
                |r| {
                    let avg: f64 = r.get(9)?;
                    Ok(UsageSummary {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        requests: r.get_u64(2)?,
                        errors: r.get_u64(3)?,
                        input_tokens: r.get_u64(4)?,
                        output_tokens: r.get_u64(5)?,
                        cache_read_tokens: r.get_u64(6)?,
                        cache_write_tokens: r.get_u64(7)?,
                        cost_micros: r.get_u64(8)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_attribution(
        &self,
        query: &UsageAttributionQuery,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageAttributionSummary>> {
        let query_owned = query.clone();
        let teams_owned = teams.map(Vec::from);
        self.read(
            move |_s, conn| -> Result<Vec<UsageAttributionSummary>> {
                let query = &query_owned;
                let teams = teams_owned.as_deref();
                let limit = i64::try_from(query.limit.clamp(1, MAX_ATTRIBUTION_ROWS)).unwrap_or(1);
                let group = query.group_by.column();
                let (team_sql, team_args) = team_filter(teams, 7);
                let mut args: Vec<DbValue> = vec![
                    query.since.into(),
                    query.until.into(),
                    query.session_id.clone().into(),
                    query.end_user.clone().into(),
                    query.tag.clone().into(),
                ];
                args.push(limit.into());
                args.extend(team_args);
                conn.query_all(
                    &format!(
                        "SELECT {group}, count(*), \
                                CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                                CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                                CAST(avg(latency_ms) AS DOUBLE PRECISION) \
                         FROM usage WHERE ts >= coalesce(?1, -9223372036854775808) \
                         AND (CAST(?2 AS BIGINT) IS NULL OR ts < ?2) \
                         AND (CAST(?3 AS TEXT) IS NULL OR session_id = ?3) \
                         AND (CAST(?4 AS TEXT) IS NULL OR end_user = ?4) \
                         AND (CAST(?5 AS TEXT) IS NULL OR tag = ?5) {team_sql} \
                         GROUP BY {group} ORDER BY sum(cost_micros) DESC, count(*) DESC LIMIT ?6"
                    ),
                    &args,
                    |r| {
                        let avg: Option<f64> = r.get(8)?;
                        Ok(UsageAttributionSummary {
                            value: r.get(0)?,
                            requests: r.get_u64(1)?,
                            errors: r.get_u64(2)?,
                            input_tokens: r.get_u64(3)?,
                            output_tokens: r.get_u64(4)?,
                            cache_read_tokens: r.get_u64(5)?,
                            cache_write_tokens: r.get_u64(6)?,
                            cost_micros: r.get_u64(7)?,
                            avg_latency_ms: avg.unwrap_or(0.0).round().clamp(0.0, u32::MAX as f64)
                                as u32,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn usage_series(&self, since: i64, bucket_secs: i64) -> Result<Vec<UsageBucket>> {
        self.read(move |_s, conn| -> Result<Vec<UsageBucket>> {
            let bucket_secs = bucket_secs.max(60);
            conn.query_all(
                "SELECT (ts / ?2) * ?2 AS bucket, count(*), \
                        CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                        CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                        CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                 FROM usage WHERE ts >= ?1 GROUP BY bucket ORDER BY bucket ASC",
                db_params![since, bucket_secs],
                |r| {
                    let avg: f64 = r.get(8)?;
                    Ok(UsageBucket {
                        start: r.get(0)?,
                        requests: r.get_u64(1)?,
                        errors: r.get_u64(2)?,
                        input_tokens: r.get_u64(3)?,
                        output_tokens: r.get_u64(4)?,
                        cache_read_tokens: r.get_u64(5)?,
                        cache_write_tokens: r.get_u64(6)?,
                        cost_micros: r.get_u64(7)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_series_by_model(
        &self,
        since: i64,
        bucket_secs: i64,
    ) -> Result<Vec<UsageModelBucket>> {
        self.read(move |_s, conn| -> Result<Vec<UsageModelBucket>> {
            let bucket_secs = bucket_secs.max(60);
            conn.query_all(
                "SELECT (ts / ?2) * ?2 AS bucket, provider, model, count(*), \
                        CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                        CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                        CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                        CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                 FROM usage WHERE ts >= ?1 \
                 GROUP BY bucket, provider, model ORDER BY bucket ASC, provider ASC, model ASC",
                db_params![since, bucket_secs],
                |r| {
                    let avg: f64 = r.get(10)?;
                    Ok(UsageModelBucket {
                        start: r.get(0)?,
                        provider: r.get(1)?,
                        model: r.get(2)?,
                        requests: r.get_u64(3)?,
                        errors: r.get_u64(4)?,
                        input_tokens: r.get_u64(5)?,
                        output_tokens: r.get_u64(6)?,
                        cache_read_tokens: r.get_u64(7)?,
                        cache_write_tokens: r.get_u64(8)?,
                        cost_micros: r.get_u64(9)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn recent_usage_in_teams(
        &self,
        query: &UsageQuery,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageRecord>> {
        let query_owned = query.clone();
        let teams_owned = teams.map(Vec::from);
        self.read(move |_s, conn| -> Result<Vec<UsageRecord>> {
            let query = &query_owned;
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 13);
            let key_id = query.key_id.map(|k| k.to_string());
            let status = query
                .status
                .map(|status| DbValue::Text(StatusFilter::as_sql(status).to_string()))
                .unwrap_or(DbValue::Null);
            let mut args: Vec<DbValue> = vec![
                i64::try_from(query.limit).unwrap_or(i64::MAX).into(),
                query.since.into(),
                query.before_ts.into(),
                query.before_id.into(),
                query.provider.clone().into(),
                query.model.clone().into(),
                query.bare_model.clone().into(),
                key_id.into(),
                status,
                query.session_id.clone().into(),
                query.end_user.clone().into(),
                query.tag.clone().into(),
            ];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT {USAGE_COLUMNS} FROM usage \
                     WHERE {} \
                     AND (CAST(?3 AS BIGINT) IS NULL OR ts < ?3 OR (CAST(?4 AS BIGINT) IS NOT NULL AND ts = ?3 AND id < ?4)) \
                     AND (CAST(?5 AS TEXT) IS NULL OR provider = ?5) \
                     AND (CAST(?6 AS TEXT) IS NULL OR model = ?6 OR (CAST(?7 AS TEXT) IS NOT NULL AND model = ?7)) \
                     AND (CAST(?8 AS TEXT) IS NULL OR key_id = ?8) \
                     AND (CAST(?9 AS TEXT) IS NULL \
                          OR (?9 = 'success' AND status BETWEEN 200 AND 299 AND error IS NULL) \
                          OR (?9 = 'error' AND (status >= 400 OR error IS NOT NULL))) \
                     AND (CAST(?10 AS TEXT) IS NULL OR session_id = ?10) \
                     AND (CAST(?11 AS TEXT) IS NULL OR end_user = ?11) \
                     AND (CAST(?12 AS TEXT) IS NULL OR tag = ?12) \
                     {team_sql} \
                     ORDER BY ts DESC, id DESC LIMIT ?1",
                    since_filter(2)
                ),
                &args,
                row_to_usage,
            )
        })
        .await
    }

    pub async fn usage_summary_in_teams(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageSummary>> {
        let teams_owned = teams.map(Vec::from);
        self.read(move |_s, conn| -> Result<Vec<UsageSummary>> {
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 2);
            let mut args: Vec<DbValue> = vec![since.into()];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT provider, model, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE {} {team_sql} \
                     GROUP BY provider, model ORDER BY provider ASC, model ASC",
                    since_filter(1)
                ),
                &args,
                |r| {
                    let avg: f64 = r.get(9)?;
                    Ok(UsageSummary {
                        provider: r.get(0)?,
                        model: r.get(1)?,
                        requests: r.get_u64(2)?,
                        errors: r.get_u64(3)?,
                        input_tokens: r.get_u64(4)?,
                        output_tokens: r.get_u64(5)?,
                        cache_read_tokens: r.get_u64(6)?,
                        cache_write_tokens: r.get_u64(7)?,
                        cost_micros: r.get_u64(8)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn unrouted_reasons_in_teams(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UnroutedReason>> {
        let teams_owned = teams.map(Vec::from);
        self.read(move |_s, conn| -> Result<Vec<UnroutedReason>> {
            let teams = teams_owned.as_deref();

            let (team_sql, team_args) = team_filter(teams, 2);
            let mut args: Vec<DbValue> = vec![since.into()];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT coalesce(unrouted_reason, 'other'), count(*), max(ts), \
                            max(requested_model), max(error) \
                     FROM usage WHERE provider = '' AND {}{team_sql} \
                     GROUP BY coalesce(unrouted_reason, 'other') \
                     ORDER BY count(*) DESC",
                    since_filter(1),
                ),
                &args,
                |r| {
                    Ok(UnroutedReason {
                        reason: r.get(0)?,
                        requests: r.get_u64(1)?,
                        last_ts: r.get(2)?,
                        sample_model: r.get(3)?,
                        sample_error: r.get(4)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_summary_by_connection(
        &self,
        since: Option<i64>,
        teams: Option<&[Uuid]>,
    ) -> Result<Vec<UsageSummaryByConnection>> {
        let teams_owned = teams.map(Vec::from);
        self.read(
            move |_s, conn| -> Result<Vec<UsageSummaryByConnection>> {
                let teams = teams_owned.as_deref();

                let (team_sql, team_args) = team_filter(teams, 2);
                let mut args: Vec<DbValue> = vec![since.into()];
                args.extend(team_args);
                conn.query_all(
                    &format!(
                        "SELECT connection_id, provider, model, count(*), \
                                CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                                CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                                CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                                CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                         FROM usage WHERE {} {team_sql} \
                         GROUP BY connection_id, provider, model \
                         ORDER BY provider ASC, model ASC, connection_id ASC",
                        since_filter(1)
                    ),
                    &args,
                    |r| {
                        let avg: f64 = r.get(10)?;
                        Ok(UsageSummaryByConnection {
                            connection_id: opt_uuid_col(r.get(0)?)?,
                            provider: r.get(1)?,
                            model: r.get(2)?,
                            requests: r.get_u64(3)?,
                            errors: r.get_u64(4)?,
                            input_tokens: r.get_u64(5)?,
                            output_tokens: r.get_u64(6)?,
                            cache_read_tokens: r.get_u64(7)?,
                            cache_write_tokens: r.get_u64(8)?,
                            cost_micros: r.get_u64(9)?,
                            avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                        })
                    },
                )
            },
        )
        .await
    }

    pub async fn usage_series_in_teams(
        &self,
        since: i64,
        bucket_secs: i64,
        teams: Option<&[Uuid]>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<UsageBucket>> {
        let teams_owned = teams.map(Vec::from);
        self.read(move |_s, conn| -> Result<Vec<UsageBucket>> {
            let teams = teams_owned.as_deref();

            let bucket_secs = bucket_secs.max(60);
            let (team_sql, team_args) = team_filter(teams, 4);
            let mut args: Vec<DbValue> = vec![
                bucket_secs.into(),
                since.into(),
                connection_id.map(|id| id.to_string()).into(),
            ];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT (ts / ?1) * ?1 AS bucket, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE ts >= ?2 AND (CAST(?3 AS TEXT) IS NULL OR connection_id = ?3) {team_sql} \
                     GROUP BY bucket ORDER BY bucket ASC"
                ),
                &args,
                |r| {
                    let avg: f64 = r.get(8)?;
                    Ok(UsageBucket {
                        start: r.get(0)?,
                        requests: r.get_u64(1)?,
                        errors: r.get_u64(2)?,
                        input_tokens: r.get_u64(3)?,
                        output_tokens: r.get_u64(4)?,
                        cache_read_tokens: r.get_u64(5)?,
                        cache_write_tokens: r.get_u64(6)?,
                        cost_micros: r.get_u64(7)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn usage_series_by_model_in_teams(
        &self,
        since: i64,
        bucket_secs: i64,
        teams: Option<&[Uuid]>,
        connection_id: Option<Uuid>,
    ) -> Result<Vec<UsageModelBucket>> {
        let teams_owned = teams.map(Vec::from);
        self.read(move |_s, conn| -> Result<Vec<UsageModelBucket>> {
            let teams = teams_owned.as_deref();

            let bucket_secs = bucket_secs.max(60);
            let (team_sql, team_args) = team_filter(teams, 4);
            let mut args: Vec<DbValue> = vec![
                bucket_secs.into(),
                since.into(),
                connection_id.map(|id| id.to_string()).into(),
            ];
            args.extend(team_args);
            conn.query_all(
                &format!(
                    "SELECT (ts / ?1) * ?1 AS bucket, provider, model, count(*), \
                            CAST(COALESCE(sum(CASE WHEN status >= 400 OR error IS NOT NULL THEN 1 ELSE 0 END), 0) AS BIGINT), \
                            CAST(COALESCE(sum(input_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(output_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_read_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cache_write_tokens), 0) AS BIGINT), \
                            CAST(COALESCE(sum(cost_micros), 0) AS BIGINT), \
                            CAST(COALESCE(avg(latency_ms), 0) AS DOUBLE PRECISION) \
                     FROM usage WHERE ts >= ?2 AND (CAST(?3 AS TEXT) IS NULL OR connection_id = ?3) {team_sql} \
                     GROUP BY bucket, provider, model ORDER BY bucket ASC, provider ASC, model ASC"
                ),
                &args,
                |r| {
                    let avg: f64 = r.get(10)?;
                    Ok(UsageModelBucket {
                        start: r.get(0)?,
                        provider: r.get(1)?,
                        model: r.get(2)?,
                        requests: r.get_u64(3)?,
                        errors: r.get_u64(4)?,
                        input_tokens: r.get_u64(5)?,
                        output_tokens: r.get_u64(6)?,
                        cache_read_tokens: r.get_u64(7)?,
                        cache_write_tokens: r.get_u64(8)?,
                        cost_micros: r.get_u64(9)?,
                        avg_latency_ms: avg.round().clamp(0.0, u32::MAX as f64) as u32,
                    })
                },
            )
        })
        .await
    }

    pub async fn delete_usage(&self, id: i64) -> Result<bool> {
        self.write(move |s| -> Result<bool> {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            lock_captures_shared(&mut tx)?;
            let request_id: Option<String> = tx.query_optional(
                "SELECT request_id FROM usage WHERE id = ?1",
                db_params![id],
                |r| r.get(0),
            )?;
            let Some(request_id) = request_id else {
                return Ok(false);
            };
            if !request_id.is_empty() {
                lock_request(&mut tx, &request_id)?;
            }
            let removed = tx.execute("DELETE FROM usage WHERE id = ?1", db_params![id])?;
            if removed == 0 {
                return Ok(false);
            }
            if !request_id.is_empty() {
                tx.execute(
                    "DELETE FROM attempts WHERE request_id = ?1",
                    db_params![request_id.as_str()],
                )?;
                tx.execute(
                    "DELETE FROM request_captures WHERE request_id = ?1",
                    db_params![request_id.as_str()],
                )?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await
    }
}

const USAGE_COLUMNS: &str = "id, ts, request_id, provider, model, connection_id, endpoint, \
     input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, latency_ms, ttft_ms, \
     status, streamed, error, key_id, cost_micros, upstream_ms, trace_id, requested_model, \
     finish_reason, reasoning_effort, reasoning_tokens, session_id, end_user, tag, \
     fallback_reason, unrouted_reason, resolved_ref, route_trail";

fn row_to_usage(r: &DbRow<'_>) -> Result<UsageRecord> {
    let cid: Option<String> = r.get(5)?;
    let rid: String = r.get(2)?;
    let kid: Option<String> = r.get(16)?;
    Ok(UsageRecord {
        id: r.get(0)?,
        ts: r.get(1)?,
        request_id: Uuid::parse_str(&rid).ok(),
        trace_id: r.get(19)?,
        provider: r.get(3)?,
        model: r.get(4)?,
        connection_id: cid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
        endpoint: r.get(6)?,
        input_tokens: r.get(7)?,
        output_tokens: r.get(8)?,
        cache_read_tokens: r.get(9)?,
        cache_write_tokens: r.get(10)?,
        latency_ms: r.get(11)?,
        ttft_ms: r.get(12)?,
        status: r.get(13)?,
        streamed: r.get::<i64>(14)? != 0,
        error: r.get(15)?,
        key_id: kid.as_deref().and_then(|s| Uuid::parse_str(s).ok()),
        cost_micros: r.get_u64(17)?,
        upstream_ms: r.get(18)?,
        requested_model: r.get(20)?,
        finish_reason: r.get(21)?,
        reasoning_effort: r.get(22)?,
        reasoning_tokens: r.get(23)?,
        session_id: r.get(24)?,
        end_user: r.get(25)?,
        tag: r.get(26)?,
        fallback_reason: r.get(27)?,
        unrouted_reason: r.get(28)?,
        resolved_ref: r.get(29)?,
        route_trail: r.get(30)?,
    })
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
