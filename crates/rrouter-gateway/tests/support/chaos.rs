use std::io::Write as _;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Clone)]
pub enum Step {
    Send(Vec<u8>),
    Pause(Duration),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum End {
    Complete,
    Truncate,
    Reset,
    Hold,
}

#[derive(Clone)]
pub struct Stream {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub steps: Vec<Step>,
    pub end: End,
}

#[derive(Clone)]
pub enum Fault {
    Reply(Reply),
    Stream(Stream),
    Hang,
    Delay(Duration, Box<Fault>),
}

fn header(name: &str, value: &str) -> (String, String) {
    (name.to_string(), value.to_string())
}

fn frame(event: Option<&str>, data: &Value) -> Vec<u8> {
    let mut out = String::new();
    if let Some(event) = event {
        out.push_str(&format!("event: {event}\n"));
    }
    out.push_str(&format!("data: {data}\n\n"));
    out.into_bytes()
}

impl Fault {
    pub fn reply(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Fault {
        Fault::Reply(Reply {
            status,
            headers: vec![header("content-type", content_type)],
            body: body.into(),
        })
    }

    pub fn json(status: u16, body: Value) -> Fault {
        Fault::reply(status, "application/json", body.to_string())
    }

    pub fn status(status: u16) -> Fault {
        Fault::json(status, json!({"error": {"message": "scripted failure"}}))
    }

    pub fn html_ok() -> Fault {
        Fault::reply(
            200,
            "text/html",
            "<html><body><h1>Just a moment...</h1></body></html>",
        )
    }

    pub fn wrong_content_type(content_type: &str, body: &str) -> Fault {
        Fault::reply(200, content_type, body)
    }

    pub fn retry_after(status: u16, value: &str) -> Fault {
        let Fault::Reply(mut reply) = Fault::status(status) else {
            unreachable!("status builds a reply")
        };
        reply.headers.push(header("retry-after", value));
        Fault::Reply(reply)
    }

    pub fn retry_after_secs(status: u16, secs: u64) -> Fault {
        Fault::retry_after(status, &secs.to_string())
    }

    pub fn retry_after_date(status: u16, from_now: Duration) -> Fault {
        let at = jiff::Timestamp::now() + from_now;
        Fault::retry_after(status, &http_date(at))
    }

    pub fn huge_body(bytes: usize) -> Fault {
        let mut body = Vec::with_capacity(bytes + 16);
        body.extend_from_slice(br#"{"pad":""#);
        body.resize(bytes.saturating_sub(2).max(body.len()), b'x');
        body.extend_from_slice(br#""}"#);
        Fault::reply(200, "application/json", body)
    }

    pub fn huge_error_body(status: u16, bytes: usize) -> Fault {
        let Fault::Reply(mut reply) = Fault::huge_body(bytes) else {
            unreachable!("huge_body builds a reply")
        };
        reply.status = status;
        Fault::Reply(reply)
    }

    pub fn gzip_bomb(inflated: usize) -> Fault {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        let chunk = vec![b'x'; 1 << 20];
        encoder.write_all(br#"{"pad":""#).expect("gzip head");
        let mut left = inflated;
        while left > 0 {
            let n = left.min(chunk.len());
            encoder.write_all(&chunk[..n]).expect("gzip body");
            left -= n;
        }
        encoder.write_all(br#""}"#).expect("gzip tail");
        let body = encoder.finish().expect("gzip finish");
        Fault::Reply(Reply {
            status: 200,
            headers: vec![
                header("content-type", "application/json"),
                header("content-encoding", "gzip"),
            ],
            body,
        })
    }

    pub fn stream(frames: Vec<Vec<u8>>, end: End) -> Fault {
        Fault::Stream(Stream {
            status: 200,
            headers: vec![header("content-type", "text/event-stream")],
            steps: frames.into_iter().map(Step::Send).collect(),
            end,
        })
    }

    pub fn sse(frames: Vec<Vec<u8>>) -> Fault {
        Fault::stream(frames, End::Complete)
    }

    pub fn truncated(frames: Vec<Vec<u8>>) -> Fault {
        Fault::stream(frames, End::Truncate)
    }

    pub fn reset_after(frames: Vec<Vec<u8>>) -> Fault {
        Fault::stream(frames, End::Reset)
    }

    pub fn stall_after(frames: Vec<Vec<u8>>) -> Fault {
        Fault::stream(frames, End::Hold)
    }

    pub fn stall_before_headers() -> Fault {
        Fault::Hang
    }

    pub fn delayed(delay: Duration, fault: Fault) -> Fault {
        Fault::Delay(delay, Box::new(fault))
    }

    pub fn paced(mut self, pause: Duration) -> Fault {
        if let Fault::Stream(stream) = &mut self {
            stream.steps = stream
                .steps
                .drain(..)
                .flat_map(|step| [step, Step::Pause(pause)])
                .collect();
        }
        self
    }

    pub fn huge_frame(bytes: usize, end: End) -> Fault {
        let mut steps = vec![Step::Send(b"data: ".to_vec())];
        let mut left = bytes;
        while left > 0 {
            let n = left.min(1 << 20);
            steps.push(Step::Send(vec![b'x'; n]));
            left -= n;
        }
        Fault::Stream(Stream {
            status: 200,
            headers: vec![header("content-type", "text/event-stream")],
            steps,
            end,
        })
    }
}

pub mod frames {
    use super::{frame, json, Value};

    pub fn openai_chunk(text: &str) -> Vec<u8> {
        frame(
            None,
            &json!({"id":"c1","object":"chat.completion.chunk","model":"mock-model",
                "choices":[{"index":0,"delta":{"content":text},"finish_reason":null}]}),
        )
    }

    pub fn openai_finish() -> Vec<u8> {
        frame(
            None,
            &json!({"id":"c1","object":"chat.completion.chunk","model":"mock-model",
                "choices":[{"index":0,"delta":{},"finish_reason":"stop"}],
                "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}}),
        )
    }

    pub fn openai_done() -> Vec<u8> {
        b"data: [DONE]\n\n".to_vec()
    }

    pub fn openai_error() -> Vec<u8> {
        frame(
            None,
            &json!({"error":{"message":"The server had an error","type":"server_error","code":"server_error"}}),
        )
    }

    pub fn openai_complete(text: &str) -> Vec<Vec<u8>> {
        vec![openai_chunk(text), openai_finish(), openai_done()]
    }

    pub fn anthropic_start() -> Vec<u8> {
        frame(
            Some("message_start"),
            &json!({"type":"message_start","message":{"id":"msg_1","type":"message","role":"assistant",
                "model":"claude-sonnet-4-5","content":[],"stop_reason":null,
                "usage":{"input_tokens":3,"output_tokens":0}}}),
        )
    }

    pub fn anthropic_text_start() -> Vec<u8> {
        frame(
            Some("content_block_start"),
            &json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        )
    }

    pub fn anthropic_delta(text: &str) -> Vec<u8> {
        frame(
            Some("content_block_delta"),
            &json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":text}}),
        )
    }

    pub fn anthropic_tail() -> Vec<Vec<u8>> {
        vec![
            frame(
                Some("content_block_stop"),
                &json!({"type":"content_block_stop","index":0}),
            ),
            frame(
                Some("message_delta"),
                &json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":2}}),
            ),
            frame(Some("message_stop"), &json!({"type":"message_stop"})),
        ]
    }

    pub fn anthropic_overloaded() -> Vec<u8> {
        frame(
            Some("error"),
            &json!({"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}),
        )
    }

    pub fn anthropic_complete(text: &str) -> Vec<Vec<u8>> {
        let mut out = vec![
            anthropic_start(),
            anthropic_text_start(),
            anthropic_delta(text),
        ];
        out.extend(anthropic_tail());
        out
    }

    pub fn responses_created() -> Vec<u8> {
        frame(
            Some("response.created"),
            &json!({"type":"response.created","response":{"id":"resp_1","object":"response","status":"in_progress","model":"mock-model","output":[]}}),
        )
    }

    pub fn responses_delta(text: &str) -> Vec<u8> {
        frame(
            Some("response.output_text.delta"),
            &json!({"type":"response.output_text.delta","item_id":"msg_1","output_index":0,"content_index":0,"delta":text}),
        )
    }

    pub fn responses_completed() -> Vec<u8> {
        frame(
            Some("response.completed"),
            &json!({"type":"response.completed","response":{"id":"resp_1","object":"response","status":"completed","model":"mock-model",
                "output":[],"usage":{"input_tokens":3,"output_tokens":2,"total_tokens":5}}}),
        )
    }

    pub fn responses_failed() -> Vec<u8> {
        let data: Value = json!({"type":"response.failed","response":{"id":"resp_1","object":"response","status":"failed","model":"mock-model",
            "output":[],"error":{"code":"server_error","message":"The model failed to generate a response"}}});
        frame(Some("response.failed"), &data)
    }

    pub fn responses_complete(text: &str) -> Vec<Vec<u8>> {
        vec![
            responses_created(),
            responses_delta(text),
            responses_completed(),
        ]
    }
}

fn http_date(at: jiff::Timestamp) -> String {
    at.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string()
}

#[derive(Clone, Debug)]
pub struct Seen {
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

type Script = dyn Fn(usize) -> Fault + Send + Sync;

struct Inner {
    addr: SocketAddr,
    script: Box<Script>,
    hits: AtomicUsize,
    open: AtomicUsize,
    peak: AtomicUsize,
    cancelled: AtomicUsize,
    seen: Mutex<Vec<Seen>>,
}

#[derive(Clone)]
pub struct Chaos {
    inner: Arc<Inner>,
}

struct OpenGuard(Arc<Inner>);

impl Drop for OpenGuard {
    fn drop(&mut self) {
        self.0.open.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Chaos {
    pub async fn start(script: Vec<Fault>) -> Chaos {
        let script = Mutex::new(std::collections::VecDeque::from(script));
        Chaos::start_with(move |_| {
            script
                .lock()
                .expect("script")
                .pop_front()
                .unwrap_or_else(|| Fault::status(500))
        })
        .await
    }

    pub async fn repeating(fault: Fault) -> Chaos {
        Chaos::start_with(move |_| fault.clone()).await
    }

    pub async fn start_with(script: impl Fn(usize) -> Fault + Send + Sync + 'static) -> Chaos {
        Chaos::bind("127.0.0.1:0", script).await
    }

    pub async fn bind(
        addr: &str,
        script: impl Fn(usize) -> Fault + Send + Sync + 'static,
    ) -> Chaos {
        let listener = TcpListener::bind(addr).await.expect("bind chaos mock");
        let chaos = Chaos {
            inner: Arc::new(Inner {
                addr: listener.local_addr().expect("addr"),
                script: Box::new(script),
                hits: AtomicUsize::new(0),
                open: AtomicUsize::new(0),
                peak: AtomicUsize::new(0),
                cancelled: AtomicUsize::new(0),
                seen: Mutex::new(Vec::new()),
            }),
        };
        let accept = chaos.clone();
        tokio::spawn(async move {
            loop {
                let Ok((socket, _)) = listener.accept().await else {
                    return;
                };
                let conn = accept.clone();
                tokio::spawn(async move { conn.serve(socket).await });
            }
        });
        chaos
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.inner.addr)
    }

    pub fn hits(&self) -> usize {
        self.inner.hits.load(Ordering::SeqCst)
    }

    pub fn open(&self) -> usize {
        self.inner.open.load(Ordering::SeqCst)
    }

    pub fn peak_open(&self) -> usize {
        self.inner.peak.load(Ordering::SeqCst)
    }

    pub fn cancelled(&self) -> usize {
        self.inner.cancelled.load(Ordering::SeqCst)
    }

    pub fn requests(&self) -> Vec<Seen> {
        self.inner.seen.lock().expect("seen").clone()
    }

    pub async fn wait_until(&self, what: &str, mut ready: impl FnMut(&Chaos) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !ready(self) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    async fn serve(self, socket: TcpStream) {
        let now = self.inner.open.fetch_add(1, Ordering::SeqCst) + 1;
        self.inner.peak.fetch_max(now, Ordering::SeqCst);
        let _guard = OpenGuard(Arc::clone(&self.inner));
        let (mut read, write) = socket.into_split();
        let Some(seen) = read_request(&mut read).await else {
            return;
        };
        let index = self.inner.hits.fetch_add(1, Ordering::SeqCst);
        self.inner.seen.lock().expect("seen").push(seen);
        let fault = (self.inner.script)(index);
        self.perform(fault, read, write).await;
    }

    async fn perform(&self, fault: Fault, mut read: OwnedReadHalf, mut write: OwnedWriteHalf) {
        let mut fault = fault;
        loop {
            match fault {
                Fault::Delay(delay, next) => {
                    if !self.sleep(delay, &mut read).await {
                        return;
                    }
                    fault = *next;
                }
                Fault::Hang => {
                    self.hold(&mut read).await;
                    return;
                }
                Fault::Reply(reply) => {
                    if write.write_all(&render_reply(&reply)).await.is_err() {
                        self.inner.cancelled.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    let _ = write.shutdown().await;
                    return;
                }
                Fault::Stream(stream) => {
                    self.run_stream(stream, read, write).await;
                    return;
                }
            }
        }
    }

    async fn sleep(&self, delay: Duration, read: &mut OwnedReadHalf) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(delay) => true,
            _ = peer_closed(read) => {
                self.inner.cancelled.fetch_add(1, Ordering::SeqCst);
                false
            }
        }
    }

    async fn hold(&self, read: &mut OwnedReadHalf) {
        peer_closed(read).await;
        self.inner.cancelled.fetch_add(1, Ordering::SeqCst);
    }

    #[allow(deprecated)]
    async fn run_stream(&self, stream: Stream, mut read: OwnedReadHalf, mut write: OwnedWriteHalf) {
        let mut head = format!("HTTP/1.1 {} Scripted\r\n", stream.status);
        for (name, value) in &stream.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("transfer-encoding: chunked\r\nconnection: close\r\n\r\n");
        if write.write_all(head.as_bytes()).await.is_err() {
            self.inner.cancelled.fetch_add(1, Ordering::SeqCst);
            return;
        }
        for step in stream.steps {
            match step {
                Step::Send(bytes) => {
                    let mut chunk = format!("{:x}\r\n", bytes.len()).into_bytes();
                    chunk.extend_from_slice(&bytes);
                    chunk.extend_from_slice(b"\r\n");
                    if write.write_all(&chunk).await.is_err() || write.flush().await.is_err() {
                        self.inner.cancelled.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                }
                Step::Pause(delay) => {
                    if !self.sleep(delay, &mut read).await {
                        return;
                    }
                }
            }
        }
        match stream.end {
            End::Complete => {
                let _ = write.write_all(b"0\r\n\r\n").await;
                let _ = write.shutdown().await;
            }
            End::Truncate => {
                let _ = write.shutdown().await;
            }
            End::Reset => {
                if let Ok(socket) = read.reunite(write) {
                    let _ = socket.set_linger(Some(Duration::ZERO));
                    drop(socket);
                }
            }
            End::Hold => self.hold(&mut read).await,
        }
    }
}

async fn peer_closed(read: &mut OwnedReadHalf) {
    let mut sink = [0u8; 256];
    loop {
        match read.read(&mut sink).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

async fn read_request(read: &mut OwnedReadHalf) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        let n = read.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let mut lines = head.split("\r\n");
    let path = lines
        .next()?
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_string();
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    let length = headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        let n = read.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(length);
    Some(Seen {
        path,
        headers,
        body,
    })
}

fn render_reply(reply: &Reply) -> Vec<u8> {
    let mut out = format!("HTTP/1.1 {} Scripted\r\n", reply.status);
    for (name, value) in &reply.headers {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        reply.body.len()
    ));
    let mut bytes = out.into_bytes();
    bytes.extend_from_slice(&reply.body);
    bytes
}
