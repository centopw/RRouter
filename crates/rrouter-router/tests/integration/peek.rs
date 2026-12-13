use std::time::Duration;

use bytes::Bytes;
use rrouter_router::{peek_first_frame, ByteStream};

#[tokio::test]
async fn the_probe_sees_each_chunk_once() {
    let chunks: [&'static str; 3] = [
        "event: a\ndata: {\"x\":",
        "1}\n\nevent: b\n",
        "data: {}\n\n",
    ];
    let stream: ByteStream = Box::pin(futures_util::stream::iter(
        chunks.map(|c| Ok(Bytes::from_static(c.as_bytes()))),
    ));
    let mut seen = Vec::new();
    let peeked = peek_first_frame(stream, 1024, Duration::ZERO, |chunk| {
        seen.extend_from_slice(chunk);
        Ok(seen.ends_with(b"data: {}\n\n"))
    })
    .await
    .expect("commits on the last chunk");
    assert!(peeked.committed);
    assert_eq!(seen, chunks.concat().as_bytes());
}
