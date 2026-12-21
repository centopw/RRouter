use super::{rt, TempDir};
use rrouter_store::Store;
use uuid::Uuid;

#[test]
fn ephemeral_sessions_are_pruned_on_boot_but_remember_me_survives() {
    let dir = TempDir::new("session-prune");
    let store = Store::open(&dir.db(), None).expect("store");
    let user = Uuid::new_v4();
    let now = 4_000_000_000i64;
    rt().block_on(async {
        store
            .create_session("ephemeral", user, now + 3600, false, None, None)
            .await
            .expect("ephemeral");
        store
            .create_session("remembered", user, now + 3600, true, None, None)
            .await
            .expect("remembered");
        assert_eq!(store.prune_ephemeral_sessions().await.expect("prune"), 1);
        let left = store.sessions_for_user(user).await.expect("sessions");
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].token_hash, "remembered");
    });
}

#[test]
fn session_device_metadata_is_bounded_and_optional() {
    let dir = TempDir::new("session-device");
    let store = Store::open(&dir.db(), None).expect("store");
    let user = Uuid::new_v4();
    let now = 4_000_000_000i64;
    let ua = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/537.36 \
              (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
    let long_ip = "7".repeat(200);
    let long_ua = "A".repeat(2000);
    rt().block_on(async {
        store
            .create_session(
                "with-device",
                user,
                now,
                false,
                Some("203.0.113.7"),
                Some(ua),
            )
            .await
            .expect("device session");
        store
            .create_session("without-device", user, now, false, None, None)
            .await
            .expect("legacy-shaped session");
        store
            .create_session("bounded", user, now, false, Some(&long_ip), Some(&long_ua))
            .await
            .expect("oversized metadata");
        let rows = store.sessions_for_user(user).await.expect("sessions");
        let by_hash = |hash: &str| {
            rows.iter()
                .find(|row| row.token_hash == hash)
                .unwrap_or_else(|| panic!("{hash}"))
        };
        let device = by_hash("with-device");
        assert_eq!(device.ip.as_deref(), Some("203.0.113.7"));
        assert_eq!(device.user_agent.as_deref(), Some(ua));
        let none = by_hash("without-device");
        assert_eq!(none.ip, None);
        assert_eq!(none.user_agent, None);
        let bounded = by_hash("bounded");
        assert_eq!(
            bounded.ip.as_deref().map(str::len),
            Some(rrouter_store::MAX_SESSION_IP)
        );
        assert_eq!(
            bounded.user_agent.as_deref().map(str::len),
            Some(rrouter_store::MAX_SESSION_USER_AGENT)
        );
        assert!(!rows.is_empty());
    });
}
