use crate::backend::{sql_u64, DbRow};
use crate::db_params;
use crate::store::{now, uuid_col, Store};
use rrouter_core::Result;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DoctorStart {
    Started(DoctorRun),
    Running,
    Cooldown(i64),
    Skipped,
}

const DOCTOR_LEASE: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorRun {
    pub id: Uuid,
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub status: String,
    pub mode: String,
    pub model: Option<String>,
    pub error: Option<String>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DoctorFinding {
    pub run_id: Uuid,
    pub fingerprint: String,
    pub source: String,
    pub severity: String,
    pub priority: u32,
    pub title: String,
    pub explanation: String,
    pub action: String,
    pub est_tokens_saved: Option<u64>,
    pub est_usd_cached: Option<f64>,
    pub est_usd_uncached: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorDismissal {
    pub fingerprint: String,
    pub dismissed_at: i64,
    pub dismissed_by: Option<String>,
    pub tokens_at_dismissal: u64,
}

impl Store {
    pub async fn arm_doctor(&self, now: i64, reset: bool) -> Result<()> {
        self.write(move |s| {
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO doctor_schedule (id, attempted_at, usage_cursor) \
                 VALUES (1, ?1, (SELECT COALESCE(MAX(id), 0) FROM usage)) \
                 ON CONFLICT(id) DO UPDATE SET attempted_at = excluded.attempted_at, \
                    usage_cursor = CASE WHEN ?2 = 1 OR doctor_schedule.attempted_at IS NULL THEN excluded.usage_cursor ELSE doctor_schedule.usage_cursor END \
                 WHERE doctor_schedule.attempted_at IS NULL OR ?2 = 1",
                db_params![now, i64::from(reset)],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn next_doctor_run(&self, interval: i64) -> Result<Option<i64>> {
        self.read(move |_, conn| {
            conn.query_optional(
                "SELECT attempted_at FROM doctor_schedule WHERE attempted_at IS NOT NULL",
                db_params![],
                |r| Ok(r.get::<i64>(0)?.saturating_add(interval)),
            )
        })
        .await
    }

    pub async fn start_doctor_run(
        &self,
        started_at: i64,
        model: Option<&str>,
        scheduled_interval: Option<i64>,
    ) -> Result<DoctorStart> {
        let model_owned = model.map(str::to_string);
        self.write(move |s| {
            let mut conn = s.db_conn()?;
            let mut tx = conn.transaction()?;
            tx.execute("INSERT INTO doctor_schedule (id) VALUES (1)
                ON CONFLICT(id) DO UPDATE SET id = excluded.id", db_params![])?;
            tx.execute("UPDATE doctor_runs SET status = 'failed', finished_at = ?1, error = 'doctor lease expired' WHERE status = 'running' AND started_at < ?2", db_params![started_at, started_at.saturating_sub(DOCTOR_LEASE)])?;
            if tx.query_optional("SELECT id FROM doctor_runs WHERE status = 'running' LIMIT 1",db_params![], |_| Ok(()))?.is_some() {
                return Ok(DoctorStart::Running);
            }
            let last = tx.query_row("SELECT MAX(started_at) FROM doctor_runs",db_params![],|r|r.get::<Option<i64>>(0))?;
            if let Some(interval) = scheduled_interval {
                let anchor = tx.query_row("SELECT attempted_at FROM doctor_schedule WHERE id = 1",db_params![], |r|r.get::<Option<i64>>(0))?;
                let Some(anchor) = anchor else {return Ok(DoctorStart::Skipped)};
                if started_at < anchor.saturating_add(interval) {return Ok(DoctorStart::Skipped)}
                let cursor = tx.query_row(
                    "SELECT usage_cursor FROM doctor_schedule WHERE id = 1",
                    db_params![],
                    |r| r.get::<Option<i64>>(0),
                )?;
                let count = if let Some(cursor) = cursor {
                    tx.query_row(
                        "SELECT COUNT(*) FROM usage u \
                         LEFT JOIN api_keys k ON k.id = u.key_id \
                         WHERE u.id > ?1 \
                         AND COALESCE(k.kind, '') <> 'doctor' \
                         AND COALESCE(u.tag, '') <> 'doctor'",
                        db_params![cursor],
                        |r| r.get::<i64>(0),
                    )?
                } else {
                    tx.query_row(
                        "SELECT COUNT(*) FROM usage u \
                         LEFT JOIN api_keys k ON k.id = u.key_id \
                         WHERE u.ts >= ?1 \
                         AND COALESCE(k.kind, '') <> 'doctor' \
                         AND COALESCE(u.tag, '') <> 'doctor'",
                        db_params![anchor],
                        |r| r.get::<i64>(0),
                    )?
                };
                let next_cursor = tx.query_row(
                    "SELECT COALESCE(MAX(id), 0) FROM usage",
                    db_params![],
                    |r| r.get::<i64>(0),
                )?;
                tx.execute(
                    "UPDATE doctor_schedule SET attempted_at = ?1, usage_cursor = ?2 WHERE id = 1",
                    db_params![started_at, next_cursor],
                )?;
                if count < 20 {
                    tx.commit()?;
                    return Ok(DoctorStart::Skipped)
                }
            } else if let Some(last) = last {
                let retry = last.saturating_add(900).saturating_sub(started_at);
                if retry > 0 {tx.commit()?;return Ok(DoctorStart::Cooldown(retry))}
            }
            let id = Uuid::new_v4();
            tx.execute(
                "INSERT INTO doctor_runs \
                 (id, started_at, status, mode, model, input_tokens, output_tokens) \
                 VALUES (?1, ?2, 'running', 'rules', ?3, 0, 0)",
                db_params![id.to_string(), started_at, model_owned.as_deref()],
            )?;
            tx.commit()?;
            Ok(DoctorStart::Started(DoctorRun {
                id,
                started_at,
                finished_at: None,
                status: "running".to_string(),
                mode: "rules".to_string(),
                model: model_owned,
                error: None,
                input_tokens: 0,
                output_tokens: 0,
                summary: None,
            }))
        })
        .await
    }

    pub async fn finish_doctor_run(
        &self,
        run: &DoctorRun,
        findings: &[DoctorFinding],
    ) -> Result<()> {
        let run_owned = run.clone();
        let findings_owned = findings.to_vec();
        let result = self
            .write(move |s| -> Result<()> {
                let run = &run_owned;
                let mut conn = s.db_conn()?;
                let mut tx = conn.transaction()?;
                let updated = tx.execute(
                    "UPDATE doctor_runs SET finished_at = ?3, status = ?4, \
                 mode = ?5, model = ?6, error = ?7, input_tokens = ?8, output_tokens = ?9, \
                 summary = ?10 WHERE id = ?1 AND started_at = ?2 AND status = 'running'",
                    db_params![
                        run.id.to_string(),
                        run.started_at,
                        run.finished_at,
                        run.status.as_str(),
                        run.mode.as_str(),
                        run.model.as_deref(),
                        run.error.as_deref(),
                        sql_u64(run.input_tokens),
                        sql_u64(run.output_tokens),
                        run.summary.as_deref(),
                    ],
                )?;
                if updated == 0 {
                    return Ok(());
                }
                for finding in &findings_owned {
                    tx.execute(
                        "INSERT INTO doctor_findings \
                     (run_id, fingerprint, source, severity, priority, title, explanation, action, \
                      est_tokens_saved, est_usd_cached, est_usd_uncached) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                        db_params![
                            run.id.to_string(),
                            finding.fingerprint.as_str(),
                            finding.source.as_str(),
                            finding.severity.as_str(),
                            i64::from(finding.priority),
                            finding.title.as_str(),
                            finding.explanation.as_str(),
                            finding.action.as_str(),
                            finding.est_tokens_saved.map(sql_u64),
                            finding.est_usd_cached,
                            finding.est_usd_uncached,
                        ],
                    )?;
                }
                tx.commit()
            })
            .await;
        if result.is_err() {
            let id = run.id.to_string();
            self.write(move |s| {
                s.db_conn()?.execute("UPDATE doctor_runs SET status = 'failed', finished_at = ?1, error = 'could not store findings' WHERE id = ?2 AND status = 'running'", db_params![now(), id])?;
                Ok(())
            }).await?;
        }
        result
    }

    pub async fn latest_doctor_run(&self) -> Result<Option<DoctorRun>> {
        self.read(|_s, conn| {
            conn.query_optional(
                "SELECT id, started_at, finished_at, status, mode, model, error, \
                        input_tokens, output_tokens, summary \
                 FROM doctor_runs ORDER BY started_at DESC, id DESC LIMIT 1",
                db_params![],
                doctor_run_from_row,
            )
        })
        .await
    }

    pub async fn doctor_findings(&self, run_id: Uuid) -> Result<Vec<DoctorFinding>> {
        self.read(move |_s, conn| {
            conn.query_all(
                "SELECT run_id, fingerprint, source, severity, priority, title, explanation, \
                        action, est_tokens_saved, est_usd_cached, est_usd_uncached \
                 FROM doctor_findings WHERE run_id = ?1 \
                 ORDER BY priority ASC, fingerprint ASC",
                db_params![run_id.to_string()],
                doctor_finding_from_row,
            )
        })
        .await
    }

    pub async fn doctor_dismissals(&self) -> Result<Vec<DoctorDismissal>> {
        self.read(|_s, conn| {
            conn.query_all(
                "SELECT fingerprint, dismissed_at, dismissed_by, tokens_at_dismissal \
                 FROM doctor_dismissals ORDER BY fingerprint ASC",
                db_params![],
                |r| {
                    Ok(DoctorDismissal {
                        fingerprint: r.get(0)?,
                        dismissed_at: r.get(1)?,
                        dismissed_by: r.get(2)?,
                        tokens_at_dismissal: r.get_u64(3)?,
                    })
                },
            )
        })
        .await
    }

    pub async fn set_doctor_dismissal(
        &self,
        fingerprint: &str,
        dismissed_by: Option<&str>,
        dismissed_at: i64,
        tokens_at_dismissal: u64,
    ) -> Result<()> {
        let fingerprint_owned = fingerprint.to_string();
        let actor_owned = dismissed_by.map(str::to_string);
        self.write(move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "INSERT INTO doctor_dismissals \
                 (fingerprint, dismissed_at, dismissed_by, tokens_at_dismissal) \
                 VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT (fingerprint) DO UPDATE SET \
                 dismissed_at = excluded.dismissed_at, \
                 dismissed_by = excluded.dismissed_by, \
                 tokens_at_dismissal = excluded.tokens_at_dismissal",
                db_params![
                    fingerprint_owned.as_str(),
                    dismissed_at,
                    actor_owned.as_deref(),
                    sql_u64(tokens_at_dismissal),
                ],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn clear_doctor_dismissal(&self, fingerprint: &str) -> Result<()> {
        let fingerprint_owned = fingerprint.to_string();
        self.write(move |s| -> Result<()> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "DELETE FROM doctor_dismissals WHERE fingerprint = ?1",
                db_params![fingerprint_owned.as_str()],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn fail_orphan_doctor_runs(&self, now: i64, message: &str) -> Result<usize> {
        let message_owned = message.to_string();
        self.write(move |s| -> Result<usize> {
            let mut conn = s.db_conn()?;
            conn.execute(
                "UPDATE doctor_runs SET status = 'failed', finished_at = ?1, error = ?2 \
                 WHERE status = 'running' AND started_at < ?3",
                db_params![
                    now,
                    message_owned.as_str(),
                    now.saturating_sub(DOCTOR_LEASE)
                ],
            )
        })
        .await
    }
}

fn doctor_run_from_row(r: &DbRow<'_>) -> Result<DoctorRun> {
    let id: String = r.get(0)?;
    Ok(DoctorRun {
        id: uuid_col(id)?,
        started_at: r.get(1)?,
        finished_at: r.get(2)?,
        status: r.get(3)?,
        mode: r.get(4)?,
        model: r.get(5)?,
        error: r.get(6)?,
        input_tokens: r.get_u64(7)?,
        output_tokens: r.get_u64(8)?,
        summary: r.get(9)?,
    })
}

fn doctor_finding_from_row(r: &DbRow<'_>) -> Result<DoctorFinding> {
    let run_id: String = r.get(0)?;
    let priority = r.get_u64(4)?;
    Ok(DoctorFinding {
        run_id: uuid_col(run_id)?,
        fingerprint: r.get(1)?,
        source: r.get(2)?,
        severity: r.get(3)?,
        priority: u32::try_from(priority).unwrap_or(u32::MAX),
        title: r.get(5)?,
        explanation: r.get(6)?,
        action: r.get(7)?,
        est_tokens_saved: r.get::<Option<i64>>(8)?.map(|value| value.max(0) as u64),
        est_usd_cached: r.get(9)?,
        est_usd_uncached: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use crate::store::api_keys::KeyKind;
    use crate::store::{DoctorFinding, DoctorRun, DoctorStart, Store};
    use uuid::Uuid;

    fn block<F: Future>(f: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(f)
    }

    fn finding(run_id: Uuid, fingerprint: &str, priority: u32) -> DoctorFinding {
        DoctorFinding {
            run_id,
            fingerprint: fingerprint.to_string(),
            source: "rule".to_string(),
            severity: "warn".to_string(),
            priority,
            title: "title".to_string(),
            explanation: "explanation".to_string(),
            action: "action".to_string(),
            est_tokens_saved: Some(500),
            est_usd_cached: Some(0.1),
            est_usd_uncached: Some(0.4),
        }
    }

    fn start(store: &Store, at: i64, model: Option<&str>) -> DoctorRun {
        let DoctorStart::Started(run) =
            block(store.start_doctor_run(at, model, None)).expect("start")
        else {
            panic!("expected run")
        };
        run
    }

    #[test]
    fn doctor_starts_serialize_across_replicas() {
        let path = std::env::temp_dir().join(Uuid::new_v4().to_string());
        let open = || Store::open(&path.join("doctor.db"), None).expect("open");
        let first = open();
        let second = open();
        let barrier = std::sync::Barrier::new(2);
        let attempt = |store: &Store| {
            barrier.wait();
            block(store.start_doctor_run(1000, None, None)).expect("attempt")
        };
        let (a, b) = std::thread::scope(|scope| {
            let peer = scope.spawn(|| attempt(&second));
            (attempt(&first), peer.join().expect("peer"))
        });
        assert!(matches!(
            (a, b),
            (DoctorStart::Running, DoctorStart::Started(_))
                | (DoctorStart::Started(_), DoctorStart::Running)
        ));
        drop((first, second));
        std::fs::remove_dir_all(path).expect("cleanup");
    }

    #[test]
    fn doctor_schedule_persists_skips_and_counts_only_external_usage() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, _) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("key");
        block(store.arm_doctor(1000, true)).expect("enable");
        block(store.arm_doctor(2000, false)).expect("restart");
        assert_eq!(
            block(store.next_doctor_run(21600)).expect("next"),
            Some(22600)
        );
        assert_eq!(
            block(store.next_doctor_run(86400)).expect("changed"),
            Some(87400)
        );
        for i in 0..20 {
            let mut record = crate::store::captures::tests::usage(Uuid::new_v4(), 1100);
            if i == 0 {
                record.key_id = Some(key.id)
            }
            block(store.record_usage(&record)).expect("usage");
        }
        let scheduled = |at| block(store.start_doctor_run(at, None, Some(21600))).expect("tick");
        assert_eq!(scheduled(22600), DoctorStart::Skipped);
        assert_eq!(
            block(store.next_doctor_run(21600)).expect("next"),
            Some(44200)
        );
        for _ in 0..20 {
            block(store.record_usage(&crate::store::captures::tests::usage(Uuid::new_v4(), 23000)))
                .expect("usage");
        }
        assert_eq!(scheduled(44199), DoctorStart::Skipped);
        let DoctorStart::Started(mut run) = scheduled(44200) else {
            panic!("due")
        };
        assert_eq!(
            block(store.start_doctor_run(44201, None, None)).expect("peer"),
            DoctorStart::Running
        );
        run.status = "ok".into();
        block(store.finish_doctor_run(&run, &[])).expect("finish");
        assert_eq!(scheduled(44201), DoctorStart::Skipped);
        assert_eq!(
            block(store.start_doctor_run(44201, None, None)).expect("manual"),
            DoctorStart::Cooldown(899)
        );
    }

    #[test]
    fn doctor_finish_failure_marks_row_failed() {
        let store = Store::open_in_memory().expect("store");
        let mut run = start(&store, 1000, None);
        run.status = "ok".into();
        let duplicate = finding(run.id, "duplicate", 1);
        assert!(block(store.finish_doctor_run(&run, &[duplicate.clone(), duplicate])).is_err());
        assert_eq!(
            block(store.latest_doctor_run())
                .expect("latest")
                .expect("row")
                .status,
            "failed"
        );
        assert!(block(store.doctor_findings(run.id))
            .expect("rollback")
            .is_empty());
    }

    #[test]
    fn doctor_runs_findings_dismissals_and_orphan_sweep_round_trip() {
        let store = Store::open_in_memory().expect("store");
        let created = start(&store, 1_000, Some("openai/gpt-4.1"));
        assert_eq!(created.status, "running");
        assert_eq!(created.mode, "rules");
        assert_eq!(created.id.to_string().len(), 36);
        let latest = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(latest, created);

        let mut finished = created.clone();
        finished.finished_at = Some(1_010);
        finished.status = "ok".to_string();
        finished.mode = "llm".to_string();
        finished.input_tokens = 118;
        finished.output_tokens = 64;
        finished.summary = Some("summary".to_string());
        block(store.finish_doctor_run(
            &finished,
            &[
                finding(created.id, "second:-:-", 2),
                finding(created.id, "first:-:-", 1),
            ],
        ))
        .expect("finish");
        let latest = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(latest, finished);
        let findings = block(store.doctor_findings(created.id)).expect("findings");
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].fingerprint, "first:-:-");
        assert_eq!(findings[0].priority, 1);
        assert_eq!(findings[1].fingerprint, "second:-:-");
        assert_eq!(findings[0].est_tokens_saved, Some(500));
        assert_eq!(findings[0].est_usd_cached, Some(0.1));
        assert!(block(store.doctor_dismissals())
            .expect("dismissals")
            .is_empty());
        block(store.set_doctor_dismissal("first:-:-", Some("ada@example.com"), 2_000, 500))
            .expect("dismiss");
        block(store.set_doctor_dismissal("first:-:-", Some("ada@example.com"), 2_100, 600))
            .expect("redismiss");
        let dismissals = block(store.doctor_dismissals()).expect("dismissals");
        assert_eq!(dismissals.len(), 1);
        assert_eq!(dismissals[0].fingerprint, "first:-:-");
        assert_eq!(
            dismissals[0].dismissed_by.as_deref(),
            Some("ada@example.com")
        );
        assert_eq!(dismissals[0].dismissed_at, 2_100);
        assert_eq!(dismissals[0].tokens_at_dismissal, 600);
        block(store.clear_doctor_dismissal("first:-:-")).expect("clear");
        assert!(block(store.doctor_dismissals())
            .expect("dismissals")
            .is_empty());

        let mut stale = start(&store, 3_000, None);
        assert_eq!(
            block(store.fail_orphan_doctor_runs(3_300, "restart")).expect("live"),
            0
        );
        assert_eq!(
            block(store.fail_orphan_doctor_runs(3_301, "restart")).expect("sweep"),
            1
        );
        stale.status = "ok".into();
        block(store.finish_doctor_run(&stale, &[finding(stale.id, "late", 1)])).expect("late");
        assert!(block(store.doctor_findings(stale.id))
            .expect("late findings")
            .is_empty());
        let after = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(after.id, stale.id);
        assert_eq!(after.status, "failed");
        assert_eq!(after.finished_at, Some(3_301));
        assert_eq!(after.error.as_deref(), Some("restart"));
    }

    #[test]
    fn prune_doctor_keeps_last_30_runs_and_their_findings() {
        let store = Store::open_in_memory().expect("store");
        let mut ids = Vec::new();
        for index in 1..=35i64 {
            let run = start(&store, index * 900, None);
            let mut finished = DoctorRun {
                finished_at: Some(index * 900),
                status: "ok".to_string(),
                mode: "rules".to_string(),
                error: Some("no model".to_string()),
                ..run.clone()
            };
            finished.summary = None;
            block(
                store.finish_doctor_run(&finished, &[finding(run.id, "unused_group:linear:-", 1)]),
            )
            .expect("finish");
            ids.push(run.id);
        }
        assert_eq!(block(store.prune_doctor(100 * 900)).expect("prune"), 5);
        let count: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM doctor_runs", [], |r| r.get(0))
            .expect("count runs");
        assert_eq!(count, 30);
        let finding_count: i64 = store
            .conn()
            .query_row("SELECT COUNT(*) FROM doctor_findings", [], |r| r.get(0))
            .expect("count findings");
        assert_eq!(finding_count, 30);
        for id in &ids[..5] {
            assert!(
                block(store.doctor_findings(*id))
                    .expect("findings")
                    .is_empty(),
                "findings of a pruned run are removed"
            );
        }
        assert_eq!(
            block(store.doctor_findings(ids[34]))
                .expect("findings")
                .len(),
            1
        );
        let latest = block(store.latest_doctor_run())
            .expect("latest")
            .expect("run");
        assert_eq!(latest.started_at, 35 * 900);
        assert_eq!(latest.id, ids[34]);
        assert_eq!(
            block(store.prune_doctor(100 * 900)).expect("prune again"),
            0
        );
    }

    #[test]
    fn doctor_key_kind_is_system_and_distinct() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, created) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Context Doctor"))
                .expect("ensure doctor key");
        assert!(created);
        assert_eq!(key.kind, KeyKind::Doctor);
        assert_eq!(key.kind.as_str(), "doctor");
        assert!(key.kind.is_system());
        assert_eq!(KeyKind::from_stored("doctor"), KeyKind::Doctor);
        assert!(block(store.list_api_keys())
            .expect("list keys")
            .iter()
            .any(|row| row.id == key.id && row.kind == KeyKind::Doctor));
        block(store.update_api_key(
            key.id,
            &crate::store::api_keys::ApiKeyPatch {
                is_active: Some(false),
                ..Default::default()
            },
        ))
        .expect("disable");
        let (_, active, created) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("reactivate");
        assert!(active.is_active && !created);
        assert_eq!(active.id, key.id);
        assert!(block(store.delete_api_key(key.id)).expect("delete"));
        let (_, next, created) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("recreate");
        assert!(created && next.is_active);
        assert_ne!(next.id, key.id);
        let (_, user) = block(store.create_api_key(Some("user"))).expect("user key");
        assert_eq!(block(store.count_api_keys()).expect("count"), 1);
        assert_ne!(user.id, key.id);
    }

    #[test]
    fn doctor_schedule_cursor_counts_only_new_external_usage() {
        let store = Store::open_in_memory().expect("store");
        let (_, key, _) =
            block(store.ensure_system_api_key(KeyKind::Doctor, "Doctor")).expect("key");
        block(store.arm_doctor(1_000, true)).expect("enable");
        let mut keyed = crate::store::captures::tests::usage(Uuid::new_v4(), 1_100);
        keyed.key_id = Some(key.id);
        block(store.record_usage(&keyed)).expect("keyed doctor usage");
        let mut tagged = crate::store::captures::tests::usage(Uuid::new_v4(), 1_100);
        tagged.tag = Some("doctor".to_string());
        block(store.record_usage(&tagged)).expect("tagged doctor usage");
        for _ in 0..19 {
            block(store.record_usage(&crate::store::captures::tests::usage(
                Uuid::new_v4(),
                22_600,
            )))
            .expect("usage");
        }
        let scheduled = |at| block(store.start_doctor_run(at, None, Some(21_600))).expect("tick");
        assert_eq!(scheduled(22_600), DoctorStart::Skipped);
        block(store.record_usage(&crate::store::captures::tests::usage(
            Uuid::new_v4(),
            22_600,
        )))
        .expect("same-second usage");
        assert_eq!(scheduled(44_200), DoctorStart::Skipped);
        for _ in 0..20 {
            block(store.record_usage(&crate::store::captures::tests::usage(
                Uuid::new_v4(),
                22_600,
            )))
            .expect("usage");
        }
        assert!(matches!(scheduled(65_800), DoctorStart::Started(_)));
    }
}
