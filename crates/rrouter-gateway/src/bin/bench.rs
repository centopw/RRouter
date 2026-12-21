use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::sync::Mutex;

const ENDPOINT: &str = "/v1/chat/completions";
const CHAT_FRAMES: usize = 5;

struct Args {
    command: String,
    flags: BTreeMap<String, String>,
    positionals: Vec<String>,
}

impl Args {
    fn parse() -> Self {
        let mut raw = std::env::args().skip(1);
        let command = raw.next().unwrap_or_default();
        let mut flags = BTreeMap::new();
        let mut positionals = Vec::new();
        let mut pending: Option<String> = None;
        for arg in raw {
            if let Some(key) = pending.take() {
                flags.insert(key, arg);
                continue;
            }
            if let Some(key) = arg.strip_prefix("--") {
                let (key, value) = match key.split_once('=') {
                    Some((key, value)) => (key.to_owned(), Some(value.to_owned())),
                    None => (key.to_owned(), None),
                };
                match value {
                    Some(value) => {
                        flags.insert(key, value);
                    }
                    None => pending = Some(key),
                }
                continue;
            }
            positionals.push(arg);
        }
        if let Some(key) = pending {
            flags.insert(key, "1".to_owned());
        }
        Self {
            command,
            flags,
            positionals,
        }
    }

    fn has(&self, key: &str) -> bool {
        self.flags.contains_key(key)
    }

    fn string(&self, key: &str) -> Option<String> {
        self.flags.get(key).cloned()
    }

    fn operand(&self, index: usize, flag: &str) -> Option<String> {
        self.string(flag)
            .or_else(|| self.positionals.get(index).cloned())
    }

    fn value(&self, key: &str) -> Option<String> {
        self.flags.get(key).cloned()
    }

    fn required(&self, key: &str) -> String {
        match self.value(key) {
            Some(value) => value,
            None => {
                eprintln!("bench: --{key} is required");
                std::process::exit(2);
            }
        }
    }

    fn number<T: std::str::FromStr>(&self, key: &str, default: T) -> T {
        match self.value(key) {
            Some(value) => match value.parse() {
                Ok(parsed) => parsed,
                Err(_) => {
                    eprintln!("bench: --{key} expects a number, got {value}");
                    std::process::exit(2);
                }
            },
            None => default,
        }
    }
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let result = match args.command.as_str() {
        "mock" => mock(args).await,
        "run" => run(args).await,
        "compare" => compare(args),
        other => {
            eprintln!("bench: unknown subcommand {other:?}; expected mock, run or compare");
            std::process::exit(2);
        }
    };
    if let Err(message) = result {
        eprintln!("bench: {message}");
        std::process::exit(1);
    }
}

#[derive(Clone)]
struct MockState {
    latency: Duration,
    reply: Bytes,
    frames: Vec<Bytes>,
}

async fn mock(args: Args) -> Result<(), String> {
    let port: u16 = args.number("port", 20129);
    let latency: u64 = args.number("latency-ms", 0);
    let chunks: usize = args.number("chunks", CHAT_FRAMES);
    let model = args.string("model").unwrap_or_else(|| "gpt-4.1".to_owned());
    let state = Arc::new(MockState {
        latency: Duration::from_millis(latency),
        reply: chat_reply(&model),
        frames: stream_frames(&model, chunks),
    });
    let app = Router::new().fallback(mock_handler).with_state(state);
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .map_err(|error| format!("bind {addr}: {error}"))?;
    println!("bench mock listening on http://{addr}{ENDPOINT} latency={latency}ms chunks={chunks}");
    axum::serve(listener, app)
        .await
        .map_err(|error| format!("mock server: {error}"))
}

async fn mock_handler(State(state): State<Arc<MockState>>, body: Bytes) -> Response {
    if !state.latency.is_zero() {
        tokio::time::sleep(state.latency).await;
    }
    let stream = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|value| value.get("stream").and_then(Value::as_bool))
        .unwrap_or(true);
    let mut headers = HeaderMap::new();
    if stream {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream"),
        );
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        let frames = state.frames.clone();
        let body = Body::from_stream(futures_util::stream::iter(
            frames.into_iter().map(Ok::<Bytes, std::io::Error>),
        ));
        return (StatusCode::OK, headers, body).into_response();
    }
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    (StatusCode::OK, headers, Body::from(state.reply.clone())).into_response()
}

fn chat_reply(model: &str) -> Bytes {
    let content = "y".repeat(1900);
    let value = json!({
        "id": "chatcmpl-bench",
        "object": "chat.completion",
        "created": 1,
        "model": model,
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": content},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 8, "completion_tokens": 16, "total_tokens": 24}
    });
    Bytes::from(serde_json::to_vec(&value).unwrap_or_default())
}

fn stream_frames(model: &str, chunks: usize) -> Vec<Bytes> {
    let mut frames = Vec::with_capacity(chunks + 1);
    for index in 0..chunks.max(1) {
        let last = index + 1 == chunks.max(1);
        let value = json!({
            "id": "chatcmpl-bench",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": if index == 0 {
                    json!({"role": "assistant", "content": "tok"})
                } else {
                    json!({"content": "tok"})
                },
                "finish_reason": if last { json!("stop") } else { Value::Null }
            }]
        });
        let mut line = Vec::with_capacity(64);
        line.extend_from_slice(b"data: ");
        line.extend_from_slice(&serde_json::to_vec(&value).unwrap_or_default());
        line.extend_from_slice(b"\n\n");
        frames.push(Bytes::from(line));
    }
    frames.push(Bytes::from_static(b"data: [DONE]\n\n"));
    frames
}

fn endpoint(url: &str) -> Result<reqwest::Url, String> {
    let mut parsed = reqwest::Url::parse(url).map_err(|error| format!("--url {url}: {error}"))?;
    if parsed.path().is_empty() || parsed.path() == "/" {
        parsed.set_path(ENDPOINT);
    }
    Ok(parsed)
}

struct Observed {
    first_us: u64,
    total_us: u64,
}

enum Outcome {
    Ok(Observed),
    Err(&'static str),
}

fn percentile(sorted: &[u64], percent: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((percent / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

fn rss_kb(pid: u32) -> Option<u64> {
    if let Ok(text) = std::fs::read_to_string(format!("/proc/{pid}/status")) {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                if let Some(kb) = rest
                    .split_whitespace()
                    .next()
                    .and_then(|value| value.parse().ok())
                {
                    return Some(kb);
                }
            }
        }
    }
    let output = Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .ok()
        .filter(|kb: &u64| *kb > 0)
}

async fn run(args: Args) -> Result<(), String> {
    let url = endpoint(&args.required("url"))?;
    let profile = args.string("profile").unwrap_or_else(|| "chat".to_owned());
    if profile != "chat" && profile != "stream" {
        return Err(format!("--profile must be chat or stream, got {profile}"));
    }
    let stream = profile == "stream";
    let concurrency: usize = args.number("concurrency", 32).max(1);
    let requests: usize = args.number("requests", 1000).max(1);
    let api_key = args.string("api-key");
    let pid: Option<u32> = args.value("pid").and_then(|value| value.parse().ok());
    let model = args.string("model").unwrap_or_else(|| "gpt-4.1".to_owned());

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .pool_max_idle_per_host(concurrency.max(8))
        .no_gzip()
        .build()
        .map_err(|error| format!("client: {error}"))?;

    let payload = serde_json::to_vec(&json!({
        "model": model,
        "stream": stream,
        "messages": [{"role": "user", "content": "z".repeat(430)}]
    }))
    .map_err(|error| format!("payload: {error}"))?;

    let rss_samples: Arc<Mutex<Vec<u64>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    if let Some(pid) = pid {
        if let Some(kb) = rss_kb(pid) {
            rss_samples.lock().await.push(kb);
        }
        let samples = rss_samples.clone();
        let stop = stop.clone();
        tokio::spawn(async move {
            while !stop.load(Ordering::Relaxed) {
                if let Some(kb) = rss_kb(pid) {
                    samples.lock().await.push(kb);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            if let Some(kb) = rss_kb(pid) {
                samples.lock().await.push(kb);
            }
        });
    }

    let started = Instant::now();
    let mut tasks = Vec::with_capacity(concurrency);
    let per_worker = requests / concurrency;
    let extra = requests % concurrency;
    for worker in 0..concurrency {
        let count = per_worker + usize::from(worker < extra);
        let client = client.clone();
        let url = url.clone();
        let payload = payload.clone();
        let api_key = api_key.clone();
        tasks.push(tokio::spawn(async move {
            let mut outcomes = Vec::with_capacity(count);
            for _ in 0..count {
                outcomes
                    .push(one(&client, url.clone(), &payload, api_key.as_deref(), stream).await);
            }
            outcomes
        }));
    }

    let mut outcomes = Vec::with_capacity(requests);
    for task in tasks {
        match task.await {
            Ok(worker) => outcomes.extend(worker),
            Err(error) => return Err(format!("worker panicked: {error}")),
        }
    }
    let elapsed = started.elapsed();
    stop.store(true, Ordering::Relaxed);

    let mut latencies = Vec::with_capacity(outcomes.len());
    let mut firsts = Vec::with_capacity(outcomes.len());
    let mut errors: BTreeMap<&'static str, u64> = BTreeMap::new();
    for outcome in &outcomes {
        match outcome {
            Outcome::Ok(observed) => {
                latencies.push(observed.total_us);
                if stream {
                    firsts.push(observed.first_us);
                }
            }
            Outcome::Err(class) => *errors.entry(class).or_default() += 1,
        }
    }
    latencies.sort_unstable();
    firsts.sort_unstable();
    let samples = rss_samples.lock().await.clone();
    let error_total: u64 = errors.values().sum();

    let document = json!({
        "version": 1,
        "profile": profile,
        "endpoint": url.as_str(),
        "concurrency": concurrency,
        "requests": requests,
        "ok": latencies.len(),
        "duration_ms": elapsed.as_millis() as u64,
        "throughput_rps": round2(latencies.len() as f64 / elapsed.as_secs_f64().max(1e-9)),
        "latency_us": summary(&latencies),
        "ttfb_us": if stream { json!(summary(&firsts)) } else { Value::Null },
        "errors": {"total": error_total, "classes": errors},
        "rss_kb": {
            "samples": samples.len(),
            "start": samples.first().copied(),
            "end": samples.last().copied(),
            "max": samples.iter().copied().max(),
            "min": samples.iter().copied().min()
        }
    });

    if args.has("json") {
        println!(
            "{}",
            serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?
        );
        return Ok(());
    }
    let latency = &document["latency_us"];
    println!(
        "profile={profile} concurrency={concurrency} requests={requests} ok={} errors={error_total} \
         duration={:.2}s throughput={}/s",
        latencies.len(),
        elapsed.as_secs_f64(),
        document["throughput_rps"]
    );
    println!(
        "latency us: p50={} p90={} p99={} p99.9={} max={}",
        latency["p50"], latency["p90"], latency["p99"], latency["p999"], latency["max"]
    );
    if stream {
        let ttfb = &document["ttfb_us"];
        println!(
            "ttfb us:    p50={} p90={} p99={} p99.9={} max={}",
            ttfb["p50"], ttfb["p90"], ttfb["p99"], ttfb["p999"], ttfb["max"]
        );
    }
    if !errors.is_empty() {
        println!("errors: {errors:?}");
    }
    if !samples.is_empty() {
        println!(
            "rss kb: start={} max={} end={}",
            document["rss_kb"]["start"], document["rss_kb"]["max"], document["rss_kb"]["end"]
        );
    }
    Ok(())
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn summary(sorted: &[u64]) -> Value {
    json!({
        "p50": percentile(sorted, 50.0),
        "p90": percentile(sorted, 90.0),
        "p99": percentile(sorted, 99.0),
        "p999": percentile(sorted, 99.9),
        "max": sorted.last().copied().unwrap_or(0),
        "min": sorted.first().copied().unwrap_or(0),
        "mean": round2(if sorted.is_empty() {
            0.0
        } else {
            sorted.iter().sum::<u64>() as f64 / sorted.len() as f64
        })
    })
}

async fn one(
    client: &reqwest::Client,
    url: reqwest::Url,
    payload: &[u8],
    api_key: Option<&str>,
    stream: bool,
) -> Outcome {
    let started = Instant::now();
    let mut request = client
        .post(url)
        .header(header::CONTENT_TYPE, "application/json")
        .body(payload.to_vec());
    if let Some(key) = api_key {
        request = request.bearer_auth(key);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => return Outcome::Err(request_error(&error)),
    };
    if !response.status().is_success() {
        let class = if response.status().is_client_error() {
            "http_4xx"
        } else {
            "http_5xx"
        };
        return Outcome::Err(class);
    }
    if !stream {
        return match response.bytes().await {
            Ok(body) if !body.is_empty() => Outcome::Ok(Observed {
                first_us: 0,
                total_us: micros(started.elapsed()),
            }),
            Ok(_) => Outcome::Err("empty_body"),
            Err(error) => Outcome::Err(request_error(&error)),
        };
    }
    let mut body = response.bytes_stream();
    let mut first_us = 0;
    let mut seen = 0usize;
    loop {
        match body.next().await {
            Some(Ok(chunk)) => {
                if seen == 0 && !chunk.is_empty() {
                    first_us = micros(started.elapsed());
                }
                seen += chunk.len();
            }
            Some(Err(error)) => return Outcome::Err(request_error(&error)),
            None => break,
        }
    }
    if seen == 0 {
        return Outcome::Err("empty_body");
    }
    Outcome::Ok(Observed {
        first_us,
        total_us: micros(started.elapsed()),
    })
}

fn request_error(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "timeout"
    } else if error.is_connect() {
        "connect"
    } else if error.is_decode() {
        "decode"
    } else if error.is_body() {
        "body"
    } else {
        "transport"
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

fn load(path: &str) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    serde_json::from_str(&text).map_err(|error| format!("{path}: {error}"))
}

fn compare(args: Args) -> Result<(), String> {
    let direct_path = args.operand(0, "base");
    let gateway_path = args.operand(1, "gateway");
    let (direct_path, gateway_path) = match (direct_path, gateway_path) {
        (Some(direct), Some(gateway)) => (direct, gateway),
        _ => {
            return Err(
                "compare expects two JSON files: bench compare direct.json gateway.json".to_owned(),
            )
        }
    };
    let base = load(&direct_path)?;
    let other = load(&gateway_path)?;

    let mut rows: Vec<(String, f64, f64)> = Vec::new();
    for (section, label, key) in [
        ("latency_us", "latency p50", "p50"),
        ("latency_us", "latency p90", "p90"),
        ("latency_us", "latency p99", "p99"),
        ("latency_us", "latency p99.9", "p999"),
        ("latency_us", "latency max", "max"),
        ("ttfb_us", "ttfb p50", "p50"),
        ("ttfb_us", "ttfb p99", "p99"),
    ] {
        if let Some((a, b)) = metric_pair(&base, &other, section, key) {
            rows.push((label.to_owned(), a as f64, b as f64));
        }
    }
    rows.push((
        "throughput/s".to_owned(),
        number(&base, "throughput_rps"),
        number(&other, "throughput_rps"),
    ));
    rows.push((
        "errors".to_owned(),
        number(&base, "errors.total"),
        number(&other, "errors.total"),
    ));
    rows.push((
        "rss kb max".to_owned(),
        number(&base, "rss_kb.max"),
        number(&other, "rss_kb.max"),
    ));

    if args.has("json") {
        let added: BTreeMap<&str, f64> = rows
            .iter()
            .map(|(label, a, b)| (label.as_str(), round2(b - a)))
            .collect();
        let document = json!({
            "direct": direct_path,
            "gateway": gateway_path,
            "profile": other["profile"],
            "concurrency": other["concurrency"],
            "direct_profile": base["profile"],
            "added": added,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&document).map_err(|error| error.to_string())?
        );
        return Ok(());
    }

    println!(
        "{:<16} {:>14} {:>14} {:>14}",
        "metric", "direct", "gateway", "added"
    );
    for (label, a, b) in &rows {
        println!("{label:<16} {a:>14.2} {b:>14.2} {:>+14.2}", round2(b - a));
    }
    let double = other["concurrency"].as_u64().unwrap_or(0) as f64;
    if double > 0.0 && double >= 4.0 * base["concurrency"].as_u64().unwrap_or(1) as f64 {
        let base_p99 = number(&base, "latency_us.p99");
        let other_p99 = number(&other, "latency_us.p99");
        if base_p99 > 0.0 {
            println!(
                "scaling: p99 ratio {:.2}x at c={} vs c={} (target <= 4x)",
                other_p99 / base_p99,
                other["concurrency"],
                base["concurrency"]
            );
        }
    }
    let errors = number(&other, "errors.total");
    if errors > 0.0 {
        return Err(format!("{errors} errors in {gateway_path}"));
    }
    Ok(())
}

fn metric_pair(base: &Value, other: &Value, section: &str, key: &str) -> Option<(u64, u64)> {
    let a = base.get(section)?.get(key)?.as_u64()?;
    let b = other.get(section)?.get(key)?.as_u64()?;
    Some((a, b))
}

fn number(value: &Value, path: &str) -> f64 {
    let mut node = value;
    for part in path.split('.') {
        node = match node.get(part) {
            Some(node) => node,
            None => return 0.0,
        };
    }
    node.as_f64().unwrap_or(0.0)
}
