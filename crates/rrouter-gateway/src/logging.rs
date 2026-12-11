use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tracing_subscriber::fmt::MakeWriter;

pub const DEFAULT_QUEUE: usize = 8192;

const DRAIN_TIMEOUT: Duration = Duration::from_millis(25);

struct Channel {
    tx: SyncSender<Vec<u8>>,
    dropped: AtomicU64,
}

#[derive(Clone)]
pub struct NonBlockingWriter {
    channel: Arc<Channel>,
}

pub struct WriterGuard {
    channel: Arc<Channel>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

pub fn writer<W: Write + Send + 'static>(
    sink: W,
    queue: usize,
) -> (NonBlockingWriter, WriterGuard) {
    let (tx, rx) = sync_channel(queue.max(1));
    let channel = Arc::new(Channel {
        tx,
        dropped: AtomicU64::new(0),
    });
    let stop = Arc::new(AtomicBool::new(false));
    let thread_channel = Arc::clone(&channel);
    let thread_stop = Arc::clone(&stop);
    let handle = thread::Builder::new()
        .name("rrouter-log".to_string())
        .spawn(move || drain(sink, rx, thread_channel, thread_stop))
        .expect("spawn the log writer thread");
    (
        NonBlockingWriter {
            channel: Arc::clone(&channel),
        },
        WriterGuard {
            channel,
            stop,
            handle: Some(handle),
        },
    )
}

fn drain<W: Write>(
    mut sink: W,
    rx: Receiver<Vec<u8>>,
    channel: Arc<Channel>,
    stop: Arc<AtomicBool>,
) {
    loop {
        match rx.recv_timeout(DRAIN_TIMEOUT) {
            Ok(line) => {
                let mut broken = sink.write_all(&line).is_err();
                while let Ok(next) = rx.try_recv() {
                    broken |= sink.write_all(&next).is_err();
                }
                if broken {
                    channel.dropped.fetch_add(1, Ordering::Relaxed);
                }
                let _ = sink.flush();
            }
            Err(RecvTimeoutError::Timeout) => {
                if stop.load(Ordering::Acquire) {
                    while let Ok(next) = rx.try_recv() {
                        let _ = sink.write_all(&next);
                    }
                    break;
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    let _ = sink.flush();
}

impl NonBlockingWriter {
    pub fn dropped(&self) -> u64 {
        self.channel.dropped.load(Ordering::Relaxed)
    }
}

impl WriterGuard {
    pub fn flush(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }

    pub fn dropped(&self) -> u64 {
        self.channel.dropped.load(Ordering::Relaxed)
    }
}

impl Drop for WriterGuard {
    fn drop(&mut self) {
        self.flush();
    }
}

impl<'a> MakeWriter<'a> for NonBlockingWriter {
    type Writer = LineBuffer;

    fn make_writer(&'a self) -> LineBuffer {
        LineBuffer {
            channel: Arc::clone(&self.channel),
            buffer: Vec::with_capacity(256),
        }
    }
}

pub struct LineBuffer {
    channel: Arc<Channel>,
    buffer: Vec<u8>,
}

impl Write for LineBuffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.buffer.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for LineBuffer {
    fn drop(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        let line = std::mem::take(&mut self.buffer);
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) =
            self.channel.tx.try_send(line)
        {
            self.channel.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[derive(Clone, Default)]
    struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn text(sink: &Sink) -> String {
        String::from_utf8_lossy(&sink.0.lock().unwrap_or_else(|p| p.into_inner())).to_string()
    }

    #[test]
    fn every_line_reaches_the_sink_before_shutdown_returns() {
        let sink = Sink::default();
        let (writer, mut guard) = writer(sink.clone(), 256);
        for index in 0..100 {
            writer
                .make_writer()
                .write_all(format!("line {index}\n").as_bytes())
                .expect("write");
        }
        guard.flush();
        let output = text(&sink);
        assert_eq!(output.lines().count(), 100, "{output}");
        assert!(output.starts_with("line 0\n"));
        assert!(output.ends_with("line 99\n"));
        assert_eq!(guard.dropped(), 0);
    }

    #[test]
    fn a_full_queue_drops_lines_instead_of_blocking_the_caller() {
        struct Slow {
            release: Arc<AtomicBool>,
        }

        impl Write for Slow {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                while !self.release.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(1));
                }
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let release = Arc::new(AtomicBool::new(false));
        let (writer, mut guard) = writer(
            Slow {
                release: Arc::clone(&release),
            },
            2,
        );
        let started = Instant::now();
        for index in 0..1_000 {
            writer
                .make_writer()
                .write_all(format!("line {index}\n").as_bytes())
                .expect("write");
        }
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "a stalled sink must not stall the caller: {elapsed:?}"
        );
        assert!(writer.dropped() > 0, "the queue overflowed somewhere");
        release.store(true, Ordering::Release);
        guard.flush();
    }
}
