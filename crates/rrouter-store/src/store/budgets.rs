use crate::backend::DbRow;
use crate::db_params;
use crate::store::combos::validate_anchor;
use crate::store::{now, uuid_col, Store};
use rrouter_core::{Error, Result};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BudgetWindow {
    #[default]
    Total,
    Daily,
    Weekly,
    Monthly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuota {
    pub connection_id: Uuid,
    pub window: BudgetWindow,
    pub max_requests: u64,
    pub max_tokens: u64,
    pub max_cost_micros: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountUsage {
    pub connection_id: Uuid,
    pub requests: u64,
    pub tokens: u64,
    pub cost_micros: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountQuotaState {
    pub quota: AccountQuota,
    pub usage: AccountUsage,
    pub exhausted: bool,
    pub resets_at: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExhaustedAccounts {
    pub connections: std::collections::HashSet<Uuid>,
    pub retry_after_secs: Option<u64>,
}

impl BudgetWindow {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Total => "total",
            Self::Daily => "daily",
            Self::Weekly => "weekly",
            Self::Monthly => "monthly",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "total" => Some(Self::Total),
            "daily" => Some(Self::Daily),
            "weekly" => Some(Self::Weekly),
            "monthly" => Some(Self::Monthly),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_default()
    }
}

pub fn window_start(window: BudgetWindow, now: i64) -> Option<i64> {
    const DAY: i64 = 86_400;
    let days = now.div_euclid(DAY);
    let first_day = match window {
        BudgetWindow::Total => return None,
        BudgetWindow::Daily => days,
        BudgetWindow::Weekly => days - (days + 3).rem_euclid(7),
        BudgetWindow::Monthly => {
            let (year, month, _) = civil_from_days(days);
            days_from_civil(year, month, 1)
        }
    };
    Some(first_day * DAY)
}

pub fn window_reset(window: BudgetWindow, start: i64) -> Option<i64> {
    const DAY: i64 = 86_400;
    match window {
        BudgetWindow::Total => None,
        BudgetWindow::Daily => Some(start + DAY),
        BudgetWindow::Weekly => Some(start + 7 * DAY),
        BudgetWindow::Monthly => {
            let (year, month, _) = civil_from_days(start.div_euclid(DAY));
            let next_month = if month == 12 {
                days_from_civil(year + 1, 1, 1)
            } else {
                days_from_civil(year, month + 1, 1)
            };
            Some(next_month * DAY)
        }
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetScope {
    Key,
    Team,
}

impl BudgetScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Team => "team",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetUtilisation {
    pub scope: BudgetScope,
    pub id: Uuid,
    pub team_id: Option<Uuid>,
    pub name: String,
    pub window: BudgetWindow,
    pub window_start: Option<i64>,
    pub resets_at: Option<i64>,
    pub tokens_used: u64,
    pub tokens_limit: u64,
    pub cost_micros_used: u64,
    pub cost_micros_limit: u64,
}

impl BudgetUtilisation {
    pub fn tokens_ratio(&self) -> Option<f64> {
        (self.tokens_limit > 0).then(|| self.tokens_used as f64 / self.tokens_limit as f64)
    }

    pub fn cost_ratio(&self) -> Option<f64> {
        (self.cost_micros_limit > 0)
            .then(|| self.cost_micros_used as f64 / self.cost_micros_limit as f64)
    }

    pub fn ratio(&self) -> Option<f64> {
        match (self.tokens_ratio(), self.cost_ratio()) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }
}

impl Store {
    pub async fn set_account_quota(&self, quota: &AccountQuota) -> Result<()> {
        let quota_owned = quota.clone();
        self.write(move |s| -> Result<()> {
            let quota = &quota_owned;

            s.db_conn()?.execute(
                "INSERT INTO account_quotas \
                 (connection_id, window, max_requests, max_tokens, max_cost_micros, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(connection_id) DO UPDATE SET window = excluded.window, \
                 max_requests = excluded.max_requests, max_tokens = excluded.max_tokens, \
                 max_cost_micros = excluded.max_cost_micros, updated_at = excluded.updated_at",
                db_params![
                    quota.connection_id.to_string(),
                    quota.window.as_str(),
                    quota.max_requests.min(i64::MAX as u64) as i64,
                    quota.max_tokens.min(i64::MAX as u64) as i64,
                    quota.max_cost_micros.min(i64::MAX as u64) as i64,
                    now(),
                ],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn clear_account_quota(&self, id: Uuid) -> Result<()> {
        self.write(move |s| -> Result<()> {
            s.db_conn()?.execute(
                "DELETE FROM account_quotas WHERE connection_id = ?1",
                db_params![id.to_string()],
            )?;
            s.bump_config();
            Ok(())
        })
        .await
    }

    pub async fn account_quotas(&self) -> Result<Vec<AccountQuota>> {
        self.read(move |_s, conn| -> Result<Vec<AccountQuota>> {
            conn.query_all(
                "SELECT connection_id, window, max_requests, max_tokens, max_cost_micros \
                 FROM account_quotas ORDER BY connection_id",
                db_params![],
                |r| {
                    Ok(AccountQuota {
                        connection_id: Uuid::parse_str(&r.get::<String>(0)?).unwrap_or_default(),
                        window: BudgetWindow::from_stored(&r.get::<String>(1)?),
                        max_requests: r.get::<i64>(2)?.max(0) as u64,
                        max_tokens: r.get::<i64>(3)?.max(0) as u64,
                        max_cost_micros: r.get::<i64>(4)?.max(0) as u64,
                    })
                },
            )
        })
        .await
    }

    pub async fn account_usage_by_connection(
        &self,
        since: Option<i64>,
    ) -> Result<std::collections::HashMap<Uuid, AccountUsage>> {
        self.read(
            move |_s, conn| -> Result<std::collections::HashMap<Uuid, AccountUsage>> {
                let rows = conn.query_all(
                    "SELECT connection_id, count(*), \
                     CAST(COALESCE(sum(input_tokens + output_tokens + \
                     cache_read_tokens + cache_write_tokens), 0) AS BIGINT), \
                     CAST(COALESCE(sum(cost_micros), 0) AS BIGINT) FROM usage \
                     WHERE connection_id IS NOT NULL AND ts >= ?1 GROUP BY connection_id",
                    db_params![since.unwrap_or(i64::MIN)],
                    |r| {
                        Ok((
                            r.get::<String>(0)?,
                            r.get::<i64>(1)?,
                            r.get::<i64>(2)?,
                            r.get::<i64>(3)?,
                        ))
                    },
                )?;
                let mut out = std::collections::HashMap::new();
                for (raw, requests, tokens, cost_micros) in rows {
                    let Ok(id) = Uuid::parse_str(&raw) else {
                        continue;
                    };
                    out.insert(
                        id,
                        AccountUsage {
                            connection_id: id,
                            requests: requests.max(0) as u64,
                            tokens: tokens.max(0) as u64,
                            cost_micros: cost_micros.max(0) as u64,
                        },
                    );
                }
                Ok(out)
            },
        )
        .await
    }

    pub async fn account_quota_states(&self) -> Result<Vec<AccountQuotaState>> {
        let quotas = self.account_quotas().await?;
        self.account_quota_states_for(&quotas).await
    }

    pub async fn account_quota_states_for(
        &self,
        quotas: &[AccountQuota],
    ) -> Result<Vec<AccountQuotaState>> {
        if quotas.is_empty() {
            return Ok(Vec::new());
        }
        let now = now();
        let mut spent: std::collections::HashMap<
            Option<i64>,
            std::collections::HashMap<Uuid, AccountUsage>,
        > = std::collections::HashMap::new();
        let mut states = Vec::with_capacity(quotas.len());
        for quota in quotas {
            let since = window_start(quota.window, now);
            if let std::collections::hash_map::Entry::Vacant(slot) = spent.entry(since) {
                slot.insert(self.account_usage_by_connection(since).await?);
            }
            let usage = spent
                .get(&since)
                .and_then(|m| m.get(&quota.connection_id))
                .cloned()
                .unwrap_or(AccountUsage {
                    connection_id: quota.connection_id,
                    ..AccountUsage::default()
                });
            let exhausted = (quota.max_requests > 0 && usage.requests >= quota.max_requests)
                || (quota.max_tokens > 0 && usage.tokens >= quota.max_tokens)
                || (quota.max_cost_micros > 0 && usage.cost_micros >= quota.max_cost_micros);
            let resets_at = since.and_then(|start| window_reset(quota.window, start));
            states.push(AccountQuotaState {
                quota: quota.clone(),
                usage,
                exhausted,
                resets_at,
            });
        }
        Ok(states)
    }

    pub async fn exhausted_accounts(&self) -> Result<ExhaustedAccounts> {
        let now = now();
        let mut out = ExhaustedAccounts::default();
        for state in self.account_quota_states().await? {
            if !state.exhausted {
                continue;
            }
            out.connections.insert(state.quota.connection_id);
            let wait = state
                .resets_at
                .map(|reset| (reset - now).max(1) as u64)
                .unwrap_or(60);
            out.retry_after_secs = Some(out.retry_after_secs.map_or(wait, |s| s.min(wait)));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use crate::store::{window_reset, window_start, BudgetWindow};

    const fn ts(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        let yy = if mo <= 2 { y - 1 } else { y };
        let era = yy / 400;
        let yoe = yy - era * 400;
        let mp = (mo + 9) % 12;
        let doy = (153 * mp + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146_097 + doe - 719_468;
        days * 86_400 + h * 3_600 + mi * 60
    }

    #[test]
    fn total_is_all_time() {
        assert_eq!(
            window_start(BudgetWindow::Total, ts(2025, 6, 15, 12, 0)),
            None
        );
    }

    #[test]
    fn daily_starts_at_utc_midnight() {
        let now = ts(2025, 6, 15, 12, 34);
        assert_eq!(
            window_start(BudgetWindow::Daily, now),
            Some(ts(2025, 6, 15, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2025, 6, 16, 0, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2025, 6, 16, 0, 0) - 1),
            Some(ts(2025, 6, 15, 0, 0))
        );
    }

    #[test]
    fn weekly_starts_on_monday() {
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 16, 9, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 22, 23, 59)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 23, 0, 0)),
            Some(ts(2025, 6, 23, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(2025, 6, 23, 0, 0) - 1),
            Some(ts(2025, 6, 16, 0, 0))
        );
    }

    #[test]
    fn reset_is_the_end_of_the_window() {
        assert_eq!(
            window_reset(BudgetWindow::Total, ts(2025, 6, 15, 0, 0)),
            None
        );
        assert_eq!(
            window_reset(BudgetWindow::Daily, ts(2025, 6, 15, 0, 0)),
            Some(ts(2025, 6, 16, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Weekly, ts(2025, 6, 16, 0, 0)),
            Some(ts(2025, 6, 23, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Monthly, ts(2025, 6, 1, 0, 0)),
            Some(ts(2025, 7, 1, 0, 0))
        );
        assert_eq!(
            window_reset(BudgetWindow::Monthly, ts(2025, 12, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
        let start = window_start(BudgetWindow::Monthly, ts(2025, 1, 31, 23, 0)).expect("start");
        assert_eq!(
            window_reset(BudgetWindow::Monthly, start),
            window_start(BudgetWindow::Monthly, ts(2025, 2, 1, 0, 0))
        );
    }

    #[test]
    fn weekly_handles_the_unix_epoch_weekday() {
        assert_eq!(
            window_start(BudgetWindow::Weekly, 0),
            Some(ts(1969, 12, 29, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, ts(1970, 1, 4, 23, 0)),
            Some(ts(1969, 12, 29, 0, 0))
        );
    }

    #[test]
    fn monthly_starts_on_the_first() {
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2025, 6, 15, 12, 0)),
            Some(ts(2025, 6, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2025, 7, 1, 0, 0)),
            Some(ts(2025, 7, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2025, 7, 1, 0, 0) - 1),
            Some(ts(2025, 6, 1, 0, 0))
        );
    }

    #[test]
    fn monthly_rolls_over_january_first() {
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2026, 1, 1, 0, 0) - 1),
            Some(ts(2025, 12, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2026, 1, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
    }

    #[test]
    fn daily_and_weekly_roll_over_the_year_end() {
        let now = ts(2025, 12, 31, 18, 0);
        assert_eq!(
            window_start(BudgetWindow::Daily, now),
            Some(ts(2025, 12, 31, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Weekly, now),
            Some(ts(2025, 12, 29, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Daily, ts(2026, 1, 1, 0, 0)),
            Some(ts(2026, 1, 1, 0, 0))
        );
    }

    #[test]
    fn leap_day_is_a_real_month_boundary() {
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2024, 3, 1, 0, 0) - 1),
            Some(ts(2024, 2, 1, 0, 0))
        );
        assert_eq!(
            window_start(BudgetWindow::Monthly, ts(2024, 2, 29, 12, 0)),
            Some(ts(2024, 2, 1, 0, 0))
        );
    }

    #[test]
    fn stored_unknown_window_reads_as_total() {
        assert_eq!(BudgetWindow::from_stored("hourly"), BudgetWindow::Total);
        assert_eq!(BudgetWindow::parse("hourly"), None);
        assert_eq!(BudgetWindow::parse("monthly"), Some(BudgetWindow::Monthly));
    }
}

pub const MAX_QUOTA_PING_MODEL: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaPingMode {
    Off,
    Reset,
    Schedule,
    Smart,
}

impl QuotaPingMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Reset => "reset",
            Self::Schedule => "schedule",
            Self::Smart => "smart",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "off" => Some(Self::Off),
            "reset" => Some(Self::Reset),
            "schedule" => Some(Self::Schedule),
            "smart" => Some(Self::Smart),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Off)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaPing {
    pub connection_id: Uuid,
    pub mode: QuotaPingMode,
    pub anchor: String,
    pub timezone: String,
    pub window_hours: f64,
    pub slots_per_day: u32,
    pub ping_model: Option<String>,
    pub last_ping_at: Option<i64>,
    pub last_ping_reset_at: Option<i64>,
    pub last_ping_slot: Option<String>,
    pub last_error: Option<String>,
    pub updated_at: i64,
}

impl QuotaPing {
    pub fn defaults(connection_id: Uuid) -> Self {
        Self {
            connection_id,
            mode: QuotaPingMode::Off,
            anchor: "09:30".into(),
            timezone: "UTC".into(),
            window_hours: 5.0,
            slots_per_day: 3,
            ping_model: None,
            last_ping_at: None,
            last_ping_reset_at: None,
            last_ping_slot: None,
            last_error: None,
            updated_at: 0,
        }
    }
}

impl Store {
    pub async fn quota_pings(&self) -> Result<Vec<QuotaPing>> {
        self.write(move |s| -> Result<Vec<QuotaPing>> {
            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                 ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                 updated_at FROM quota_pings ORDER BY connection_id ASC",
                db_params![],
                row_to_quota_ping,
            )
        })
        .await
    }

    pub async fn quota_ping(&self, connection_id: Uuid) -> Result<Option<QuotaPing>> {
        self.write(move |s| -> Result<Option<QuotaPing>> {
            let mut conn = s.db_conn()?;
            conn.query_optional(
                "SELECT connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                 ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                 updated_at FROM quota_pings WHERE connection_id = ?1",
                db_params![connection_id.to_string()],
                row_to_quota_ping,
            )
        })
        .await
    }

    pub async fn upsert_quota_ping(&self, ping: &QuotaPing) -> Result<QuotaPing> {
        let ping_owned = ping.clone();
        self.write_async(move |s| async move {
            let ping = &ping_owned;

            let anchor = validate_anchor(&ping.anchor)?;
            let timezone = ping.timezone.trim();
            if timezone.is_empty() || timezone.chars().count() > 100 {
                return Err(Error::BadRequest(
                    "a timezone is required (at most 100 characters)".into(),
                ));
            }
            if !(0.5..=24.0).contains(&ping.window_hours) {
                return Err(Error::BadRequest(
                    "window_hours must be between 0.5 and 24".into(),
                ));
            }
            let max_slots = (24.0 / ping.window_hours).floor() as u32;
            if ping.slots_per_day == 0 || ping.slots_per_day > max_slots.max(1) {
                return Err(Error::BadRequest(format!(
                    "slots_per_day must be between 1 and {max_slots}"
                )));
            }
            let ping_model = ping
                .ping_model
                .as_deref()
                .map(str::trim)
                .filter(|model| !model.is_empty());
            if ping_model.is_some_and(|model| model.chars().count() > MAX_QUOTA_PING_MODEL) {
                return Err(Error::BadRequest(format!(
                    "ping_model is limited to {MAX_QUOTA_PING_MODEL} characters"
                )));
            }
            let stamp = now();
            {
                let mut conn = s.db_conn()?;
                conn.execute(
                    "INSERT INTO quota_pings \
                     (connection_id, mode, anchor, timezone, window_hours, slots_per_day, \
                      ping_model, last_ping_at, last_ping_reset_at, last_ping_slot, last_error, \
                      updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
                     ON CONFLICT(connection_id) DO UPDATE SET mode = excluded.mode, \
                     anchor = excluded.anchor, timezone = excluded.timezone, \
                     window_hours = excluded.window_hours, slots_per_day = excluded.slots_per_day, \
                     ping_model = excluded.ping_model, updated_at = excluded.updated_at",
                    db_params![
                        ping.connection_id.to_string(),
                        ping.mode.as_str(),
                        anchor,
                        timezone,
                        ping.window_hours,
                        ping.slots_per_day as i64,
                        ping_model,
                        ping.last_ping_at,
                        ping.last_ping_reset_at,
                        ping.last_ping_slot.as_deref(),
                        ping.last_error.as_deref(),
                        stamp
                    ],
                )?;
            }
            s.quota_ping(ping.connection_id)
                .await?
                .ok_or_else(|| Error::Store("quota ping vanished after upsert".into()))
        })
        .await
    }

    pub async fn record_quota_ping(
        &self,
        connection_id: Uuid,
        last_ping_at: Option<i64>,
        last_ping_reset_at: Option<i64>,
        last_ping_slot: Option<&str>,
        last_error: Option<&str>,
    ) -> Result<()> {
        let last_ping_slot_owned = last_ping_slot.map(str::to_owned);
        let last_error_owned = last_error.map(str::to_owned);
        self.write(move |s| -> Result<()> {
            let last_ping_slot = last_ping_slot_owned.as_deref();
            let last_error = last_error_owned.as_deref();

            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE quota_pings SET last_ping_at = COALESCE(?2, last_ping_at), \
                 last_ping_reset_at = COALESCE(?3, last_ping_reset_at), \
                 last_ping_slot = COALESCE(?4, last_ping_slot), last_error = ?5, \
                 updated_at = ?6 WHERE connection_id = ?1",
                db_params![
                    connection_id.to_string(),
                    last_ping_at,
                    last_ping_reset_at,
                    last_ping_slot,
                    last_error,
                    now()
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_quota_ping_schedule(&self, connection_id: Uuid) -> Result<()> {
        self.write(move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE quota_pings SET last_ping_reset_at = NULL, last_ping_slot = NULL, \
                 last_error = NULL, updated_at = ?2 WHERE connection_id = ?1",
                db_params![connection_id.to_string(), now()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn insert_quota_ping_sample(
        &self,
        connection_id: Uuid,
        window_id: &str,
        used_percent: f64,
        resets_at: Option<i64>,
        sampled_at: i64,
    ) -> Result<()> {
        let window_id_owned = window_id.to_string();
        self.write(move |s| -> Result<()> {
            let window_id = window_id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO quota_ping_samples \
                 (connection_id, window_id, used_percent, resets_at, sampled_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                db_params![
                    connection_id.to_string(),
                    window_id,
                    used_percent,
                    resets_at,
                    sampled_at
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn quota_ping_history(
        &self,
        connection_id: Uuid,
        window_id: &str,
        since: i64,
    ) -> Result<Vec<(i64, f64)>> {
        let window_id_owned = window_id.to_string();
        self.write(move |s| -> Result<Vec<(i64, f64)>> {
            let window_id = window_id_owned.as_str();

            let mut conn = s.db_conn()?;
            conn.query_all(
                "SELECT (sampled_at / 86400) * 86400 AS day, max(used_percent) \
                 FROM quota_ping_samples \
                 WHERE connection_id = ?1 AND window_id = ?2 AND sampled_at >= ?3 \
                 GROUP BY day ORDER BY day ASC",
                db_params![connection_id.to_string(), window_id, since],
                |r| Ok((r.get::<i64>(0)?, r.get::<f64>(1)?)),
            )
        })
        .await
    }
}

fn row_to_quota_ping(r: &DbRow<'_>) -> Result<QuotaPing> {
    Ok(QuotaPing {
        connection_id: uuid_col(r.get(0)?)?,
        mode: QuotaPingMode::from_stored(&r.get::<String>(1)?),
        anchor: r.get(2)?,
        timezone: r.get(3)?,
        window_hours: r.get(4)?,
        slots_per_day: r.get::<i64>(5)?.max(0) as u32,
        ping_model: r.get(6)?,
        last_ping_at: r.get(7)?,
        last_ping_reset_at: r.get(8)?,
        last_ping_slot: r.get(9)?,
        last_error: r.get(10)?,
        updated_at: r.get(11)?,
    })
}
