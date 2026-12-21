use super::{rt, TempDir};
use rrouter_store::{ModelRow, ProviderProfile, Store};

fn seed_legacy_named_rows(dir: &TempDir) {
    let conn = rusqlite::Connection::open(dir.db()).expect("create");
    conn.execute_batch(
        "CREATE TABLE combos ( \
           id TEXT PRIMARY KEY, name TEXT UNIQUE NOT NULL, models TEXT NOT NULL, \
           created_at INTEGER NOT NULL); \
         CREATE TABLE model_aliases (alias TEXT PRIMARY KEY, target TEXT NOT NULL); \
         CREATE TABLE usage ( \
           id INTEGER PRIMARY KEY AUTOINCREMENT, ts INTEGER NOT NULL, provider TEXT NOT NULL, \
           model TEXT NOT NULL, status INTEGER NOT NULL); \
         CREATE INDEX idx_usage_ts ON usage(ts DESC); \
         INSERT INTO combos (id, name, models, created_at) \
         VALUES ('6f2b1c00-0000-4000-8000-000000000001', 'Main Combo', '[\"fast\"]', 0); \
         INSERT INTO model_aliases (alias, target) VALUES ('Fast Path', 'openai/gpt-4.1'); \
         INSERT INTO usage (ts, provider, model, status) VALUES (1, '', 'fast', 200); \
         ALTER TABLE usage ADD COLUMN connection_id TEXT; \
         CREATE INDEX idx_usage_connection_ts ON usage(connection_id, ts);",
    )
    .expect("seed legacy rows");
}

#[test]
fn model_costs_returns_published_rows_for_the_named_providers() {
    let store = Store::open_in_memory().expect("mem");
    let row =
        |provider: &str, model: &str, source: &str, cost: Option<serde_json::Value>| ModelRow {
            provider: provider.to_string(),
            model: model.to_string(),
            display: None,
            context: None,
            max_output: None,
            caps: serde_json::json!({}),
            cost,
            source: source.to_string(),
            updated_at: 0,
        };
    rt().block_on(async {
        store
            .upsert_model(&row(
                "openai",
                "gpt-test",
                "synced",
                Some(serde_json::json!({"input": 1.0, "output": 2.0})),
            ))
            .await
            .expect("priced row");
        store
            .upsert_model(&row("codex", "gpt-test", "upstream", None))
            .await
            .expect("unpriced row");
        store
            .upsert_model(&row(
                "anthropic",
                "other-model",
                "synced",
                Some(serde_json::json!({"input": 3.0, "output": 4.0})),
            ))
            .await
            .expect("other model");

        let rows = store
            .model_costs("gpt-test", &["codex", "openai"])
            .await
            .expect("costs");
        assert_eq!(
            rows.len(),
            1,
            "the unpriced row and the other model are not prices"
        );
        assert_eq!(rows[0].provider, "openai");
        assert_eq!(rows[0].source, "synced");
        assert_eq!(rows[0].cost["input"], 1.0);

        assert!(store
            .model_costs("gpt-test", &[])
            .await
            .expect("none")
            .is_empty());
    });
}

#[test]
fn aliases_and_disabled_models_upsert_list_delete() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        s.upsert_alias("fast", "groq/llama-3.1-8b")
            .await
            .expect("a1");
        s.upsert_alias("smart", "anthropic/claude-sonnet-4")
            .await
            .expect("a2");
        s.upsert_alias("fast", "cerebras/llama-3.1-8b")
            .await
            .expect("a1 update");
        let aliases = s.list_aliases().await.expect("list");
        assert_eq!(aliases.len(), 2);
        assert_eq!(aliases[0].alias, "fast");
        assert_eq!(
            aliases[0].target, "cerebras/llama-3.1-8b",
            "upsert replaces target"
        );
        assert!(s.delete_alias("fast").await.expect("del"));
        assert!(!s.delete_alias("fast").await.expect("del again"));
        assert_eq!(s.list_aliases().await.expect("list").len(), 1);

        s.set_disabled("gpt-4o", true).await.expect("disable");
        s.set_disabled("gpt-4o", true).await.expect("disable twice");
        s.set_disabled("o3", true).await.expect("disable");
        assert_eq!(
            s.disabled_models().await.expect("dis"),
            vec!["gpt-4o", "o3"]
        );
        s.set_disabled("gpt-4o", false).await.expect("enable");
        assert_eq!(s.disabled_models().await.expect("dis"), vec!["o3"]);
    });
}

#[test]
fn legacy_rows_are_rewritten_by_the_backfill_and_their_old_names_still_resolve() {
    let dir = TempDir::new("legacy-rows");
    seed_legacy_named_rows(&dir);
    let store = Store::open(&dir.db(), None).expect("open");
    let s = &store;

    let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
    let combo: (String, String) = conn
        .query_row("SELECT name, legacy_names FROM combos", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("combo row");
    assert_eq!(
        combo,
        ("main-combo".to_string(), r#"["Main Combo"]"#.to_string())
    );
    let alias: (String, String) = conn
        .query_row("SELECT alias, legacy_names FROM model_aliases", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("alias");
    assert_eq!(
        alias,
        ("fast-path".to_string(), r#"["Fast Path"]"#.to_string())
    );
    drop(conn);

    rt().block_on(async {
        for spelling in ["Main Combo", "main combo", "MAIN-COMBO", "main-combo"] {
            let hit = s.get_combo(spelling).await.expect("get").expect(spelling);
            assert_eq!(hit.name, "main-combo", "{spelling} resolves");
        }
        for spelling in ["Fast Path", "fast path", "FAST-PATH"] {
            assert_eq!(
                s.alias_target(spelling).await.expect("alias").as_deref(),
                Some("openai/gpt-4.1"),
                "{spelling} resolves"
            );
        }
        assert_eq!(
            s.list_aliases().await.expect("list")[0].alias,
            "fast-path",
            "the routing list is canonical"
        );

        s.upsert_combo(" Main Combo ", &["slow".to_string()])
            .await
            .expect("repost");
        assert_eq!(s.list_combos().await.expect("list").len(), 1);
        assert_eq!(
            s.next_combo_start("Main Combo").await.expect("start"),
            Some(0)
        );

        assert!(s.delete_alias("Fast Path").await.expect("delete"));
        assert!(s.alias_target("fast-path").await.expect("gone").is_none());
    });
}

#[test]
fn backfill_refuses_names_that_collide_instead_of_dropping_one() {
    let dir = TempDir::new("collide");
    seed_legacy_named_rows(&dir);
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("reopen");
        conn.execute_batch(
            "INSERT INTO combos (id, name, models, created_at) \
             VALUES ('6f2b1c00-0000-4000-8000-000000000002', 'main-combo', '[\"b\"]', 0);",
        )
        .expect("second spelling");
    }
    let err = Store::open(&dir.db(), None).expect_err("collision must fail the upgrade");
    let text = err.to_string();
    assert!(
        text.contains("Main Combo") && text.contains("main-combo"),
        "both names reported: {text}"
    );
}

#[test]
fn preset_and_group_names_are_canonical_and_legacy_spellings_resolve() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let layout = rrouter_store::LayoutDocument {
            schema_version: rrouter_store::LAYOUT_SCHEMA_VERSION,
            auto_include_new: false,
            items: Vec::new(),
            groups: vec![rrouter_store::LayoutGroup {
                id: "g-1".into(),
                name: "Main Board".into(),
                slug: None,
                provider: None,
                visible: true,
                access: None,
            }],
        };
        let preset = s
            .create_model_preset("Ops Board", None, &layout, "test")
            .await
            .expect("create");
        assert_eq!(preset.name, "ops-board");
        assert_eq!(preset.layout.groups[0].name, "main-board");
        assert_eq!(preset.layout.groups[0].slug.as_deref(), Some("main-board"));

        let found = s.model_presets_named("Ops Board").await.expect("lookup");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, preset.id);
        assert_eq!(
            s.model_presets_named("OPS-BOARD")
                .await
                .expect("lookup")
                .len(),
            1
        );

        let copy = s
            .duplicate_model_preset(preset.id, "Copy", "test")
            .await
            .expect("duplicate");
        assert_eq!(copy.name, "copy");
        let err = s
            .update_model_preset_meta(copy.id, Some("Ops Board"), None, "test")
            .await
            .expect_err("name taken");
        assert!(err.to_string().contains("ops-board"), "{err}");

        let renamed = s
            .update_model_preset_meta(copy.id, Some("Copied Board"), None, "test")
            .await
            .expect("rename")
            .expect("found");
        assert_eq!(renamed.name, "copied-board");
        let by_old = s.model_presets_named("copy").await.expect("legacy lookup");
        assert_eq!(by_old.len(), 1);
        assert_eq!(by_old[0].id, copy.id);
    });
}

#[test]
fn provider_profiles_keep_a_currency_and_usd_rate_across_edits_and_restarts() {
    let dir = TempDir::new("profile-currency");
    let profile = ProviderProfile {
        provider: "vilao".into(),
        code: "vilao".into(),
        display: Some("Vilao".into()),
        dialect: Some("openai".into()),
        base_url: Some("https://vilao.example/v1".into()),
        created_at: 1,
        currency: "USD".into(),
        usd_rate: 1.0,
    };
    {
        let store = dir.store();
        rt().block_on(store.create_custom_provider(&profile))
            .expect("create");
        let found = rt()
            .block_on(store.provider_profile("vilao"))
            .expect("read")
            .expect("row");
        assert_eq!((found.currency.as_str(), found.usd_rate), ("USD", 1.0));
        let rate = 1.0 / 26000.0;
        assert!(rt()
            .block_on(store.set_provider_currency("vilao", "VND", rate))
            .expect("set"));
        assert!(!rt()
            .block_on(store.set_provider_currency("nobody", "VND", rate))
            .expect("set"));
    }
    let store = dir.store();
    let found = rt()
        .block_on(store.provider_profile("vilao"))
        .expect("read")
        .expect("row");
    assert_eq!(found.currency, "VND");
    assert_eq!(found.usd_rate, 1.0 / 26000.0);
    let edited = ProviderProfile {
        display: Some("Vilao 2".into()),
        ..found
    };
    assert!(rt()
        .block_on(store.update_custom_provider(&edited))
        .expect("update"));
    let again = rt()
        .block_on(store.provider_profile("vilao"))
        .expect("read")
        .expect("row");
    assert_eq!(
        (again.currency.as_str(), again.usd_rate),
        ("VND", 1.0 / 26000.0)
    );
}
