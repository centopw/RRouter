use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, params_from_iter, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::migrations;
use crate::store::Store;

pub const MAX_EVAL_NAME: usize = 80;
pub const MAX_EVAL_TEXT: usize = 8_000;
pub const MAX_EVAL_MODEL: usize = 200;
pub const MAX_EVAL_SYSTEM_PROMPT: usize = 16_000;
pub const MAX_EVAL_CASES: usize = 200;
pub const EVAL_RUN_PAGE: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalRunStatus {
    Pending,
    Running,
    Completed,
    Failed,
}

impl EvalRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "pending" => Some(Self::Pending),
            "running" => Some(Self::Running),
            "completed" => Some(Self::Completed),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Failed)
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalSuite {
    pub id: Uuid,
    pub name: String,
    pub description: Option<String>,
    pub system_prompt: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EvalCase {
    pub id: Uuid,
    pub suite_id: Uuid,
    pub name: Option<String>,
    pub input: String,
    pub expected: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvalRun {
    pub id: Uuid,
    pub suite_id: Uuid,
    pub model: String,
    pub judge_model: Option<String>,
    pub status: EvalRunStatus,
    pub created_at: i64,
    pub completed_at: Option<i64>,
    pub summary: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EvalResult {
    pub id: Uuid,
    pub run_id: Uuid,
    pub case_id: Uuid,
    pub case_name: Option<String>,
    pub case_input: String,
    pub output: Option<String>,
    pub score: Option<f64>,
    pub latency_ms: Option<u32>,
    pub error: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct EvalSummary {
    pub cases: usize,
    pub passed: usize,
    pub failed: usize,
    pub unscored: usize,
    pub errors: usize,
    pub duration_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl EvalSummary {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "cases": self.cases,
            "passed": self.passed,
            "failed": self.failed,
            "unscored": self.unscored,
            "errors": self.errors,
            "duration_ms": self.duration_ms,
            "error": self.error,
        })
    }
}

const SUITE_COLUMNS: &str = "id, name, description, system_prompt, created_at, updated_at";
const CASE_COLUMNS: &str = "id, suite_id, name, input, expected, created_at";
const RUN_COLUMNS: &str =
    "id, suite_id, model, status, created_at, completed_at, summary, judge_model";

fn row_to_suite(r: &Row<'_>) -> rusqlite::Result<EvalSuite> {
    Ok(EvalSuite {
        id: uuid_col(0, r.get(0)?)?,
        name: r.get(1)?,
        description: r.get(2)?,
        system_prompt: r.get(3)?,
        created_at: r.get(4)?,
        updated_at: r.get(5)?,
    })
}

fn row_to_case(r: &Row<'_>) -> rusqlite::Result<EvalCase> {
    Ok(EvalCase {
        id: uuid_col(0, r.get(0)?)?,
        suite_id: uuid_col(1, r.get(1)?)?,
        name: r.get(2)?,
        input: r.get(3)?,
        expected: r.get(4)?,
        created_at: r.get(5)?,
    })
}

fn row_to_run(r: &Row<'_>) -> rusqlite::Result<EvalRun> {
    let status: String = r.get(3)?;
    let summary: Option<String> = r.get(6)?;
    Ok(EvalRun {
        id: uuid_col(0, r.get(0)?)?,
        suite_id: uuid_col(1, r.get(1)?)?,
        model: r.get(2)?,
        judge_model: r.get(7)?,
        status: EvalRunStatus::from_stored(&status),
        created_at: r.get(4)?,
        completed_at: r.get(5)?,
        summary: summary.and_then(|raw| serde_json::from_str(&raw).ok()),
    })
}

fn row_to_result(r: &Row<'_>) -> rusqlite::Result<EvalResult> {
    Ok(EvalResult {
        id: uuid_col(0, r.get(0)?)?,
        run_id: uuid_col(1, r.get(1)?)?,
        case_id: uuid_col(2, r.get(2)?)?,
        case_name: r.get(3)?,
        case_input: r.get(4)?,
        output: r.get(5)?,
        score: r.get(6)?,
        latency_ms: r.get(7)?,
        error: r.get(8)?,
        created_at: r.get(9)?,
    })
}

fn uuid_col(index: usize, raw: String) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(&raw).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(index, rusqlite::types::Type::Text, Box::new(e))
    })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn check_name(raw: &str, what: &str) -> Result<String> {
    let name = raw.trim().to_string();
    if name.is_empty() {
        return Err(Error::BadRequest(format!("a {what} is required")));
    }
    if name.chars().count() > MAX_EVAL_NAME {
        return Err(Error::BadRequest(format!(
            "a {what} is limited to {MAX_EVAL_NAME} characters"
        )));
    }
    Ok(name)
}

fn check_text(raw: &str, what: &str) -> Result<String> {
    let text = raw.trim().to_string();
    if text.is_empty() {
        return Err(Error::BadRequest(format!("a case {what} is required")));
    }
    if text.chars().count() > MAX_EVAL_TEXT {
        return Err(Error::BadRequest(format!(
            "a case {what} is limited to {MAX_EVAL_TEXT} characters"
        )));
    }
    Ok(text)
}

fn check_system_prompt(raw: Option<&str>) -> Result<Option<String>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let prompt = raw.trim();
    if prompt.is_empty() {
        return Ok(None);
    }
    if prompt.chars().count() > MAX_EVAL_SYSTEM_PROMPT {
        return Err(Error::BadRequest(format!(
            "a suite system prompt is limited to {MAX_EVAL_SYSTEM_PROMPT} characters"
        )));
    }
    Ok(Some(prompt.to_string()))
}

pub fn eval_passes(output: &str, expected: &str) -> bool {
    let expected = expected.trim();
    if expected.is_empty() {
        return true;
    }
    output.to_lowercase().contains(&expected.to_lowercase())
}

impl Store {
    pub async fn create_eval_suite(
        &self,
        name: &str,
        description: Option<&str>,
        system_prompt: Option<&str>,
    ) -> Result<EvalSuite> {
        let name = check_name(name, "suite name")?;
        if self.eval_suite_by_name(&name).await?.is_some() {
            return Err(Error::BadRequest("that suite name is already taken".into()));
        }
        let name_owned = name.to_string();
        let description_owned = description.map(str::to_owned);
        let system_prompt_owned = system_prompt.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<EvalSuite> {
            let name = name_owned.as_str();
            let description = description_owned.as_deref();
            let system_prompt = system_prompt_owned.as_deref();

            let stamp = now();
            let suite = EvalSuite {
                id: Uuid::new_v4(),
                name: name.to_string(),
                description: description
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string),
                system_prompt: check_system_prompt(system_prompt)?,
                created_at: stamp,
                updated_at: stamp,
            };
            s.conn()
                .execute(
                    "INSERT INTO eval_suites \
                 (id, name, description, system_prompt, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        suite.id.to_string(),
                        suite.name,
                        suite.description,
                        suite.system_prompt,
                        suite.created_at,
                        suite.updated_at
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(suite)
        })
        .await
    }

    pub async fn eval_suites(&self) -> Result<Vec<EvalSuite>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<EvalSuite>> {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {SUITE_COLUMNS} FROM eval_suites ORDER BY name ASC"
                ))
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map([], row_to_suite)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
        })
        .await
    }

    pub async fn eval_suite(&self, id: Uuid) -> Result<Option<EvalSuite>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Option<EvalSuite>> {
            conn.query_row(
                &format!("SELECT {SUITE_COLUMNS} FROM eval_suites WHERE id = ?1"),
                params![id.to_string()],
                row_to_suite,
            )
            .optional()
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn eval_suite_by_name(&self, name: &str) -> Result<Option<EvalSuite>> {
        let name_owned = name.to_string();
        crate::store::db_read(self, move |_s, conn| -> Result<Option<EvalSuite>> {
            let name = name_owned.as_str();

            conn.query_row(
                &format!("SELECT {SUITE_COLUMNS} FROM eval_suites WHERE name = ?1"),
                params![name.trim()],
                row_to_suite,
            )
            .optional()
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn update_eval_suite(
        &self,
        id: Uuid,
        name: Option<&str>,
        description: Option<Option<&str>>,
        system_prompt: Option<Option<&str>>,
    ) -> Result<Option<EvalSuite>> {
        let Some(mut suite) = self.eval_suite(id).await? else {
            return Ok(None);
        };
        if let Some(name) = name {
            let name = check_name(name, "suite name")?;
            if let Some(existing) = self.eval_suite_by_name(&name).await? {
                if existing.id != id {
                    return Err(Error::BadRequest("that suite name is already taken".into()));
                }
            }
            suite.name = name;
        }
        let description_owned = description.map(|v| v.map(str::to_owned));
        let system_prompt_owned = system_prompt.map(|v| v.map(str::to_owned));
        crate::store::db(self, move |s| -> Result<Option<EvalSuite>> {
            let description = description_owned.as_ref().map(|v| v.as_deref());
            let system_prompt = system_prompt_owned.as_ref().map(|v| v.as_deref());

            if let Some(description) = description {
                suite.description = description
                    .map(str::trim)
                    .filter(|d| !d.is_empty())
                    .map(str::to_string);
            }
            if let Some(system_prompt) = system_prompt {
                suite.system_prompt = check_system_prompt(system_prompt)?;
            }
            suite.updated_at = now();
            s.conn()
                .execute(
                    "UPDATE eval_suites SET name = ?2, description = ?3, system_prompt = ?4, \
                 updated_at = ?5 WHERE id = ?1",
                    params![
                        id.to_string(),
                        suite.name,
                        suite.description,
                        suite.system_prompt,
                        suite.updated_at
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(Some(suite))
        })
        .await
    }

    pub async fn delete_eval_suite(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| ->Result<bool> {
            let mut conn = s.conn();
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(migrations::db_err)?;
            let suite = id.to_string();
            let n = tx
                .execute("DELETE FROM eval_suites WHERE id = ?1", params![suite])
                .map_err(migrations::db_err)?;
            if n == 0 {
                return Ok(false);
            }
            tx.execute(
            "DELETE FROM eval_results WHERE run_id IN (SELECT id FROM eval_runs WHERE suite_id = ?1)",
            params![suite],
        )
        .map_err(migrations::db_err)?;
            tx.execute("DELETE FROM eval_runs WHERE suite_id = ?1", params![suite])
                .map_err(migrations::db_err)?;
            tx.execute("DELETE FROM eval_cases WHERE suite_id = ?1", params![suite])
                .map_err(migrations::db_err)?;
            tx.commit().map_err(migrations::db_err)?;
            Ok(true)
        }).await
    }

    pub async fn create_eval_case(
        &self,
        suite_id: Uuid,
        name: Option<&str>,
        input: &str,
        expected: Option<&str>,
    ) -> Result<EvalCase> {
        if self.eval_suite(suite_id).await?.is_none() {
            return Err(Error::NotFound(format!("suite {suite_id}")));
        }
        let count = self.eval_case_count(suite_id).await?;
        let name_owned = name.map(str::to_owned);
        let input_owned = input.to_string();
        let expected_owned = expected.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<EvalCase> {
            let name = name_owned.as_deref();
            let input = input_owned.as_str();
            let expected = expected_owned.as_deref();

            if count >= MAX_EVAL_CASES {
                return Err(Error::BadRequest(format!(
                    "a suite is limited to {MAX_EVAL_CASES} cases"
                )));
            }
            let case = EvalCase {
                id: Uuid::new_v4(),
                suite_id,
                name: name
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_string),
                input: check_text(input, "input")?,
                expected: match expected {
                    None => None,
                    Some(raw) if raw.trim().is_empty() => None,
                    Some(raw) => Some(check_text(raw, "expectation")?),
                },
                created_at: now(),
            };
            s.conn()
                .execute(
                    "INSERT INTO eval_cases (id, suite_id, name, input, expected, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        case.id.to_string(),
                        suite_id.to_string(),
                        case.name,
                        case.input,
                        case.expected,
                        case.created_at
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(case)
        })
        .await
    }

    pub async fn eval_cases(&self, suite_id: Uuid) -> Result<Vec<EvalCase>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<EvalCase>> {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {CASE_COLUMNS} FROM eval_cases WHERE suite_id = ?1 \
                 ORDER BY created_at ASC, rowid ASC"
                ))
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map(params![suite_id.to_string()], row_to_case)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
        })
        .await
    }

    pub async fn eval_case_count(&self, suite_id: Uuid) -> Result<usize> {
        crate::store::db_read(self, move |_s, conn| -> Result<usize> {
            conn.query_row(
                "SELECT count(*) FROM eval_cases WHERE suite_id = ?1",
                params![suite_id.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| usize::try_from(n).unwrap_or(0))
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn eval_case_counts(
        &self,
        suite_ids: Option<&[Uuid]>,
    ) -> Result<HashMap<Uuid, usize>> {
        let filter = match suite_ids {
            None => None,
            Some(ids) => {
                let unique = dedup_uuids(ids);
                if unique.is_empty() {
                    return Ok(HashMap::new());
                }
                Some(unique)
            }
        };
        crate::store::db_read(self, move |_s, conn| -> Result<HashMap<Uuid, usize>> {
            let mut out = HashMap::new();
            match filter {
                None => {
                    let mut stmt = conn
                        .prepare("SELECT suite_id, count(*) FROM eval_cases GROUP BY suite_id")
                        .map_err(migrations::db_err)?;
                    let rows = stmt
                        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                        .map_err(migrations::db_err)?;
                    for row in rows {
                        let (raw, count) = row.map_err(migrations::db_err)?;
                        if let Ok(id) = Uuid::parse_str(&raw) {
                            out.insert(id, usize::try_from(count).unwrap_or(0));
                        }
                    }
                }
                Some(ids) => {
                    let holes = in_placeholders(ids.len());
                    let sql = format!(
                        "SELECT suite_id, count(*) FROM eval_cases \
                         WHERE suite_id IN ({holes}) GROUP BY suite_id"
                    );
                    let mut stmt = conn.prepare(&sql).map_err(migrations::db_err)?;
                    let values: Vec<String> = ids.iter().map(Uuid::to_string).collect();
                    let rows = stmt
                        .query_map(params_from_iter(values.iter()), |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                        })
                        .map_err(migrations::db_err)?;
                    for row in rows {
                        let (raw, count) = row.map_err(migrations::db_err)?;
                        if let Ok(id) = Uuid::parse_str(&raw) {
                            out.insert(id, usize::try_from(count).unwrap_or(0));
                        }
                    }
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn delete_eval_case(&self, id: Uuid) -> Result<bool> {
        crate::store::db(self, move |s| -> Result<bool> {
            let n = s
                .conn()
                .execute(
                    "DELETE FROM eval_cases WHERE id = ?1",
                    params![id.to_string()],
                )
                .map_err(migrations::db_err)?;
            Ok(n > 0)
        })
        .await
    }

    pub async fn create_eval_run(
        &self,
        suite_id: Uuid,
        model: &str,
        judge_model: Option<&str>,
    ) -> Result<EvalRun> {
        if self.eval_suite(suite_id).await?.is_none() {
            return Err(Error::NotFound(format!("suite {suite_id}")));
        }
        let model_owned = model.to_string();
        let judge_model_owned = judge_model.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<EvalRun> {
            let model = model_owned.as_str();
            let judge_model = judge_model_owned.as_deref();

            let model = model.trim();
            if model.is_empty() {
                return Err(Error::BadRequest("a model is required".into()));
            }
            if model.chars().count() > MAX_EVAL_MODEL {
                return Err(Error::BadRequest(format!(
                    "a model reference is limited to {MAX_EVAL_MODEL} characters"
                )));
            }
            let judge_model = match judge_model {
                None => None,
                Some(raw) => {
                    let judge = raw.trim();
                    if judge.is_empty() {
                        return Err(Error::BadRequest("judge_model must not be empty".into()));
                    }
                    if judge.chars().count() > MAX_EVAL_MODEL {
                        return Err(Error::BadRequest(format!(
                            "a judge model reference is limited to {MAX_EVAL_MODEL} characters"
                        )));
                    }
                    Some(judge.to_string())
                }
            };
            let run = EvalRun {
                id: Uuid::new_v4(),
                suite_id,
                model: model.to_string(),
                judge_model,
                status: EvalRunStatus::Pending,
                created_at: now(),
                completed_at: None,
                summary: None,
            };
            s.conn()
                .execute(
                    "INSERT INTO eval_runs \
                 (id, suite_id, model, judge_model, status, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        run.id.to_string(),
                        suite_id.to_string(),
                        run.model,
                        run.judge_model,
                        run.status.as_str(),
                        run.created_at
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(run)
        })
        .await
    }

    pub async fn eval_runs(&self, suite_id: Option<Uuid>, limit: usize) -> Result<Vec<EvalRun>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<EvalRun>> {
            let limit = limit.clamp(1, EVAL_RUN_PAGE) as i64;
            let mut out = Vec::new();
            match suite_id {
                None => {
                    let mut stmt = conn
                        .prepare(&format!(
                            "SELECT {RUN_COLUMNS} FROM eval_runs ORDER BY created_at DESC LIMIT ?1"
                        ))
                        .map_err(migrations::db_err)?;
                    let rows = stmt
                        .query_map(params![limit], row_to_run)
                        .map_err(migrations::db_err)?;
                    for row in rows {
                        out.push(row.map_err(migrations::db_err)?);
                    }
                }
                Some(suite) => {
                    let mut stmt = conn
                        .prepare(&format!(
                            "SELECT {RUN_COLUMNS} FROM eval_runs WHERE suite_id = ?1 \
                         ORDER BY created_at DESC LIMIT ?2"
                        ))
                        .map_err(migrations::db_err)?;
                    let rows = stmt
                        .query_map(params![suite.to_string(), limit], row_to_run)
                        .map_err(migrations::db_err)?;
                    for row in rows {
                        out.push(row.map_err(migrations::db_err)?);
                    }
                }
            }
            Ok(out)
        })
        .await
    }

    pub async fn eval_run(&self, id: Uuid) -> Result<Option<EvalRun>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Option<EvalRun>> {
            conn.query_row(
                &format!("SELECT {RUN_COLUMNS} FROM eval_runs WHERE id = ?1"),
                params![id.to_string()],
                row_to_run,
            )
            .optional()
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn start_eval_run(&self, id: Uuid) -> Result<Option<EvalRun>> {
        crate::store::db_async(self, move |s| async move {
            let n = s
                .conn()
                .execute(
                    "UPDATE eval_runs SET status = ?2 WHERE id = ?1 AND status = ?3",
                    params![
                        id.to_string(),
                        EvalRunStatus::Running.as_str(),
                        EvalRunStatus::Pending.as_str()
                    ],
                )
                .map_err(migrations::db_err)?;
            if n == 0 {
                return Ok(None);
            }
            s.eval_run(id).await
        })
        .await
    }

    pub async fn fail_orphan_eval_runs(&self, cutoff: i64, reason: &str) -> Result<usize> {
        let reason_owned = reason.to_string();
        crate::store::db(self, move |s| -> Result<usize> {
            let reason = reason_owned.as_str();

            let summary = EvalSummary {
                cases: 0,
                errors: 1,
                error: Some(reason.to_string()),
                ..EvalSummary::default()
            };
            s.conn()
                .execute(
                    "UPDATE eval_runs SET status = ?1, completed_at = ?2, summary = ?3 \
                 WHERE status IN (?4, ?5) AND created_at < ?6",
                    params![
                        EvalRunStatus::Failed.as_str(),
                        now(),
                        summary.to_json().to_string(),
                        EvalRunStatus::Pending.as_str(),
                        EvalRunStatus::Running.as_str(),
                        cutoff
                    ],
                )
                .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn insert_eval_result(
        &self,
        run_id: Uuid,
        case_id: Uuid,
        output: Option<&str>,
        score: Option<f64>,
        latency_ms: Option<u32>,
        error: Option<&str>,
    ) -> Result<EvalResult> {
        let output_owned = output.map(str::to_owned);
        let error_owned = error.map(str::to_owned);
        crate::store::db(self, move |s| -> Result<EvalResult> {
            let output = output_owned.as_deref();
            let error = error_owned.as_deref();

            let id = Uuid::new_v4();
            let created_at = now();
            s.conn()
            .execute(
                "INSERT INTO eval_results (id, run_id, case_id, output, score, latency_ms, error, \
                 created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id.to_string(),
                    run_id.to_string(),
                    case_id.to_string(),
                    output,
                    score,
                    latency_ms,
                    error,
                    created_at
                ],
            )
            .map_err(migrations::db_err)?;
            Ok(EvalResult {
                id,
                run_id,
                case_id,
                case_name: None,
                case_input: String::new(),
                output: output.map(str::to_string),
                score,
                latency_ms,
                error: error.map(str::to_string),
                created_at,
            })
        })
        .await
    }

    pub async fn complete_eval_run(
        &self,
        id: Uuid,
        status: EvalRunStatus,
        summary: EvalSummary,
    ) -> Result<Option<EvalRun>> {
        crate::store::db_async(self, move |s| async move {
            let updated = {
                let mut conn = s.conn();
                let tx = conn
                    .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                    .map_err(migrations::db_err)?;
                let n = tx
                    .execute(
                        "UPDATE eval_runs SET status = ?2, completed_at = ?3, summary = ?4 \
                     WHERE id = ?1 AND status IN (?5, ?6)",
                        params![
                            id.to_string(),
                            status.as_str(),
                            now(),
                            summary.to_json().to_string(),
                            EvalRunStatus::Pending.as_str(),
                            EvalRunStatus::Running.as_str()
                        ],
                    )
                    .map_err(migrations::db_err)?;
                tx.commit().map_err(migrations::db_err)?;
                n > 0
            };
            if !updated {
                return Ok(None);
            }
            s.eval_run(id).await
        })
        .await
    }

    pub async fn eval_results(&self, run_id: Uuid) -> Result<Vec<EvalResult>> {
        crate::store::db_read(self, move |_s, conn| -> Result<Vec<EvalResult>> {
            let mut stmt = conn
                .prepare(
                    "SELECT r.id, r.run_id, r.case_id, c.name, c.input, r.output, r.score, \
                        r.latency_ms, r.error, r.created_at \
                 FROM eval_results r JOIN eval_cases c ON c.id = r.case_id \
                 WHERE r.run_id = ?1 ORDER BY c.created_at ASC, c.rowid ASC",
                )
                .map_err(migrations::db_err)?;
            let rows = stmt
                .query_map(params![run_id.to_string()], row_to_result)
                .map_err(migrations::db_err)?;
            rows.map(|r| r.map_err(migrations::db_err)).collect()
        })
        .await
    }

    pub async fn eval_result_count(&self, run_id: Uuid) -> Result<usize> {
        crate::store::db_read(self, move |_s, conn| -> Result<usize> {
            conn.query_row(
                "SELECT count(*) FROM eval_results WHERE run_id = ?1",
                params![run_id.to_string()],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| usize::try_from(n).unwrap_or(0))
            .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn eval_result_counts(&self, run_ids: &[Uuid]) -> Result<HashMap<Uuid, usize>> {
        let ids = dedup_uuids(run_ids);
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        crate::store::db_read(self, move |_s, conn| -> Result<HashMap<Uuid, usize>> {
            let holes = in_placeholders(ids.len());
            let sql = format!(
                "SELECT run_id, count(*) FROM eval_results \
                 WHERE run_id IN ({holes}) GROUP BY run_id"
            );
            let mut stmt = conn.prepare(&sql).map_err(migrations::db_err)?;
            let values: Vec<String> = ids.iter().map(Uuid::to_string).collect();
            let rows = stmt
                .query_map(params_from_iter(values.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                })
                .map_err(migrations::db_err)?;
            let mut out = HashMap::new();
            for row in rows {
                let (raw, count) = row.map_err(migrations::db_err)?;
                if let Ok(id) = Uuid::parse_str(&raw) {
                    out.insert(id, usize::try_from(count).unwrap_or(0));
                }
            }
            Ok(out)
        })
        .await
    }
}

fn dedup_uuids(ids: &[Uuid]) -> Vec<Uuid> {
    let mut seen = HashSet::with_capacity(ids.len());
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

fn in_placeholders(count: usize) -> String {
    (1..=count)
        .map(|n| format!("?{n}"))
        .collect::<Vec<_>>()
        .join(", ")
}
