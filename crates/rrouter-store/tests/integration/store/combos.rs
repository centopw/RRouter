use super::{rt, TempDir};
use rrouter_store::{ComboStrategy, Store};

#[test]
fn combo_strategies_validate_and_round_robin_is_durable() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let models = vec![
            "openai/gpt-4.1".to_string(),
            "claude/claude-sonnet-4-5".to_string(),
        ];
        let smart = s
            .upsert_combo_with(
                "smart",
                &models,
                ComboStrategy::Smart,
                Some("openai/gpt-4.1"),
            )
            .await
            .expect("smart");
        assert_eq!(smart.strategy, ComboStrategy::Smart);
        assert_eq!(smart.router_model.as_deref(), Some("openai/gpt-4.1"));
        assert_eq!(smart.cursor, 0);
        assert_eq!(
            s.get_combo("smart").await.expect("get").expect("some"),
            smart
        );

        let round = s
            .upsert_combo_with(
                "rr",
                &models,
                ComboStrategy::RoundRobin,
                Some("openai/gpt-4.1"),
            )
            .await
            .expect("rr");
        assert_eq!(round.strategy, ComboStrategy::RoundRobin);
        assert_eq!(round.router_model, None);

        for (name, router) in [
            ("needs-router", None),
            ("self", Some("self")),
            ("smart", Some("rr")),
        ] {
            let error = s
                .upsert_combo_with(name, &models, ComboStrategy::Smart, router)
                .await
                .expect_err("invalid smart combo");
            assert_eq!(error.status(), 400, "{name}: {error}");
        }
        s.upsert_alias("alias-to-combo", "rr").await.expect("alias");
        assert!(s
            .upsert_combo_with(
                "smart-alias",
                &models,
                ComboStrategy::Smart,
                Some("alias-to-combo")
            )
            .await
            .is_err());
        assert!(s
            .upsert_combo_with(
                "smart-prefix",
                &models,
                ComboStrategy::Smart,
                Some("combo:anything")
            )
            .await
            .is_err());

        s.upsert_combo_with("rotate", &models, ComboStrategy::RoundRobin, None)
            .await
            .expect("rotate");
        let starts: Vec<usize> = vec![
            s.next_combo_start("rotate")
                .await
                .expect("a")
                .expect("some"),
            s.next_combo_start("rotate")
                .await
                .expect("b")
                .expect("some"),
            s.next_combo_start("rotate")
                .await
                .expect("c")
                .expect("some"),
            s.next_combo_start("rotate")
                .await
                .expect("d")
                .expect("some"),
        ];
        assert_eq!(starts, vec![0, 1, 0, 1]);
        assert_eq!(
            s.get_combo("rotate")
                .await
                .expect("get")
                .expect("some")
                .cursor,
            0,
            "two steps around a two-model list returns the cursor to zero"
        );
        assert_eq!(s.next_combo_start("missing").await.expect("none"), None);
    });
}

#[test]
fn combo_cursor_survives_a_restart_and_concurrent_starts_do_not_collide() {
    let dir = TempDir::new("combo-cursor");
    {
        let store = dir.store();
        let models = vec![
            "a/one".to_string(),
            "b/two".to_string(),
            "c/three".to_string(),
        ];
        rt().block_on(async {
            store
                .upsert_combo_with("rr", &models, ComboStrategy::RoundRobin, None)
                .await
                .expect("combo");
            assert_eq!(store.next_combo_start("rr").await.expect("first"), Some(0));

            let mut handles = Vec::new();
            for _ in 0..12 {
                let store = store.clone();
                handles.push(tokio::spawn(async move {
                    store
                        .next_combo_start("rr")
                        .await
                        .expect("start")
                        .expect("some")
                }));
            }
            let mut starts = Vec::new();
            for handle in handles {
                starts.push(handle.await.expect("join"));
            }
            starts.sort_unstable();
            assert_eq!(
                starts,
                vec![0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2],
                "one durable slot per request"
            );
        });
    }
    let store = dir.store();
    let next = rt()
        .block_on(store.next_combo_start("rr"))
        .expect("persisted cursor");
    assert_eq!(
        next,
        Some(1),
        "the cursor continues after a reopen: one previous call plus 12 concurrent ones"
    );
}

#[test]
fn combo_and_alias_names_are_canonical_and_lookups_tolerate_case() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let combo = s
            .upsert_combo("  Main  Combo ", &["fast".to_string()])
            .await
            .expect("combo");
        assert_eq!(combo.name, "main-combo");
        assert_eq!(combo.stored_name, "main-combo");
        for spelling in ["Main  Combo", "MAIN-COMBO", "main-combo"] {
            let hit = s.get_combo(spelling).await.expect("get").expect(spelling);
            assert_eq!(hit.id, combo.id, "{spelling} resolves to the one row");
        }
        assert!(s.get_combo("main combs").await.expect("miss").is_none());
        assert_eq!(
            s.list_combos().await.expect("list"),
            vec![combo.clone()],
            "no second spelling of one combo"
        );

        let again = s
            .upsert_combo("main combo", &["fast".to_string(), "slow".to_string()])
            .await
            .expect("update");
        assert_eq!(again.id, combo.id);
        assert_eq!(s.list_combos().await.expect("list").len(), 1);

        s.upsert_alias("  Fast Path ", "openai/gpt-4.1")
            .await
            .expect("alias");
        let aliases = s.list_aliases().await.expect("aliases");
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases[0].alias, "fast-path");
        for spelling in ["Fast Path", "FAST-PATH", "fast-path"] {
            assert_eq!(
                s.alias_target(spelling).await.expect("target").as_deref(),
                Some("openai/gpt-4.1"),
                "{spelling} resolves"
            );
        }
        assert!(s.delete_alias("Fast Path").await.expect("delete"));
        assert!(s.list_aliases().await.expect("aliases").is_empty());

        assert!(s.upsert_combo("///", &["fast".to_string()]).await.is_err());
        assert!(s.upsert_alias(" - ", "openai/gpt-4.1").await.is_err());
    });
}

#[test]
fn combos_upsert_preserve_order_and_identity() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let models = vec![
            "claude/claude-sonnet-4".to_string(),
            "codex/gpt-5".to_string(),
            "openai/gpt-4o".to_string(),
        ];
        let created = s.upsert_combo("best", &models).await.expect("create");
        assert_eq!(created.models, models);
        assert_eq!(created.name, "best");

        let updated = s
            .upsert_combo("best", &["gemini/gemini-2.5-pro".to_string()])
            .await
            .expect("update");
        assert_eq!(updated.id, created.id, "upsert keeps the row id");
        assert_eq!(updated.created_at, created.created_at);
        assert_eq!(updated.models, vec!["gemini/gemini-2.5-pro".to_string()]);

        s.upsert_combo("cheap", &["groq/llama-3.1-8b".to_string()])
            .await
            .expect("second");
        let all = s.list_combos().await.expect("list");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "best");

        let got = s.get_combo("best").await.expect("get").expect("some");
        assert_eq!(got.models, vec!["gemini/gemini-2.5-pro".to_string()]);
        assert!(s.get_combo("missing").await.expect("get").is_none());

        assert!(s.delete_combo("best").await.expect("del"));
        assert!(!s.delete_combo("best").await.expect("del again"));
        assert_eq!(s.list_combos().await.expect("list").len(), 1);
    });
}
