use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use redis::aio::ConnectionManager;
use redis::{AsyncCommands, Script};
use rrouter_auth::{RefreshLockFuture, RefreshLockGuard, RefreshLockProvider};
use rrouter_core::{Error, Result};
use rrouter_router::{Breaker, BreakerEvent, BreakerSyncHook};
use rrouter_store::{SemanticCacheEntry, SemanticCacheScope};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::config::RedisFailurePolicy;
use crate::limits::{Cap, WindowSnapshot};

const WINDOW_MS: i64 = 60_000;
const LOCK_RELEASE_LUA: &str = r#"
if redis.call('GET', KEYS[1]) == ARGV[1] then
    return redis.call('DEL', KEYS[1])
end
return 0
"#;

const TRY_ADMIT_LUA: &str = r#"
local now_ms = tonumber(ARGV[1])
local window_ms = tonumber(ARGV[2])
local rpm_limit = tonumber(ARGV[3])
local tpm_limit = tonumber(ARGV[4])
local member = ARGV[5]
local cutoff = now_ms - window_ms

redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', cutoff)
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', cutoff)

if rpm_limit > 0 then
    local reqs = redis.call('ZCARD', KEYS[1])
    if reqs >= rpm_limit then
        return {1, reqs}
    end
end

if tpm_limit > 0 then
    local entries = redis.call('ZRANGE', KEYS[2], 0, -1)
    local used = 0
    for _, v in ipairs(entries) do
        local sep = string.find(v, ':', 1, true)
        if sep then
            local n = tonumber(string.sub(v, 1, sep - 1))
            if n then
                used = used + n
            end
        end
    end
    if used >= tpm_limit then
        return {2, used}
    end
end

redis.call('ZADD', KEYS[1], now_ms, member)
redis.call('PEXPIRE', KEYS[1], window_ms + 5000)
return {0, 0}
"#;

const SNAPSHOT_LUA: &str = r#"
local now_ms = tonumber(ARGV[1])
local window_ms = tonumber(ARGV[2])
local cutoff = now_ms - window_ms

redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', cutoff)
redis.call('ZREMRANGEBYSCORE', KEYS[2], '-inf', cutoff)

local reqs = redis.call('ZCARD', KEYS[1])
local entries = redis.call('ZRANGE', KEYS[2], 0, -1)
local tokens = 0
for _, v in ipairs(entries) do
    local sep = string.find(v, ':', 1, true)
    if sep then
        local n = tonumber(string.sub(v, 1, sep - 1))
        if n then
            tokens = tokens + n
        end
    end
end

local oldest = 0
local r_first = redis.call('ZRANGE', KEYS[1], 0, 0, 'WITHSCORES')
if #r_first >= 2 then
    oldest = tonumber(r_first[2]) or 0
end
local t_first = redis.call('ZRANGE', KEYS[2], 0, 0, 'WITHSCORES')
if #t_first >= 2 then
    local ts = tonumber(t_first[2]) or 0
    if ts > 0 and (oldest == 0 or ts < oldest) then
        oldest = ts
    end
end

return {reqs, tokens, oldest}
"#;

const CONCURRENCY_ACQUIRE_LUA: &str = r#"
local now_ms = tonumber(ARGV[1])
local ttl_ms = tonumber(ARGV[2])
local max_slots = tonumber(ARGV[3])
local token = ARGV[4]

redis.call('ZREMRANGEBYSCORE', KEYS[1], '-inf', now_ms)
local active = redis.call('ZCARD', KEYS[1])
if active >= max_slots then
    return 0
end
redis.call('ZADD', KEYS[1], now_ms + ttl_ms, token)
redis.call('PEXPIRE', KEYS[1], ttl_ms + 5000)
return 1
"#;

const LEADER_LEASE_LUA: &str = r#"
local cur = redis.call('GET', KEYS[1])
if not cur or cur == ARGV[1] then
    redis.call('SET', KEYS[1], ARGV[1], 'PX', tonumber(ARGV[2]))
    return 1
end
return 0
"#;

const RELEASE_LEASE_LUA: &str = r#"
if redis.call('GET', KEYS[1]) == ARGV[1] then
    return redis.call('DEL', KEYS[1])
end
return 0
"#;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct BreakerEnvelope {
    sender: String,
    event: BreakerEvent,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RedisSemanticRecord {
    prompt_hash: String,
    #[serde(default)]
    body_format: String,
    embedding: Vec<f32>,
    body: String,
    created_at: i64,
    expires_at: i64,
}

pub struct RedisLockGuard {
    manager: ConnectionManager,
    key: String,
    token: String,
}

impl Drop for RedisLockGuard {
    fn drop(&mut self) {
        let mut manager = self.manager.clone();
        let key = std::mem::take(&mut self.key);
        let token = std::mem::take(&mut self.token);
        if key.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let script = Script::new(LOCK_RELEASE_LUA);
                let _: std::result::Result<i32, _> =
                    script.key(key).arg(token).invoke_async(&mut manager).await;
            });
        }
    }
}

pub struct RedisSlotGuard {
    manager: ConnectionManager,
    key: String,
    token: String,
}

impl Drop for RedisSlotGuard {
    fn drop(&mut self) {
        let mut manager = self.manager.clone();
        let key = std::mem::take(&mut self.key);
        let token = std::mem::take(&mut self.token);
        if key.is_empty() {
            return;
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _: std::result::Result<i64, _> = manager.zrem(key, token).await;
            });
        }
    }
}

pub struct RedisCoord {
    client: redis::Client,
    manager: ConnectionManager,
    prefix: String,
    replica_id: String,
    failure_policy: RedisFailurePolicy,
    breaker_tx: mpsc::UnboundedSender<BreakerEvent>,
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn redis_unavailable(action: &str, err: impl std::fmt::Display) -> Error {
    Error::Upstream {
        provider: "redis".to_string(),
        status: 503,
        body: format!("redis unavailable during {action}: {err}"),
        payload: None,
    }
}

pub fn url_problem(url: &str) -> Option<String> {
    redis::Client::open(url)
        .err()
        .map(|_| url_problem_message(url))
}

fn url_problem_message(url: &str) -> String {
    if uses_tls_scheme(url) {
        return "RROUTER_REDIS_URL uses rediss://, but rrouter cannot connect to Redis over TLS; \
                use redis://host:6379/0 on a private network, or through a TLS tunnel such as \
                stunnel on this machine, because redis:// sends the password and data unencrypted"
            .to_string();
    }
    "RROUTER_REDIS_URL did not parse as a Redis URL; use the form redis://host:6379/0".to_string()
}

fn uses_tls_scheme(url: &str) -> bool {
    url.trim()
        .split_once("://")
        .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("rediss"))
}

impl RedisCoord {
    pub async fn connect(
        url: &str,
        prefix: String,
        replica_id: String,
        failure_policy: RedisFailurePolicy,
    ) -> std::result::Result<Arc<Self>, String> {
        let client = redis::Client::open(url).map_err(|_| url_problem_message(url))?;
        let manager = ConnectionManager::new(client.clone())
            .await
            .map_err(|e| format!("redis connect: {e}"))?;
        let (breaker_tx, mut breaker_rx) = mpsc::unbounded_channel::<BreakerEvent>();
        let coord = Arc::new(Self {
            client,
            manager,
            prefix,
            replica_id,
            failure_policy,
            breaker_tx,
        });
        let pub_coord = Arc::clone(&coord);
        tokio::spawn(async move {
            while let Some(event) = breaker_rx.recv().await {
                pub_coord.publish_breaker_event(&event).await;
            }
        });
        Ok(coord)
    }

    pub fn failure_policy(&self) -> RedisFailurePolicy {
        self.failure_policy
    }

    pub fn replica_id(&self) -> &str {
        &self.replica_id
    }

    fn key(&self, suffix: &str) -> String {
        format!("{}:{suffix}", self.prefix)
    }

    pub async fn ping(&self) -> std::result::Result<(), String> {
        let mut conn = self.manager.clone();
        let cmd = redis::cmd("PING");
        let fut = cmd.query_async::<String>(&mut conn);
        match tokio::time::timeout(Duration::from_secs(2), fut).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(e)) => Err(format!("redis ping failed: {e}")),
            Err(_) => Err("redis ping timed out".to_string()),
        }
    }

    pub async fn try_admit(
        &self,
        id: Uuid,
        rpm: u32,
        tpm: u32,
    ) -> Result<Option<std::result::Result<(), Cap>>> {
        let rpm_key = self.key(&format!("rpm:{id}"));
        let tpm_key = self.key(&format!("tpm:{id}"));
        let now_ms = now_unix_ms();
        let member = format!("{}:{}", self.replica_id, Uuid::new_v4());
        let mut conn = self.manager.clone();
        let script = Script::new(TRY_ADMIT_LUA);
        let res: std::result::Result<Vec<i64>, redis::RedisError> = script
            .key(&rpm_key)
            .key(&tpm_key)
            .arg(now_ms)
            .arg(WINDOW_MS)
            .arg(i64::from(rpm))
            .arg(i64::from(tpm))
            .arg(member)
            .invoke_async(&mut conn)
            .await;
        match res {
            Ok(vals) if vals.len() >= 2 => match vals[0] {
                0 => Ok(Some(Ok(()))),
                1 => Ok(Some(Err(Cap::Rpm { limit: rpm }))),
                2 => Ok(Some(Err(Cap::Tpm {
                    limit: tpm,
                    used: vals[1].max(0) as u64,
                }))),
                _ => Ok(Some(Ok(()))),
            },
            Ok(_) => Ok(Some(Ok(()))),
            Err(e) => match self.failure_policy {
                RedisFailurePolicy::FailOpen => {
                    tracing::warn!(error = %e, "redis rate-limit check failed; failing open to local counters");
                    Ok(None)
                }
                RedisFailurePolicy::FailClosed => Err(redis_unavailable("rate_limit", e)),
            },
        }
    }

    pub async fn record_tokens(&self, id: Uuid, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let tpm_key = self.key(&format!("tpm:{id}"));
        let now_ms = now_unix_ms();
        let cutoff = now_ms - WINDOW_MS;
        let member = format!("{tokens}:{}", Uuid::new_v4());
        let mut conn = self.manager.clone();
        let mut pipe = redis::pipe();
        pipe.cmd("ZREMRANGEBYSCORE")
            .arg(&tpm_key)
            .arg("-inf")
            .arg(cutoff)
            .ignore()
            .cmd("ZADD")
            .arg(&tpm_key)
            .arg(now_ms)
            .arg(member)
            .ignore()
            .cmd("PEXPIRE")
            .arg(&tpm_key)
            .arg(WINDOW_MS + 5_000)
            .ignore();
        if let Err(e) = pipe.query_async::<()>(&mut conn).await {
            tracing::warn!(error = %e, "redis token recording failed");
        }
    }

    pub async fn snapshot(&self, id: Uuid) -> Option<WindowSnapshot> {
        let rpm_key = self.key(&format!("rpm:{id}"));
        let tpm_key = self.key(&format!("tpm:{id}"));
        let now_ms = now_unix_ms();
        let mut conn = self.manager.clone();
        let script = Script::new(SNAPSHOT_LUA);
        let res: std::result::Result<Vec<i64>, redis::RedisError> = script
            .key(&rpm_key)
            .key(&tpm_key)
            .arg(now_ms)
            .arg(WINDOW_MS)
            .invoke_async(&mut conn)
            .await;
        match res {
            Ok(vals) if vals.len() >= 3 => {
                let oldest = vals[2];
                let reset_ms = if oldest > 0 {
                    (WINDOW_MS - (now_ms - oldest)).clamp(0, WINDOW_MS) as u64
                } else {
                    WINDOW_MS as u64
                };
                Some(WindowSnapshot {
                    requests_used: vals[0].max(0) as u64,
                    tokens_used: vals[1].max(0) as u64,
                    reset_in: Duration::from_millis(reset_ms),
                })
            }
            _ => None,
        }
    }

    pub async fn forget_key(&self, id: Uuid) {
        let rpm_key = self.key(&format!("rpm:{id}"));
        let tpm_key = self.key(&format!("tpm:{id}"));
        let mut conn = self.manager.clone();
        let _: std::result::Result<i64, _> = conn.del(&[rpm_key, tpm_key]).await;
    }

    pub async fn acquire_lock(
        &self,
        scope: &str,
        id: Uuid,
        ttl: Duration,
        wait_timeout: Duration,
    ) -> Result<Option<RedisLockGuard>> {
        let key = self.key(&format!("lock:{scope}:{id}"));
        let token = format!("{}:{}", self.replica_id, Uuid::new_v4());
        let ttl_ms = ttl.as_millis().max(100) as u64;
        let deadline = tokio::time::Instant::now() + wait_timeout;
        loop {
            let mut conn = self.manager.clone();
            let res: std::result::Result<Option<String>, redis::RedisError> = redis::cmd("SET")
                .arg(&key)
                .arg(&token)
                .arg("NX")
                .arg("PX")
                .arg(ttl_ms)
                .query_async(&mut conn)
                .await;
            match res {
                Ok(Some(_)) => {
                    return Ok(Some(RedisLockGuard {
                        manager: self.manager.clone(),
                        key,
                        token,
                    }));
                }
                Ok(None) => {
                    if tokio::time::Instant::now() >= deadline {
                        return match self.failure_policy {
                            RedisFailurePolicy::FailOpen => {
                                tracing::warn!(scope, %id, "redis distributed lock timed out; proceeding fail-open");
                                Ok(None)
                            }
                            RedisFailurePolicy::FailClosed => {
                                Err(redis_unavailable("distributed_lock_timeout", scope))
                            }
                        };
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                Err(e) => {
                    return match self.failure_policy {
                        RedisFailurePolicy::FailOpen => {
                            tracing::warn!(error = %e, scope, %id, "redis distributed lock failed; failing open");
                            Ok(None)
                        }
                        RedisFailurePolicy::FailClosed => {
                            Err(redis_unavailable("distributed_lock", e))
                        }
                    };
                }
            }
        }
    }

    pub async fn try_acquire_slot(
        &self,
        max_concurrency: usize,
        lease_ttl: Duration,
    ) -> Result<Option<Option<RedisSlotGuard>>> {
        if max_concurrency == 0 {
            return Ok(Some(None));
        }
        let key = self.key("concurrency:slots");
        let token = format!("{}:{}", self.replica_id, Uuid::new_v4());
        let now_ms = now_unix_ms();
        let ttl_ms = lease_ttl.as_millis().max(5_000) as i64;
        let mut conn = self.manager.clone();
        let script = Script::new(CONCURRENCY_ACQUIRE_LUA);
        let res: std::result::Result<i32, redis::RedisError> = script
            .key(&key)
            .arg(now_ms)
            .arg(ttl_ms)
            .arg(max_concurrency as i64)
            .arg(&token)
            .invoke_async(&mut conn)
            .await;
        match res {
            Ok(1) => Ok(Some(Some(RedisSlotGuard {
                manager: self.manager.clone(),
                key,
                token,
            }))),
            Ok(_) => Ok(None),
            Err(e) => match self.failure_policy {
                RedisFailurePolicy::FailOpen => {
                    tracing::warn!(error = %e, "redis concurrency check failed; failing open to local semaphore");
                    Ok(Some(None))
                }
                RedisFailurePolicy::FailClosed => Err(redis_unavailable("concurrency", e)),
            },
        }
    }

    pub async fn cache_get(&self, hash: &str) -> Result<Option<String>> {
        let key = self.key(&format!("cache:exact:{hash}"));
        let mut conn = self.manager.clone();
        match conn.get::<_, Option<String>>(&key).await {
            Ok(val) => Ok(val),
            Err(e) => match self.failure_policy {
                RedisFailurePolicy::FailOpen => {
                    tracing::warn!(error = %e, "redis exact cache read failed; treating as miss");
                    Ok(None)
                }
                RedisFailurePolicy::FailClosed => Err(redis_unavailable("cache_get", e)),
            },
        }
    }

    pub async fn cache_put(&self, hash: &str, body: &str, ttl_secs: u64) -> Result<()> {
        let key = self.key(&format!("cache:exact:{hash}"));
        let mut conn = self.manager.clone();
        let res: std::result::Result<(), redis::RedisError> =
            conn.set_ex(&key, body, ttl_secs.max(1)).await;
        match res {
            Ok(()) => Ok(()),
            Err(e) => match self.failure_policy {
                RedisFailurePolicy::FailOpen => {
                    tracing::warn!(error = %e, "redis exact cache write failed; continuing");
                    Ok(())
                }
                RedisFailurePolicy::FailClosed => Err(redis_unavailable("cache_put", e)),
            },
        }
    }

    fn semantic_scope_key(&self, scope: &SemanticCacheScope<'_>) -> String {
        self.key(&format!(
            "cache:sem:{}:{}:{}:{}:{}",
            scope.embedding_model,
            scope.provider,
            scope.model,
            scope.scope_key,
            scope.constraint_hash
        ))
    }

    pub async fn semantic_cache_has_live(&self, scope: &SemanticCacheScope<'_>) -> Result<bool> {
        let key = self.semantic_scope_key(scope);
        let mut conn = self.manager.clone();
        match conn.hlen::<_, usize>(&key).await {
            Ok(len) => Ok(len > 0),
            Err(e) => match self.failure_policy {
                RedisFailurePolicy::FailOpen => {
                    tracing::warn!(error = %e, "redis semantic cache live check failed; treating as empty");
                    Ok(false)
                }
                RedisFailurePolicy::FailClosed => {
                    Err(redis_unavailable("semantic_cache_has_live", e))
                }
            },
        }
    }

    pub async fn semantic_cache_scan(
        &self,
        scope: &SemanticCacheScope<'_>,
        now: i64,
        limit: usize,
    ) -> Result<Vec<(String, Vec<f32>, String)>> {
        let key = self.semantic_scope_key(scope);
        let mut conn = self.manager.clone();
        let raw: std::collections::HashMap<String, String> = match conn.hgetall(&key).await {
            Ok(map) => map,
            Err(e) => {
                return match self.failure_policy {
                    RedisFailurePolicy::FailOpen => {
                        tracing::warn!(error = %e, "redis semantic cache read failed; treating as miss");
                        Ok(Vec::new())
                    }
                    RedisFailurePolicy::FailClosed => {
                        Err(redis_unavailable("semantic_cache_scan", e))
                    }
                };
            }
        };
        let mut expired = Vec::new();
        let mut live = Vec::new();
        for (field, payload) in raw {
            match serde_json::from_str::<RedisSemanticRecord>(&payload) {
                Ok(rec)
                    if rec.expires_at > now
                        && rec.body_format == rrouter_store::SEMANTIC_BODY_FORMAT_CANONICAL =>
                {
                    live.push(rec)
                }
                _ => expired.push(field),
            }
        }
        if !expired.is_empty() {
            let mut cleanup = self.manager.clone();
            let cleanup_key = key.clone();
            tokio::spawn(async move {
                let _: std::result::Result<i64, _> = cleanup.hdel(&cleanup_key, &expired).await;
            });
        }
        live.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        live.truncate(limit);
        Ok(live
            .into_iter()
            .map(|r| (r.prompt_hash, r.embedding, r.body))
            .collect())
    }

    pub async fn semantic_cache_put(
        &self,
        entry: &SemanticCacheEntry,
        ttl_secs: u64,
        max_entries: usize,
    ) -> Result<()> {
        let scope = SemanticCacheScope {
            embedding_model: &entry.embedding_model,
            provider: &entry.provider,
            model: &entry.model,
            scope_key: &entry.scope_key,
            constraint_hash: &entry.constraint_hash,
        };
        let key = self.semantic_scope_key(&scope);
        let record = RedisSemanticRecord {
            prompt_hash: entry.prompt_hash.clone(),
            body_format: entry.body_format.clone(),
            embedding: crate::semantic::decode_embedding(&entry.embedding),
            body: entry.body.clone(),
            created_at: entry.created_at,
            expires_at: entry.expires_at,
        };
        let payload = serde_json::to_string(&record)?;
        let mut conn = self.manager.clone();
        let mut pipe = redis::pipe();
        pipe.cmd("HSET")
            .arg(&key)
            .arg(&entry.prompt_hash)
            .arg(&payload)
            .ignore()
            .cmd("EXPIRE")
            .arg(&key)
            .arg(ttl_secs.max(1) as i64)
            .ignore();
        if let Err(e) = pipe.query_async::<()>(&mut conn).await {
            return match self.failure_policy {
                RedisFailurePolicy::FailOpen => {
                    tracing::warn!(error = %e, "redis semantic cache write failed; continuing");
                    Ok(())
                }
                RedisFailurePolicy::FailClosed => Err(redis_unavailable("semantic_cache_put", e)),
            };
        }
        if max_entries > 0 {
            if let Ok(len) = conn.hlen::<_, usize>(&key).await {
                if len > max_entries {
                    if let Ok(all) = conn
                        .hgetall::<_, std::collections::HashMap<String, String>>(&key)
                        .await
                    {
                        let mut ordered: Vec<(i64, String)> = all
                            .into_iter()
                            .map(|(k, v)| {
                                let ts = serde_json::from_str::<RedisSemanticRecord>(&v)
                                    .map(|r| r.created_at)
                                    .unwrap_or(0);
                                (ts, k)
                            })
                            .collect();
                        ordered.sort_by_key(|(ts, _)| *ts);
                        let excess = ordered.len().saturating_sub(max_entries);
                        let to_drop: Vec<String> =
                            ordered.into_iter().take(excess).map(|(_, k)| k).collect();
                        if !to_drop.is_empty() {
                            let _: std::result::Result<i64, _> = conn.hdel(&key, &to_drop).await;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn try_acquire_or_renew_lease(&self, name: &str, ttl: Duration) -> bool {
        let key = self.key(&format!("leader:{name}"));
        let ttl_ms = ttl.as_millis().max(1_000) as i64;
        let mut conn = self.manager.clone();
        let script = Script::new(LEADER_LEASE_LUA);
        match script
            .key(&key)
            .arg(&self.replica_id)
            .arg(ttl_ms)
            .invoke_async::<i32>(&mut conn)
            .await
        {
            Ok(1) => true,
            Ok(_) => false,
            Err(e) => {
                tracing::warn!(error = %e, lease = name, "redis leader lease check failed");
                false
            }
        }
    }

    pub async fn release_lease(&self, name: &str) {
        let key = self.key(&format!("leader:{name}"));
        let mut conn = self.manager.clone();
        let script = Script::new(RELEASE_LEASE_LUA);
        if let Err(e) = script
            .key(&key)
            .arg(&self.replica_id)
            .invoke_async::<i32>(&mut conn)
            .await
        {
            tracing::warn!(error = %e, lease = name, "redis leader lease release failed");
        }
    }

    pub fn breaker_hook(self: &Arc<Self>) -> BreakerSyncHook {
        let tx = self.breaker_tx.clone();
        Arc::new(move |event| {
            let _ = tx.send(event);
        })
    }

    async fn publish_breaker_event(&self, event: &BreakerEvent) {
        let envelope = BreakerEnvelope {
            sender: self.replica_id.clone(),
            event: event.clone(),
        };
        let Ok(payload) = serde_json::to_string(&envelope) else {
            return;
        };
        let channel = self.key("breaker:events");
        let state_key = self.key("breaker:state");
        let mut conn = self.manager.clone();
        let _: std::result::Result<i64, _> = conn.publish(&channel, &payload).await;
        match event {
            BreakerEvent::ConnOpen { conn: id, .. } => {
                let field = format!("conn:{id}");
                if let Ok(raw) = serde_json::to_string(event) {
                    let _: std::result::Result<i64, _> = conn.hset(&state_key, field, raw).await;
                    let _: std::result::Result<bool, _> = conn.expire(&state_key, 3_600).await;
                }
            }
            BreakerEvent::ConnClosed { conn: id } => {
                let field = format!("conn:{id}");
                let _: std::result::Result<i64, _> = conn.hdel(&state_key, field).await;
            }
            BreakerEvent::ModelCooldown {
                conn: id, model, ..
            } => {
                let field = format!("model:{id}:{model}");
                if let Ok(raw) = serde_json::to_string(event) {
                    let _: std::result::Result<i64, _> = conn.hset(&state_key, field, raw).await;
                    let _: std::result::Result<bool, _> = conn.expire(&state_key, 3_600).await;
                }
            }
            BreakerEvent::ModelCleared { conn: id, model } => {
                let field = format!("model:{id}:{model}");
                let _: std::result::Result<i64, _> = conn.hdel(&state_key, field).await;
            }
            BreakerEvent::HealthSample { .. } => {}
        }
    }

    pub fn spawn_breaker_sync(self: &Arc<Self>, breaker: Arc<Breaker>) {
        let coord = Arc::clone(self);
        tokio::spawn(async move {
            coord.hydrate_breaker(&breaker).await;
            let channel = coord.key("breaker:events");
            loop {
                match coord.client.get_async_pubsub().await {
                    Ok(mut pubsub) => {
                        if let Err(e) = pubsub.subscribe(&channel).await {
                            tracing::warn!(error = %e, "redis breaker subscribe failed; retrying");
                            tokio::time::sleep(Duration::from_secs(1)).await;
                            continue;
                        }
                        let mut stream = pubsub.on_message();
                        while let Some(msg) = stream.next().await {
                            if let Ok(payload) = msg.get_payload::<String>() {
                                if let Ok(env) = serde_json::from_str::<BreakerEnvelope>(&payload) {
                                    if env.sender != coord.replica_id {
                                        breaker.apply_remote_event(env.event);
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "redis breaker pubsub connect failed; retrying");
                    }
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        });
    }

    async fn hydrate_breaker(&self, breaker: &Breaker) {
        let state_key = self.key("breaker:state");
        let mut conn = self.manager.clone();
        let Ok(entries) = conn
            .hgetall::<_, std::collections::HashMap<String, String>>(&state_key)
            .await
        else {
            return;
        };
        for raw in entries.values() {
            if let Ok(event) = serde_json::from_str::<BreakerEvent>(raw) {
                breaker.apply_remote_event(event);
            }
        }
    }
}

impl RefreshLockProvider for RedisCoord {
    fn lock(&self, id: Uuid) -> RefreshLockFuture<'_> {
        Box::pin(async move {
            let guard = self
                .acquire_lock(
                    "oauth",
                    id,
                    Duration::from_secs(30),
                    Duration::from_secs(15),
                )
                .await?;
            let boxed: RefreshLockGuard = Box::new(guard);
            Ok(boxed)
        })
    }
}
