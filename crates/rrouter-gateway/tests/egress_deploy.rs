//! Auto-deploy of the bundled edge relay: platform calls, registration, and the egress
//! duplicate rule.
//!
//! Every HTTP endpoint the deployer talks to is a local axum mock injected through
//! `PlatformApis` / `PoolApi`, so these tests never reach Cloudflare, Vercel, Netlify or
//! the internet. What they pin:
//!
//! * the exact platform calls a deploy makes (multipart worker upload with a
//!   `secret_text` binding, Vercel inline deployment, Netlify digest deploy + upload);
//! * that a missing scope is a loud, typed failure that names the platform and leaks
//!   neither the platform token nor the relay secret;
//! * that registration goes through the pool's own JSON contract, reuses the relay's
//!   existing secret on refresh, and never resends it;
//! * that an egress address another member already reports is flagged as a duplicate
//!   bucket — a second script in one account is not a second quota bucket.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use rrouter_gateway::egress::{EgressKind, EgressMode, MemberInput};
use rrouter_gateway::egress_deploy::{
    chain_json, default_id, duplicate_bucket, health_url, registration_body, relay_source,
    resolve_secret_ref, slugify, DeployError, DeploySpec, Deployer, PlatformApis, PollPolicy,
    PoolApi, RelayPlatform, RelayUpstream, Secret,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

// ------------------------------------------------------------------ mock server

type Behaviour = Arc<dyn Fn(&str, &str, &HeaderMap, &str) -> (u16, String) + Send + Sync>;

#[derive(Clone, Debug)]
struct Hit {
    method: String,
    path: String,
    query: String,
    body: String,
    headers: HeaderMap,
}

#[derive(Clone)]
struct MockState {
    hits: Arc<Mutex<Vec<Hit>>>,
    behaviour: Behaviour,
}

struct Mock {
    base: String,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl Mock {
    fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }

    fn find(&self, method: &str, path_fragment: &str) -> Option<Hit> {
        self.hits()
            .into_iter()
            .find(|hit| hit.method == method && hit.path.contains(path_fragment))
    }

    fn count(&self, method: &str, path_fragment: &str) -> usize {
        self.hits()
            .iter()
            .filter(|hit| hit.method == method && hit.path.contains(path_fragment))
            .count()
    }
}

async fn mock_handler(
    State(state): State<MockState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = String::from_utf8_lossy(&body).into_owned();
    state.hits.lock().unwrap().push(Hit {
        method: method.to_string(),
        path: uri.path().to_string(),
        query: uri.query().unwrap_or_default().to_string(),
        body: body.clone(),
        headers: headers.clone(),
    });
    let (status, text) = (state.behaviour)(method.as_str(), &uri.to_string(), &headers, &body);
    (
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        [("content-type", "application/json")],
        text,
    )
        .into_response()
}

/// Start a mock whose behaviour may embed its own base URL (a platform response has to
/// point the health probe somewhere that answers).
async fn spawn_mock<F>(behaviour_for_base: F) -> Mock
where
    F: FnOnce(String) -> Behaviour + Send + 'static,
{
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock");
    let address = listener.local_addr().expect("mock address");
    let base = format!("http://{address}");
    let hits = Arc::new(Mutex::new(Vec::new()));
    let state = MockState {
        hits: Arc::clone(&hits),
        behaviour: behaviour_for_base(base.clone()),
    };
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            Router::new().fallback(mock_handler).with_state(state),
        )
        .await;
    });
    Mock { base, hits }
}

fn json_reply(status: u16, body: Value) -> (u16, String) {
    (status, body.to_string())
}

// ------------------------------------------------------------------ fixtures

const TOKEN: &str = "platform-token-must-not-leak";
const RELAY_SECRET: &str = "relay-secret-must-not-leak";
const EGRESS_IP: &str = "203.0.113.44";

/// Serves `/health` for the deployed relay, on the origin the platform hands back.
async fn relay_mock() -> Mock {
    spawn_mock(|_base| {
        Arc::new(move |_method, uri, headers, _body| {
            if !uri.contains("/health") {
                return json_reply(404, json!({ "error": "no route" }));
            }
            if headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                != Some(&format!("Bearer {RELAY_SECRET}"))
            {
                return json_reply(401, json!({ "error": "unauthorized" }));
            }
            json_reply(
                200,
                json!({
                    "ok": true,
                    "runtime": "cloudflare-workers",
                    "version": "2",
                    "configured": true,
                    "keys": true,
                    "upstreams": 1,
                    "egress": [{ "ip": EGRESS_IP, "colo": "HKG" }],
                }),
            )
        })
    })
    .await
}

/// The pool's admin API: upserts, listing for the duplicate check, and the health trigger.
async fn pool_mock(existing: Vec<Value>) -> Mock {
    let members = Arc::new(Mutex::new(existing));
    spawn_mock(move |_base| {
        let members = Arc::clone(&members);
        Arc::new(move |method, uri, _headers, body| {
            if method == "GET" && uri.contains("/api/egress") {
                let list = members.lock().unwrap().clone();
                return json_reply(200, json!({ "members": list, "summary": {} }));
            }
            if method == "POST" && uri.contains("/api/egress/health") {
                return json_reply(200, json!({ "members": [], "summary": {} }));
            }
            if method == "POST" && uri.contains("/api/egress") {
                let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                return json_reply(200, json!({ "member": request, "created": true }));
            }
            json_reply(404, json!({ "error": { "message": "no route" } }))
        })
    })
    .await
}

async fn cloudflare_mock(upload_status: u16, subdomain: Option<&str>) -> Mock {
    let subdomain = subdomain.map(str::to_string);
    spawn_mock(move |_base| {
        let subdomain = subdomain.clone();
        Arc::new(move |method, uri, _headers, _body| {
            if method == "GET" && uri.ends_with("/workers/subdomain") {
                return match &subdomain {
                    Some(subdomain) => json_reply(200, json!({ "result": { "subdomain": subdomain } })),
                    None => json_reply(
                        404,
                        json!({ "success": false, "errors": [{ "code": 10007, "message": "workers.dev subdomain not found" }] }),
                    ),
                };
            }
            if method == "PUT" && uri.contains("/workers/scripts/") && uri.ends_with("/subdomain") {
                return json_reply(200, json!({ "success": true, "result": { "enabled": true } }));
            }
            if method == "PUT" && uri.contains("/workers/scripts/") {
                if !(200..300).contains(&upload_status) {
                    return json_reply(
                        upload_status,
                        json!({
                            "success": false,
                            "errors": [{ "code": 10000, "message": "Authentication error: token lacks Workers Scripts:Edit" }]
                        }),
                    );
                }
                return json_reply(200, json!({ "success": true, "result": { "id": "script" } }));
            }
            json_reply(404, json!({ "success": false, "errors": [{ "message": "no route" }] }))
        })
    })
    .await
}

async fn vercel_mock(relay_base: String) -> Mock {
    let polls = Arc::new(AtomicUsize::new(0));
    spawn_mock(move |base| {
        let polls = Arc::clone(&polls);
        let relay_base = relay_base.clone();
        let base = base.clone();
        Arc::new(move |method, uri, _headers, _body| {
            if method == "POST" && uri.contains("/v13/deployments") {
                return json_reply(
                    200,
                    json!({
                        "id": "dpl_1",
                        "url": format!("{relay_base}/vercel/site"),
                        "readyState": "QUEUED",
                    }),
                );
            }
            if method == "GET" && uri.contains("/v13/deployments/dpl_1") {
                polls.fetch_add(1, Ordering::SeqCst);
                let _ = &base;
                return json_reply(
                    200,
                    json!({
                        "id": "dpl_1",
                        "url": format!("{relay_base}/vercel/site"),
                        "readyState": "READY",
                    }),
                );
            }
            json_reply(404, json!({ "error": { "message": "no route" } }))
        })
    })
    .await
}

async fn netlify_mock(relay_base: String) -> Mock {
    let polls = Arc::new(AtomicUsize::new(0));
    spawn_mock(move |_base| {
        let polls = Arc::clone(&polls);
        let relay_base = relay_base.clone();
        Arc::new(move |method, uri, _headers, body| {
            if method == "GET" && uri.contains("/api/v1/sites?")
                || (method == "GET" && uri.ends_with("/api/v1/sites"))
            {
                return json_reply(200, json!([]));
            }
            if method == "POST" && uri.contains("/api/v1/sites") && !uri.contains("/deploys") {
                return json_reply(
                    201,
                    json!({
                        "id": "site_1",
                        "name": "freellmapi-edge",
                        "ssl_url": format!("{relay_base}/netlify/site"),
                        "build_settings": { "cmd": "" },
                    }),
                );
            }
            if method == "PATCH" && uri.contains("/api/v1/sites/site_1") {
                return json_reply(
                    200,
                    json!({ "id": "site_1", "build_settings": { "cmd": "" } }),
                );
            }
            if method == "POST" && uri.contains("/api/v1/sites/site_1/deploys") {
                let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                let required: Vec<Value> = request
                    .get("files")
                    .and_then(Value::as_object)
                    .map(|files| files.values().cloned().collect())
                    .unwrap_or_default();
                return json_reply(
                    201,
                    json!({ "id": "dep_1", "required": required, "state": "preparing" }),
                );
            }
            if method == "PUT" && uri.contains("/api/v1/deploys/dep_1/files/") {
                return json_reply(200, json!({}));
            }
            if method == "GET" && uri.contains("/api/v1/deploys/dep_1") {
                polls.fetch_add(1, Ordering::SeqCst);
                return json_reply(200, json!({ "id": "dep_1", "state": "ready" }));
            }
            json_reply(404, json!({ "message": "no route" }))
        })
    })
    .await
}

fn spec(platform: RelayPlatform, project: &str) -> DeploySpec {
    DeploySpec {
        id: default_id(platform, project),
        platform,
        token: Secret::new(TOKEN),
        project: project.to_string(),
        account_ref: Some("acct_123".to_string()),
        platforms: vec!["kilo".into(), "ovh".into()],
        region_hint: Some("hkg".into()),
        region: Some("sin1".into()),
        mode: "passthrough".into(),
        max_rps: Some(2.0),
        max_rpd: Some(200),
        upstreams: vec![RelayUpstream {
            url: "https://api.ovh.example/v1".into(),
            key: Some(Secret::new("upstream-key")),
            name: Some("ovh".into()),
        }],
        secret: Secret::new(RELAY_SECRET),
        secret_is_new: true,
        allow_targets: true,
        egress_echo: None,
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .expect("client")
}

fn fast_poll() -> PollPolicy {
    PollPolicy {
        interval: Duration::from_millis(1),
        attempts: 4,
        health_attempts: 2,
    }
}

fn assert_no_secrets(text: &str) {
    assert!(!text.contains(TOKEN), "platform token leaked: {text}");
    assert!(!text.contains(RELAY_SECRET), "relay secret leaked: {text}");
}

// ------------------------------------------------------------------ cloudflare

#[tokio::test]
async fn cloudflare_deploy_uploads_the_bundled_worker_and_registers_the_member() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![]).await;
    let cloudflare = cloudflare_mock(200, Some("hce")).await;

    let apis = PlatformApis {
        cloudflare: cloudflare.base.clone(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: format!("{}/cf/{{project}}", relay.base),
    };
    let pool_api = PoolApi::new(http(), format!("{}/api", pool.base), None);
    let deployer = Deployer::new(http(), apis, pool_api).with_poll(fast_poll());
    let deployed = deployer
        .deploy(&spec(RelayPlatform::Cloudflare, "freellmapi-edge"))
        .await
        .expect("deploy");

    assert_eq!(deployed.platform, "cloudflare");
    assert_eq!(deployed.project, "freellmapi-edge");
    assert_eq!(
        deployed.base_url,
        format!("{}/cf/freellmapi-edge/v1", relay.base)
    );
    assert!(deployed.probe.ok, "health: {:?}", deployed.probe);
    assert_eq!(deployed.probe.egress_ip.as_deref(), Some(EGRESS_IP));
    assert_eq!(deployed.probe.colo.as_deref(), Some("HKG"));
    assert_eq!(
        deployed.probe.keys,
        Some(true),
        "the deployed relay must advertise x-edge-key support before the pool leases it"
    );
    assert!(deployed.created);
    assert_eq!(deployed.duplicate_of, None);

    // The script upload is a multipart module with the relay secret as a secret_text
    // binding, and the upstream chain as plain text — never a token.
    let upload = cloudflare
        .hits()
        .into_iter()
        .find(|hit| {
            hit.method == "PUT"
                && hit.path.contains("/workers/scripts/freellmapi-edge")
                && !hit.path.ends_with("/subdomain")
        })
        .expect("script upload");
    let content_type = upload
        .headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        content_type.starts_with("multipart/form-data; boundary="),
        "{content_type}"
    );
    assert!(upload.body.contains("name=\"metadata\""));
    assert!(upload.body.contains("name=\"worker.js\""));
    assert!(upload.body.contains("\"main_module\":\"worker.js\""));
    assert!(
        upload.body.contains("\"type\":\"secret_text\""),
        "the relay bearer is a secret binding"
    );
    assert!(upload.body.contains("\"name\":\"PROXY_KEY\""));
    assert!(
        upload.body.contains(RELAY_SECRET),
        "the binding must carry the relay secret"
    );
    assert!(upload.body.contains("\"name\":\"ALLOW_TARGETS\""));
    assert!(upload.body.contains("https://api.ovh.example/v1"));
    assert!(upload.body.contains("export default {"));

    // Registration goes through the pool contract and never resends a resolved secret.
    let upsert = pool.find("POST", "/api/egress").expect("pool upsert");
    let body: Value = serde_json::from_str(&upsert.body).expect("upsert json");
    assert_eq!(body["id"], "worker-freellmapi-edge");
    assert_eq!(body["kind"], "worker");
    assert_eq!(body["base_url"], deployed.base_url);
    assert_eq!(body["mode"], "passthrough");
    assert_eq!(body["enabled"], true);
    assert_eq!(body["secret"], RELAY_SECRET);
    assert_eq!(body["platforms"], json!(["kilo", "ovh"]));
    assert_eq!(body["region_hint"], "hkg");
    assert_eq!(body["max_rps"], 2.0);
    assert_eq!(body["max_rpd"], 200);
    assert_eq!(body["deploy"]["provider"], "cloudflare");
    assert_eq!(body["deploy"]["project"], "freellmapi-edge");
    assert_eq!(body["deploy"]["account_ref"], "acct_123");
    assert_eq!(body["deploy"]["source"], "builtin:edge-worker");
    assert_eq!(
        pool.count("POST", "/api/egress/health"),
        1,
        "health is re-probed through the pool"
    );
    assert_no_secrets(&deployed.body().to_string().replace(RELAY_SECRET, ""));
}

#[tokio::test]
async fn a_refresh_reuses_the_stored_secret_instead_of_writing_a_new_one() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![]).await;
    let cloudflare = cloudflare_mock(200, Some("hce")).await;
    let apis = PlatformApis {
        cloudflare: cloudflare.base.clone(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: format!("{}/cf/{{project}}", relay.base),
    };
    let pool_api = PoolApi::new(http(), format!("{}/api", pool.base), None);
    let deployer = Deployer::new(http(), apis, pool_api).with_poll(fast_poll());
    let mut spec = spec(RelayPlatform::Cloudflare, "freellmapi-edge");
    spec.secret_is_new = false;
    deployer.deploy(&spec).await.expect("deploy");

    let upsert = pool.find("POST", "/api/egress").expect("pool upsert");
    let body: Value = serde_json::from_str(&upsert.body).expect("upsert json");
    assert!(
        body.get("secret").is_none(),
        "a refresh must not resend the secret: {body}"
    );
}

#[tokio::test]
async fn a_token_without_scope_fails_loudly_and_names_the_platform() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![]).await;
    let cloudflare = cloudflare_mock(403, Some("hce")).await;
    let apis = PlatformApis {
        cloudflare: cloudflare.base.clone(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: format!("{}/cf/{{project}}", relay.base),
    };
    let pool_api = PoolApi::new(http(), format!("{}/api", pool.base), None);
    let deployer = Deployer::new(http(), apis, pool_api).with_poll(fast_poll());
    let error = deployer
        .deploy(&spec(RelayPlatform::Cloudflare, "freellmapi-edge"))
        .await
        .expect_err("403 must fail the deploy");

    assert!(
        matches!(
            error,
            DeployError::Auth {
                platform: "cloudflare",
                status: 403,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(error.status(), 403);
    assert!(
        error.to_string().contains("Workers Scripts:Edit"),
        "{error}"
    );
    assert_no_secrets(&format!("{error} {error:?}"));
    assert_eq!(
        pool.count("POST", "/api/egress"),
        0,
        "an unregistered relay must not appear in the pool"
    );
}

#[tokio::test]
async fn an_unclaimed_workers_dev_subdomain_is_a_configuration_error_before_upload() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![]).await;
    let cloudflare = cloudflare_mock(200, None).await;
    let apis = PlatformApis {
        cloudflare: cloudflare.base.clone(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: format!("{}/cf/{{project}}", relay.base),
    };
    let deployer = Deployer::new(
        http(),
        apis,
        PoolApi::new(http(), format!("{}/api", pool.base), None),
    )
    .with_poll(fast_poll());
    let error = deployer
        .deploy(&spec(RelayPlatform::Cloudflare, "freellmapi-edge"))
        .await
        .expect_err("missing subdomain");

    assert!(matches!(error, DeployError::Config(_)), "{error:?}");
    assert!(
        error.to_string().contains("workers.dev subdomain"),
        "{error}"
    );
    assert_eq!(
        cloudflare.count("PUT", "/workers/scripts/"),
        0,
        "nothing is uploaded without a public URL"
    );
}

#[tokio::test]
async fn a_shared_egress_address_is_reported_as_a_duplicate_bucket() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![json!({
        "id": "worker-sin",
        "kind": "worker",
        "base_url": "https://other.workers.dev/v1",
        "egress_ip": EGRESS_IP,
        "health": { "ok": true, "egress_ip": EGRESS_IP },
    })])
    .await;
    let cloudflare = cloudflare_mock(200, Some("hce")).await;
    let apis = PlatformApis {
        cloudflare: cloudflare.base.clone(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: format!("{}/cf/{{project}}", relay.base),
    };
    let deployer = Deployer::new(
        http(),
        apis,
        PoolApi::new(http(), format!("{}/api", pool.base), None),
    )
    .with_poll(fast_poll());
    let deployed = deployer
        .deploy(&spec(RelayPlatform::Cloudflare, "freellmapi-edge"))
        .await
        .expect("deploy");

    assert_eq!(deployed.duplicate_of.as_deref(), Some("worker-sin"));
    assert_eq!(deployed.body()["duplicate_bucket"], true);
}

#[tokio::test]
async fn a_relay_that_lost_its_bearer_binding_is_registered_with_a_warning() {
    let relay = spawn_mock(|_base| {
        Arc::new(move |_method, uri, _headers, _body| {
            if !uri.contains("/health") {
                return json_reply(404, json!({}));
            }
            json_reply(
                200,
                json!({ "ok": true, "configured": false, "egress": [] }),
            )
        })
    })
    .await;
    let pool = pool_mock(vec![]).await;
    let cloudflare = cloudflare_mock(200, Some("hce")).await;
    let apis = PlatformApis {
        cloudflare: cloudflare.base.clone(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: format!("{}/cf/{{project}}", relay.base),
    };
    let deployer = Deployer::new(
        http(),
        apis,
        PoolApi::new(http(), format!("{}/api", pool.base), None),
    )
    .with_poll(fast_poll());
    let deployed = deployer
        .deploy(&spec(RelayPlatform::Cloudflare, "freellmapi-edge"))
        .await
        .expect("deploy");
    let warning = deployed.warning.as_deref().unwrap_or_default();
    assert!(warning.contains("PROXY_KEY"), "{warning}");
    let upserts = pool
        .hits()
        .into_iter()
        .filter(|hit| hit.method == "POST" && hit.path == "/api/egress")
        .count();
    assert_eq!(upserts, 1, "the member is still visible");
}

// ------------------------------------------------------------------ vercel

#[tokio::test]
async fn vercel_deploys_inline_files_and_waits_for_ready() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![]).await;
    let vercel = vercel_mock(relay.base.clone()).await;
    let apis = PlatformApis {
        cloudflare: "http://127.0.0.1:1".into(),
        vercel: vercel.base.clone(),
        netlify: "http://127.0.0.1:1".into(),
        cloudflare_public: String::new(),
    };
    let deployer = Deployer::new(
        http(),
        apis,
        PoolApi::new(http(), format!("{}/api", pool.base), None),
    )
    .with_poll(fast_poll());
    let deployed = deployer
        .deploy(&spec(RelayPlatform::Vercel, "freellmapi-edge"))
        .await
        .expect("deploy");

    assert_eq!(deployed.base_url, format!("{}/vercel/site/v1", relay.base));
    let create = vercel
        .find("POST", "/v13/deployments")
        .expect("deployment creation");
    assert!(
        create.query.contains("slug=acct_123"),
        "team scope: {}",
        create.query
    );
    let body: Value = serde_json::from_str(&create.body).expect("json");
    assert_eq!(body["name"], "freellmapi-edge");
    assert_eq!(body["target"], "production");
    assert_eq!(body["regions"], json!(["sin1"]));
    let files = body["files"].as_array().expect("inline files");
    let function = files
        .iter()
        .find(|file| file["file"] == "api/v1/[...path].js")
        .expect("function file");
    assert!(function["data"]
        .as_str()
        .unwrap()
        .contains("Readable.fromWeb"));
    assert!(function["data"].as_str().unwrap().contains("handleRelay"));
    let config = files
        .iter()
        .find(|file| file["file"] == "vercel.json")
        .expect("vercel.json");
    assert!(config["data"].as_str().unwrap().contains("/api/v1/:path*"));
    assert!(
        vercel.count("GET", "/v13/deployments/dpl_1") >= 1,
        "the deploy waits for READY"
    );

    let upsert = pool.find("POST", "/api/egress").expect("upsert");
    let body: Value = serde_json::from_str(&upsert.body).expect("json");
    assert_eq!(body["kind"], "vercel");
    assert_eq!(body["deploy"]["provider"], "vercel");
    assert_no_secrets(&upsert.body.replace(RELAY_SECRET, "").replace(TOKEN, ""));
}

// ------------------------------------------------------------------ netlify

#[tokio::test]
async fn netlify_creates_the_site_clears_the_default_build_and_uploads_by_digest() {
    let relay = relay_mock().await;
    let pool = pool_mock(vec![]).await;
    let netlify = netlify_mock(relay.base.clone()).await;
    let apis = PlatformApis {
        cloudflare: "http://127.0.0.1:1".into(),
        vercel: "http://127.0.0.1:1".into(),
        netlify: netlify.base.clone(),
        cloudflare_public: String::new(),
    };
    let deployer = Deployer::new(
        http(),
        apis,
        PoolApi::new(http(), format!("{}/api", pool.base), None),
    )
    .with_poll(fast_poll());
    let deployed = deployer
        .deploy(&spec(RelayPlatform::Netlify, "freellmapi-edge"))
        .await
        .expect("deploy");

    assert_eq!(deployed.base_url, format!("{}/netlify/site/v1", relay.base));

    let created = netlify
        .find("POST", "/api/v1/sites")
        .expect("site creation");
    let body: Value = serde_json::from_str(&created.body).expect("json");
    assert_eq!(
        body["build_settings"]["cmd"], "",
        "an API-created site defaults to hugo"
    );
    assert!(
        created.query.contains("account_slug=acct_123"),
        "{}",
        created.query
    );

    let patched = netlify
        .find("PATCH", "/api/v1/sites/site_1")
        .expect("build settings patch");
    let body: Value = serde_json::from_str(&patched.body).expect("json");
    assert_eq!(body["build_settings"]["cmd"], "");

    let upload = netlify
        .find(
            "PUT",
            "/api/v1/deploys/dep_1/files/netlify/edge-functions/relay.js",
        )
        .expect("function upload");
    assert!(upload.body.contains("export const config"));
    assert!(upload.body.contains("handleRelay"));
    let digest = hex::encode(Sha256::digest(upload.body.as_bytes()));

    let created_deploy = netlify
        .find("POST", "/api/v1/sites/site_1/deploys")
        .expect("deploy creation");
    let body: Value = serde_json::from_str(&created_deploy.body).expect("json");
    assert_eq!(
        body["files"]["/netlify/edge-functions/relay.js"], digest,
        "the digest deploy names the exact uploaded bytes"
    );
    assert!(netlify.count("GET", "/api/v1/deploys/dep_1") >= 1);

    let upsert = pool.find("POST", "/api/egress").expect("upsert");
    let body: Value = serde_json::from_str(&upsert.body).expect("json");
    assert_eq!(body["kind"], "netlify");
    assert_eq!(body["deploy"]["provider"], "netlify");
}

// ------------------------------------------------------------------ behaviour

#[tokio::test]
async fn a_platform_that_cannot_be_deployed_fails_before_any_http_call() {
    let pool = PoolApi::new(reqwest::Client::new(), "http://127.0.0.1:1/api", None);
    let deployer = Deployer::new(reqwest::Client::new(), PlatformApis::default(), pool);
    for platform in [
        RelayPlatform::Deno,
        RelayPlatform::Vps,
        RelayPlatform::Custom,
    ] {
        let error = deployer
            .deploy(&spec(platform, "manual"))
            .await
            .expect_err("not deployable");
        assert!(matches!(error, DeployError::Config(_)), "{error:?}");
        assert!(error.to_string().contains("connect"), "{error}");
    }
}

#[tokio::test]
async fn health_is_retried_while_a_fresh_deployment_propagates() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let counting = {
        let attempts = Arc::clone(&attempts);
        spawn_mock(move |_base| {
            Arc::new(move |_method, uri, _headers, _body| {
                if !uri.contains("/health") {
                    return json_reply(404, json!({}));
                }
                let attempt = attempts.fetch_add(1, Ordering::SeqCst);
                if attempt < 2 {
                    return json_reply(503, json!({ "error": "starting" }));
                }
                json_reply(200, json!({ "ok": true, "egress": [{ "ip": EGRESS_IP }] }))
            })
        })
        .await
    };
    let pool = PoolApi::new(http(), "http://127.0.0.1:1/api", None);
    let deployer = Deployer::new(http(), PlatformApis::default(), pool).with_poll(PollPolicy {
        interval: Duration::from_millis(1),
        attempts: 2,
        health_attempts: 3,
    });
    let probe = deployer
        .probe_health(
            &format!("{}/edge/v1", counting.base),
            &Secret::new(RELAY_SECRET),
        )
        .await;
    assert!(probe.ok, "{probe:?}");
    assert_eq!(probe.egress_ip.as_deref(), Some(EGRESS_IP));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
}

// ------------------------------------------------------------------ pure helpers

#[test]
fn the_registration_body_is_the_pools_own_input_type() {
    let spec = spec(RelayPlatform::Cloudflare, "freellmapi-edge");
    let body = registration_body(
        &spec,
        "https://freellmapi-edge.hce.workers.dev/v1",
        &spec.project,
    );
    let input: MemberInput = serde_json::from_value(body)
        .expect("the pool's deny_unknown_fields parser accepts the body");
    assert_eq!(input.id.as_deref(), Some("worker-freellmapi-edge"));
    assert_eq!(input.kind, Some(EgressKind::Worker));
    assert_eq!(
        input.base_url.as_deref(),
        Some("https://freellmapi-edge.hce.workers.dev/v1")
    );
    assert_eq!(input.mode, Some(EgressMode::Passthrough));
    assert_eq!(
        input.trusted,
        Some(true),
        "a relay RRouter deployed is trusted, or keyed accounts can never use it"
    );
    assert_eq!(input.max_rps, Some(2.0));
    assert_eq!(input.max_rpd, Some(200));
    assert_eq!(
        input.platforms,
        Some(vec!["kilo".to_string(), "ovh".to_string()])
    );
    assert_eq!(input.secret.as_deref(), Some(RELAY_SECRET));
    let deploy = input.deploy.expect("deploy block");
    assert_eq!(deploy.provider, "cloudflare");
    assert_eq!(deploy.project.as_deref(), Some("freellmapi-edge"));
    assert_eq!(deploy.account_ref.as_deref(), Some("acct_123"));
    assert_eq!(deploy.source.as_deref(), Some("builtin:edge-worker"));

    let mut refresh = spec.clone();
    refresh.secret_is_new = false;
    let body = registration_body(&refresh, "https://x.workers.dev/v1", "freellmapi-edge");
    assert!(body.get("secret").is_none());
    let refreshed: MemberInput =
        serde_json::from_value(body).expect("a refresh body is a valid upsert");
    assert_eq!(
        refreshed.trusted,
        Some(true),
        "a refresh must not quietly un-trust a relay RRouter owns"
    );
}

#[test]
fn the_bundled_artifact_carries_the_shared_core_and_the_platform_adapter() {
    let cloudflare = relay_source(RelayPlatform::Cloudflare).expect("cloudflare");
    assert!(cloudflare.contains("function handleRelay"));
    assert!(cloudflare.contains("async fetch(request, env, ctx)"));
    let vercel = relay_source(RelayPlatform::Vercel).expect("vercel");
    assert!(vercel.contains("Readable.fromWeb"));
    let netlify = relay_source(RelayPlatform::Netlify).expect("netlify");
    assert!(netlify.contains("export const config"));
    assert!(relay_source(RelayPlatform::Custom).is_none());
}

#[test]
fn ids_and_slugs_are_stable_and_platform_safe() {
    assert_eq!(slugify("FreeLLM API Edge! "), "freellm-api-edge");
    assert_eq!(slugify("..."), "");
    assert_eq!(
        default_id(RelayPlatform::Cloudflare, "FreeLLM Edge"),
        "worker-freellm-edge"
    );
    assert_eq!(default_id(RelayPlatform::Netlify, "edge"), "netlify-edge");
    assert_eq!(
        health_url("https://x.workers.dev/v1"),
        "https://x.workers.dev/health"
    );
    assert_eq!(
        health_url("https://x.vercel.app/v1/"),
        "https://x.vercel.app/health"
    );
}

#[test]
fn the_chain_is_the_json_the_relay_parses() {
    let chain = chain_json(&[
        RelayUpstream {
            url: "https://a/v1".into(),
            key: None,
            name: Some("a".into()),
        },
        RelayUpstream {
            url: "https://b/v1".into(),
            key: Some(Secret::new("k")),
            name: None,
        },
    ]);
    let value: Value = serde_json::from_str(&chain).expect("json");
    assert_eq!(value[0]["url"], "https://a/v1");
    assert_eq!(value[0]["name"], "a");
    assert!(value[0].get("key").is_none(), "no key is invented");
    assert_eq!(value[1]["key"], "k");
}

#[test]
fn a_duplicate_egress_address_names_the_member_that_already_has_it() {
    let members = vec![
        ("cf-sin".to_string(), Some("198.51.100.1".to_string())),
        ("cf-hkg".to_string(), Some(EGRESS_IP.to_string())),
        ("unknown".to_string(), None),
    ];
    assert_eq!(
        duplicate_bucket(Some(EGRESS_IP), &members).as_deref(),
        Some("cf-hkg")
    );
    assert_eq!(duplicate_bucket(Some("192.0.2.9"), &members), None);
    assert_eq!(duplicate_bucket(None, &members), None);
}

#[test]
fn secret_references_resolve_without_ever_echoing_the_value() {
    let name = format!("RROUTER_DEPLOY_TEST_{}", uuid::Uuid::new_v4().simple());
    std::env::set_var(&name, format!("  {TOKEN}\n"));
    let resolved = resolve_secret_ref(&format!("env:{name}")).expect("env ref");
    assert_eq!(resolved.expose(), TOKEN);
    assert_eq!(format!("{resolved:?}"), "Secret(\"***\")");

    let path = std::env::temp_dir().join(format!("rrouter-egress-{}", uuid::Uuid::new_v4()));
    std::fs::write(&path, TOKEN).expect("temp secret");
    let from_file = resolve_secret_ref(&format!("file:{}", path.display())).expect("file ref");
    assert_eq!(from_file.expose(), TOKEN);
    let _ = std::fs::remove_file(&path);

    let missing = resolve_secret_ref("env:RROUTER_ABSENT_SECRET_FOR_TEST").expect_err("unset");
    assert!(missing
        .to_string()
        .contains("RROUTER_ABSENT_SECRET_FOR_TEST"));
    assert_no_secrets(&missing.to_string());
}
