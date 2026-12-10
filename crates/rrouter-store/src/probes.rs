use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use rrouter_core::{Error, Result};

use crate::migrations;
use crate::store::Store;

pub const MAX_PROBE_MODEL: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeRunStatus {
    Running,
    Done,
    Failed,
}

impl ProbeRunStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    pub fn from_stored(raw: &str) -> Self {
        Self::parse(raw).unwrap_or(Self::Failed)
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Running)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProbeRun {
    pub id: Uuid,
    pub model: String,
    pub kinds: Vec<String>,
    pub status: ProbeRunStatus,
    pub results: Value,
    pub detected: Option<Value>,
    pub error: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

const RUN_COLUMNS: &str =
    "id, model, kinds, status, results, detected, error, created_at, finished_at";

fn row_to_run(r: &Row<'_>) -> rusqlite::Result<ProbeRun> {
    let id: String = r.get(0)?;
    let kinds: String = r.get(2)?;
    let status: String = r.get(3)?;
    let results: String = r.get(4)?;
    let detected: Option<String> = r.get(5)?;
    Ok(ProbeRun {
        id: uuid_col(0, id)?,
        model: r.get(1)?,
        kinds: serde_json::from_str(&kinds).unwrap_or_default(),
        status: ProbeRunStatus::from_stored(&status),
        results: serde_json::from_str(&results).unwrap_or_else(|_| Value::Array(Vec::new())),
        detected: detected.and_then(|raw| serde_json::from_str(&raw).ok()),
        error: r.get(6)?,
        created_at: r.get(7)?,
        finished_at: r.get(8)?,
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

fn check_model(raw: &str) -> Result<String> {
    let model = raw.trim();
    if model.is_empty() {
        return Err(Error::BadRequest("a model is required".into()));
    }
    if model.chars().count() > MAX_PROBE_MODEL {
        return Err(Error::BadRequest(format!(
            "a model reference is limited to {MAX_PROBE_MODEL} characters"
        )));
    }
    Ok(model.to_string())
}

fn check_kinds(raw: &[String]) -> Result<Vec<String>> {
    let mut kinds = Vec::with_capacity(raw.len());
    for kind in raw {
        let kind = kind.trim();
        if kind.is_empty() {
            return Err(Error::BadRequest("a probe kind must not be empty".into()));
        }
        kinds.push(kind.to_string());
    }
    if kinds.is_empty() {
        return Err(Error::BadRequest(
            "at least one probe kind is required".into(),
        ));
    }
    Ok(kinds)
}

fn check_results(results: &Value) -> Result<()> {
    if !results.is_array() {
        return Err(Error::BadRequest(
            "probe results must be a JSON array".into(),
        ));
    }
    Ok(())
}

impl Store {
    pub async fn create_probe_run(&self, model: &str, kinds: &[String]) -> Result<ProbeRun> {
        let model_owned = model.to_string();
        let kinds_owned = kinds.to_vec();
        crate::store::db(self, move |s| -> Result<ProbeRun> {
            let model = model_owned.as_str();
            let kinds = kinds_owned.as_slice();

            let run = ProbeRun {
                id: Uuid::new_v4(),
                model: check_model(model)?,
                kinds: check_kinds(kinds)?,
                status: ProbeRunStatus::Running,
                results: Value::Array(Vec::new()),
                detected: None,
                error: None,
                created_at: now(),
                finished_at: None,
            };
            s.conn()
                .execute(
                    "INSERT INTO probe_runs \
                 (id, model, kinds, status, results, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        run.id.to_string(),
                        run.model,
                        serde_json::to_string(&run.kinds)
                            .map_err(|e| Error::Store(format!("encode probe kinds: {e}")))?,
                        run.status.as_str(),
                        serde_json::to_string(&run.results)
                            .map_err(|e| Error::Store(format!("encode probe results: {e}")))?,
                        run.created_at
                    ],
                )
                .map_err(migrations::db_err)?;
            Ok(run)
        })
        .await
    }

    pub async fn probe_run(&self, id: Uuid) -> Result<Option<ProbeRun>> {
        crate::store::db(self, move |s| -> Result<Option<ProbeRun>> {
            s.conn()
                .query_row(
                    &format!("SELECT {RUN_COLUMNS} FROM probe_runs WHERE id = ?1"),
                    params![id.to_string()],
                    row_to_run,
                )
                .optional()
                .map_err(migrations::db_err)
        })
        .await
    }

    pub async fn update_probe_run_results(
        &self,
        id: Uuid,
        results: &Value,
    ) -> Result<Option<ProbeRun>> {
        let results_owned = results.clone();
        crate::store::db_async(self, move |s| async move {
            let results = &results_owned;

            check_results(results)?;
            let n = s
                .conn()
                .execute(
                    "UPDATE probe_runs SET results = ?2 WHERE id = ?1 AND status = ?3",
                    params![
                        id.to_string(),
                        serde_json::to_string(results)
                            .map_err(|e| Error::Store(format!("encode probe results: {e}")))?,
                        ProbeRunStatus::Running.as_str()
                    ],
                )
                .map_err(migrations::db_err)?;
            if n == 0 {
                return Ok(None);
            }
            s.probe_run(id).await
        })
        .await
    }

    pub async fn finish_probe_run(
        &self,
        id: Uuid,
        status: ProbeRunStatus,
        results: &Value,
        detected: Option<&Value>,
        error: Option<&str>,
    ) -> Result<Option<ProbeRun>> {
        let results_owned = results.clone();
        let detected_owned = detected.cloned();
        let error_owned = error.map(str::to_owned);
        crate::store::db_async(self, move |s| async move {
            let results = &results_owned;
            let detected = detected_owned.as_ref();
            let error = error_owned.as_deref();

            if status == ProbeRunStatus::Running {
                return Err(Error::BadRequest(
                    "a probe run cannot be finished as running".into(),
                ));
            }
            check_results(results)?;
            let detected = detected
                .map(|value| {
                    serde_json::to_string(value)
                        .map_err(|e| Error::Store(format!("encode detected facts: {e}")))
                })
                .transpose()?;
            let n = s
                .conn()
                .execute(
                    "UPDATE probe_runs SET status = ?2, results = ?3, detected = ?4, error = ?5, \
                 finished_at = ?6 WHERE id = ?1 AND status = ?7",
                    params![
                        id.to_string(),
                        status.as_str(),
                        serde_json::to_string(results)
                            .map_err(|e| Error::Store(format!("encode probe results: {e}")))?,
                        detected,
                        error,
                        now(),
                        ProbeRunStatus::Running.as_str()
                    ],
                )
                .map_err(migrations::db_err)?;
            if n == 0 {
                return Ok(None);
            }
            s.probe_run(id).await
        })
        .await
    }

    pub async fn latest_probe_runs(&self, models: &[String]) -> Result<Vec<ProbeRun>> {
        let models_owned = models.to_vec();
        crate::store::db(self, move |s| -> Result<Vec<ProbeRun>> {
            let models = models_owned.as_slice();

            let conn = s.conn();
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {RUN_COLUMNS} FROM probe_runs WHERE model = ?1 \
                 ORDER BY created_at DESC, rowid DESC LIMIT 1"
                ))
                .map_err(migrations::db_err)?;
            let mut runs = Vec::new();
            for model in models {
                let run = stmt
                    .query_row(params![model.trim()], row_to_run)
                    .optional()
                    .map_err(migrations::db_err)?;
                if let Some(run) = run {
                    runs.push(run);
                }
            }
            runs.sort_by(|a, b| {
                b.created_at
                    .cmp(&a.created_at)
                    .then_with(|| b.id.to_string().cmp(&a.id.to_string()))
            });
            Ok(runs)
        })
        .await
    }

    pub async fn fail_orphan_probe_runs(&self, cutoff: i64, reason: &str) -> Result<usize> {
        let reason_owned = reason.to_string();
        crate::store::db(self, move |s| -> Result<usize> {
            let reason = reason_owned.as_str();

            s.conn()
                .execute(
                    "UPDATE probe_runs SET status = ?1, error = ?2, finished_at = ?3 \
                 WHERE status = ?4 AND created_at < ?5",
                    params![
                        ProbeRunStatus::Failed.as_str(),
                        reason,
                        now(),
                        ProbeRunStatus::Running.as_str(),
                        cutoff
                    ],
                )
                .map_err(migrations::db_err)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::{ProbeRunStatus, Store, MAX_PROBE_MODEL};
    use serde_json::json;
    use std::future::Future;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn kinds(names: &[&str]) -> Vec<String> {
        names.iter().map(|k| k.to_string()).collect()
    }

    #[test]
    fn create_reads_back_running_with_empty_results() {
        let store = Store::open_in_memory().expect("store");
        let run = block(store.create_probe_run("openai/gpt-4o", &kinds(&["context", "vision"])))
            .expect("create");
        assert_eq!(run.model, "openai/gpt-4o");
        assert_eq!(run.kinds, vec!["context", "vision"]);
        assert_eq!(run.status, ProbeRunStatus::Running);
        assert_eq!(run.results, json!([]));
        assert_eq!(run.detected, None);
        assert_eq!(run.finished_at, None);

        let read = block(store.probe_run(run.id)).expect("get").expect("row");
        assert_eq!(read, run);
        assert!(block(store.probe_run(uuid::Uuid::new_v4()))
            .expect("get")
            .is_none());
    }

    #[test]
    fn create_validates_model_and_kinds() {
        let store = Store::open_in_memory().expect("store");
        assert!(block(store.create_probe_run("  ", &kinds(&["context"]))).is_err());
        assert!(block(
            store.create_probe_run(&"m".repeat(MAX_PROBE_MODEL + 1), &kinds(&["context"]))
        )
        .is_err());
        assert!(block(store.create_probe_run("openai/gpt", &[])).is_err());
        assert!(block(store.create_probe_run("openai/gpt", &kinds(&["  "]))).is_err());
    }

    #[test]
    fn results_accumulate_while_running_then_finish_once() {
        let store = Store::open_in_memory().expect("store");
        let run = block(store.create_probe_run("openai/gpt", &kinds(&["context", "vision"])))
            .expect("create");

        let first = json!([{"kind": "context", "status": "pass"}]);
        let updated = block(store.update_probe_run_results(run.id, &first))
            .expect("append")
            .expect("running row");
        assert_eq!(updated.results, first);
        assert_eq!(updated.status, ProbeRunStatus::Running);

        let all = json!([
            {"kind": "context", "status": "pass"},
            {"kind": "vision", "status": "fail"}
        ]);
        let detected = json!({"context": 128000, "vision": false});
        let done = block(store.finish_probe_run(
            run.id,
            ProbeRunStatus::Done,
            &all,
            Some(&detected),
            None,
        ))
        .expect("finish")
        .expect("running row");
        assert_eq!(done.status, ProbeRunStatus::Done);
        assert_eq!(done.results, all);
        assert_eq!(done.detected.as_ref(), Some(&detected));
        assert!(done.finished_at.is_some());

        assert!(block(store.update_probe_run_results(run.id, &json!([])))
            .expect("late append")
            .is_none());
        assert!(block(store.finish_probe_run(
            run.id,
            ProbeRunStatus::Failed,
            &json!([]),
            None,
            Some("x")
        ))
        .expect("late finish")
        .is_none());
        let after = block(store.probe_run(run.id)).expect("get").expect("row");
        assert_eq!(after, done);
    }

    #[test]
    fn finish_rejects_running_and_non_array_results() {
        let store = Store::open_in_memory().expect("store");
        let run =
            block(store.create_probe_run("openai/gpt", &kinds(&["context"]))).expect("create");
        assert!(block(store.finish_probe_run(
            run.id,
            ProbeRunStatus::Running,
            &json!([]),
            None,
            None
        ))
        .is_err());
        assert!(block(store.update_probe_run_results(run.id, &json!({"a": 1}))).is_err());
    }

    #[test]
    fn latest_returns_one_newest_run_per_model() {
        let store = Store::open_in_memory().expect("store");
        let a_old = block(store.create_probe_run("a", &kinds(&["context"]))).expect("create");
        block(store.finish_probe_run(a_old.id, ProbeRunStatus::Done, &json!([]), None, None))
            .expect("finish");
        let a_new = block(store.create_probe_run("a", &kinds(&["vision"]))).expect("create");
        let b = block(store.create_probe_run("b", &kinds(&["tools"]))).expect("create");
        let latest =
            block(store.latest_probe_runs(&["a".to_string(), "b".to_string()])).expect("latest");
        let ids: Vec<_> = latest.iter().map(|r| r.id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&a_new.id));
        assert!(ids.contains(&b.id));
        assert!(!ids.contains(&a_old.id));

        let none = block(store.latest_probe_runs(&["zzz".to_string()])).expect("latest");
        assert!(none.is_empty());
    }

    #[test]
    fn orphan_sweep_fails_only_older_running_runs() {
        let store = Store::open_in_memory().expect("store");
        let stale = block(store.create_probe_run("a", &kinds(&["context"]))).expect("create");
        std::thread::sleep(std::time::Duration::from_millis(1_100));
        let live = block(store.create_probe_run("b", &kinds(&["context"]))).expect("create");
        let finished = block(store.create_probe_run("c", &kinds(&["context"]))).expect("create");
        block(store.finish_probe_run(
            finished.id,
            ProbeRunStatus::Done,
            &json!([]),
            Some(&json!({})),
            None,
        ))
        .expect("finish");

        let cutoff = block(store.probe_run(live.id))
            .expect("get")
            .expect("row")
            .created_at;
        let swept = block(store.fail_orphan_probe_runs(cutoff, "restarted")).expect("sweep");
        assert_eq!(swept, 1, "only the stale running row is swept");

        let stale = block(store.probe_run(stale.id)).expect("get").expect("row");
        assert_eq!(stale.status, ProbeRunStatus::Failed);
        assert_eq!(stale.error.as_deref(), Some("restarted"));
        assert!(stale.finished_at.is_some());

        let live = block(store.probe_run(live.id)).expect("get").expect("row");
        assert_eq!(live.status, ProbeRunStatus::Running);
        let finished = block(store.probe_run(finished.id))
            .expect("get")
            .expect("row");
        assert_eq!(finished.status, ProbeRunStatus::Done);
    }
}
