use super::{rt, TempDir};
use rrouter_store::{ApiKeyPatch, Guardrails, Store};
use uuid::Uuid;

#[test]
fn guardrails_round_trip_through_patch_and_clear() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("team")).await.expect("create");
        assert_eq!(key.guardrails, None, "a new key has no policy");

        let policy = Guardrails {
            max_prompt_chars: Some(20_000),
            blocked: vec!["secret".into(), "ssn:".into()],
            scan_output: true,
            ..Guardrails::default()
        };
        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(policy.clone())),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(patched.guardrails, Some(policy.clone()));
        let read = s.get_api_key(key.id).await.expect("read").expect("row");
        assert_eq!(read.guardrails, Some(policy.clone()));
        assert_eq!(s.list_api_keys().await.expect("list"), vec![read]);

        let patched = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(Guardrails {
                        max_prompt_chars: Some(500),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert_eq!(
            patched.guardrails,
            Some(Guardrails {
                max_prompt_chars: Some(500),
                ..Default::default()
            }),
            "an empty document replaces the policy, it does not merge into it"
        );

        let cleared = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(Guardrails::default())),
                    ..Default::default()
                },
            )
            .await
            .expect("empty")
            .expect("exists");
        assert_eq!(cleared.guardrails, None);
        assert_eq!(
            s.get_api_key(key.id)
                .await
                .expect("read")
                .expect("row")
                .guardrails,
            None
        );

        s.update_api_key(
            key.id,
            &ApiKeyPatch {
                guardrails: Some(Some(policy)),
                ..Default::default()
            },
        )
        .await
        .expect("restore")
        .expect("exists");
        let cleared = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(None),
                    ..Default::default()
                },
            )
            .await
            .expect("clear")
            .expect("exists");
        assert_eq!(cleared.guardrails, None);
    });
}

#[test]
fn guardrails_reject_an_unenforceable_policy() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let (_, key) = s.create_api_key(Some("team")).await.expect("create");
        let reject = |policy: Guardrails| {
            let id = key.id;
            async move {
                let err = s
                    .update_api_key(
                        id,
                        &ApiKeyPatch {
                            guardrails: Some(Some(policy)),
                            ..Default::default()
                        },
                    )
                    .await
                    .expect_err("a bad policy is a client error");
                assert!(
                    matches!(err, rrouter_core::Error::BadRequest(_)),
                    "not a 400: {err:?}"
                );
                err.to_string()
            }
        };

        let message = reject(Guardrails {
            blocked: vec!["x".into(); Guardrails::MAX_BLOCKED_TERMS + 1],
            ..Default::default()
        })
        .await;
        assert!(message.contains("at most 200"), "{message}");

        let message = reject(Guardrails {
            blocked: vec!["x".repeat(Guardrails::MAX_TERM_CHARS + 1)],
            ..Default::default()
        })
        .await;
        assert!(message.contains("200 characters"), "{message}");

        let message = reject(Guardrails {
            blocked: vec![String::new()],
            ..Default::default()
        })
        .await;
        assert!(message.contains("must not be empty"), "{message}");

        assert_eq!(
            s.get_api_key(key.id)
                .await
                .expect("read")
                .expect("row")
                .guardrails,
            None,
            "nothing was stored"
        );

        let ok = s
            .update_api_key(
                key.id,
                &ApiKeyPatch {
                    guardrails: Some(Some(Guardrails {
                        blocked: vec!["x".repeat(Guardrails::MAX_TERM_CHARS)],
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )
            .await
            .expect("patch")
            .expect("exists");
        assert!(ok.guardrails.is_some());
    });
}

#[test]
fn malformed_guardrails_blob_is_a_storage_failure() {
    let dir = TempDir::new("badpolicy");
    let store = dir.store();
    let id = Uuid::new_v4();
    {
        let conn = rusqlite::Connection::open(dir.db()).expect("open raw");
        conn.execute(
            "INSERT INTO api_keys (id, key_hash, name, is_active, created_at, guardrails) \
             VALUES (?1, 'h', 'broken', 1, 1, '{\"blocked\": \"not-a-list\"}')",
            [id.to_string()],
        )
        .expect("broken row");
    }
    let err = rt()
        .block_on(store.get_api_key(id))
        .expect_err("a malformed policy cannot be read");
    assert!(
        matches!(err, rrouter_core::Error::Store(_)),
        "not a storage failure: {err:?}"
    );
}

#[test]
fn guardrails_match_case_insensitively_and_name_the_term() {
    let policy = Guardrails {
        blocked: vec!["Secret".into(), "ärger".into()],
        ..Default::default()
    };
    assert_eq!(policy.hit("my SECRET token"), Some("Secret"));
    assert_eq!(policy.hit("kein ÄRGER hier"), Some("ärger"));
    assert_eq!(policy.hit("nothing to see"), None);
    assert_eq!(
        policy.hit("CLASSIFIED secret"),
        Some("Secret"),
        "the policy's spelling is what the refusal names"
    );

    let none = Guardrails::default();
    assert_eq!(none.hit("anything"), None);
    assert!(none.is_empty());
    assert!(!none.scans_output(), "scan_output without terms is a no-op");
    let scan_only = Guardrails {
        scan_output: true,
        ..Default::default()
    };
    assert!(!scan_only.is_empty());
    assert!(!scan_only.scans_output(), "nothing to scan for");
    assert!(policy_with_term().scans_output());
}

fn policy_with_term() -> Guardrails {
    Guardrails {
        blocked: vec!["x".into()],
        scan_output: true,
        ..Default::default()
    }
}
