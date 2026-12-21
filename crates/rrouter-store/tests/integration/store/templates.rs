use super::rt;
use rrouter_store::Store;
use uuid::Uuid;

#[test]
fn templates_create_list_get_rename_delete() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let support = s
            .create_template("support", "You are support.")
            .await
            .expect("create");
        assert_eq!(support.name, "support");
        assert_eq!(support.body, "You are support.");
        assert_eq!(support.version, 1);
        assert!(support.created_at > 0);
        assert_eq!(support.created_at, support.updated_at);
        assert_eq!(
            Uuid::parse_str(&support.id).expect("uuid id").to_string(),
            support.id,
            "template ids are UUID strings"
        );

        s.create_template("billing", "You are billing.")
            .await
            .expect("second");
        let all = s.list_templates().await.expect("list");
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].name, "billing", "list is ordered by name");

        let got = s
            .get_template(&support.id)
            .await
            .expect("get")
            .expect("row");
        assert_eq!(got.body, "You are support.");
        assert!(s.get_template("no-such-id").await.expect("get").is_none());
        assert_eq!(
            s.get_template_by_name("support")
                .await
                .expect("by name")
                .expect("row")
                .id,
            support.id
        );

        let renamed = s
            .update_template(&support.id, Some("helpdesk"), "You are support.")
            .await
            .expect("rename");
        assert_eq!(renamed.name, "helpdesk");
        assert_eq!(renamed.body, "You are support.");
        assert_eq!(renamed.version, 1, "a rename does not create a revision");
        assert!(s
            .get_template_by_name("support")
            .await
            .expect("by name")
            .is_none());

        assert!(s.delete_template(&support.id).await.expect("delete"));
        assert!(!s.delete_template(&support.id).await.expect("delete again"));
        assert!(s.get_template(&support.id).await.expect("get").is_none());
        assert_eq!(s.list_templates().await.expect("list").len(), 1);
    });
}

#[test]
fn template_body_change_bumps_version_and_history_is_newest_first() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let t = s.create_template("agent", "one").await.expect("create");

        let same = s
            .update_template(&t.id, None, "one")
            .await
            .expect("same body");
        assert_eq!(same.version, 1, "an unchanged body is not a new revision");
        assert_eq!(same.updated_at, t.updated_at);
        assert_eq!(s.template_versions(&t.id).await.expect("history").len(), 1);

        let two = s
            .update_template(&t.id, None, "two")
            .await
            .expect("body change");
        assert_eq!(two.version, 2);
        assert_eq!(two.body, "two");
        assert_eq!(two.name, "agent");
        assert_eq!(two.created_at, t.created_at, "the first timestamp is kept");
        assert!(two.updated_at >= t.updated_at);

        let three = s
            .update_template(&t.id, Some("agent-v2"), "three")
            .await
            .expect("rename + body");
        assert_eq!(three.version, 3);
        assert_eq!(three.name, "agent-v2");

        let history = s.template_versions(&t.id).await.expect("history");
        let versions: Vec<i64> = history.iter().map(|v| v.version).collect();
        assert_eq!(versions, vec![3, 2, 1], "newest first");
        let bodies: Vec<&str> = history.iter().map(|v| v.body.as_str()).collect();
        assert_eq!(bodies, vec!["three", "two", "one"]);
        assert!(s
            .template_versions("no-such-id")
            .await
            .expect("history")
            .is_empty());
    });
}

#[test]
fn deleting_a_template_removes_its_versions() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let t = s.create_template("auditor", "v1").await.expect("create");
        s.update_template(&t.id, None, "v2").await.expect("bump");
        assert_eq!(s.template_versions(&t.id).await.expect("history").len(), 2);

        assert!(s.delete_template(&t.id).await.expect("delete"));
        assert!(
            s.template_versions(&t.id)
                .await
                .expect("history")
                .is_empty(),
            "the history rows go with the template"
        );

        let again = s
            .create_template("auditor", "fresh")
            .await
            .expect("recreate");
        assert_eq!(again.version, 1);
        assert_eq!(
            s.template_versions(&again.id).await.expect("history").len(),
            1
        );
    });
}

#[test]
fn template_duplicate_names_and_lengths_are_rejected() {
    let store = Store::open_in_memory().expect("mem");
    let s = &store;
    rt().block_on(async {
        let first = s.create_template("dup", "body").await.expect("create");
        let err = s
            .create_template("dup", "other")
            .await
            .expect_err("duplicate name");
        assert_eq!(err.status(), 400, "{err}");

        let other = s.create_template("other", "body").await.expect("second");
        let err = s
            .update_template(&other.id, Some("dup"), "body")
            .await
            .expect_err("rename onto a taken name");
        assert_eq!(err.status(), 400, "{err}");
        s.update_template(&first.id, Some("dup"), "body")
            .await
            .expect("same name");

        let err = s
            .update_template("missing", None, "body")
            .await
            .expect_err("unknown id");
        assert_eq!(err.status(), 404, "{err}");

        assert_eq!(
            s.create_template("", "b")
                .await
                .expect_err("empty")
                .status(),
            400
        );
        assert_eq!(
            s.create_template("   ", "b")
                .await
                .expect_err("blank")
                .status(),
            400
        );
        let long_name = "n".repeat(101);
        assert_eq!(
            s.create_template(&long_name, "b")
                .await
                .expect_err("long")
                .status(),
            400
        );
        s.create_template(&"n".repeat(100), "b")
            .await
            .expect("100-char name");

        s.create_template("max-body", &"x".repeat(100_000))
            .await
            .expect("max body");
        let err = s
            .create_template("over-body", &"x".repeat(100_001))
            .await
            .expect_err("over max body");
        assert_eq!(err.status(), 400, "{err}");
        assert!(
            s.get_template_by_name("over-body")
                .await
                .expect("lookup")
                .is_none(),
            "a rejected create writes nothing"
        );
    });
}
