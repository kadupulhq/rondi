//! One client connection: reading request lines, `BATCH` mode, the
//! `-P` filter and writing replies (RC-1 to RC-18, RC-120 to RC-130).

use super::commands::Command;
use super::protocol::{self, LINE_MAX};
use super::service::{Answer, Shared};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::watch;

/// Collected batch errors beyond this end the connection.
// Rondi policy (RC-122): bounds the memory one batch can hold.
const BATCH_ERRORS_MAX: usize = 16 * 1024 * 1024;

/// Bytes of a `FETCH` reply formatted before each write.
const FETCH_CHUNK: usize = 64 * 1024;

/// Reads the next request line into `line`, without its LF. Returns false
/// at the end of input, where an incomplete line gets no reply (RC-13).
async fn next_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    line: &mut Vec<u8>,
) -> std::io::Result<bool> {
    line.clear();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(false);
        }
        let (taken, complete) = match available.iter().position(|&byte| byte == b'\n') {
            Some(at) => (at, true),
            None => (available.len(), false),
        };
        // Compatibility: a line of 8192 bytes or more before its LF closes
        // the connection without a reply (RC-15). Provenance: black-box
        // compatibility test.
        if line.len() + taken > LINE_MAX {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidData));
        }
        line.extend_from_slice(&available[..taken]);
        reader.consume(taken + usize::from(complete));
        if complete {
            return Ok(true);
        }
    }
}

/// The batch in progress on a connection.
#[derive(Default)]
struct Batch {
    lines: usize,
    errors: Vec<u8>,
    count: usize,
}

impl Batch {
    /// Records an error for the current line. Returns false once the
    /// errors exceed their bound.
    fn record(&mut self, text: &[u8]) -> bool {
        // Compatibility: each error is `<line> <message>`; the lines of a
        // multi-line message follow as they are and each counts (RC-122).
        // Provenance: black-box compatibility test.
        self.errors
            .extend_from_slice(format!("{} ", self.lines).as_bytes());
        self.errors.extend_from_slice(text);
        self.errors.push(b'\n');
        self.count += 1 + text.iter().filter(|&&byte| byte == b'\n').count();
        self.errors.len() <= BATCH_ERRORS_MAX
    }

    fn summary(self) -> Vec<u8> {
        let mut reply = format!("{} errors\n", self.count).into_bytes();
        reply.extend_from_slice(&self.errors);
        reply
    }
}

/// What the connection does after a line.
enum Next {
    Continue,
    Close,
}

fn failure(text: &[u8]) -> Vec<u8> {
    let mut reply = b"-1 ".to_vec();
    reply.extend_from_slice(text);
    reply.push(b'\n');
    reply
}

fn cant_use(word: &[u8]) -> Vec<u8> {
    let mut text = b"Can't use '".to_vec();
    text.extend_from_slice(word);
    text.extend_from_slice(b"' here.");
    text
}

fn unknown(word: &[u8]) -> Vec<u8> {
    let mut text = b"Unknown command: ".to_vec();
    text.extend_from_slice(word);
    text
}

/// Serves one connection until it closes, or until `shutdown` turns true
/// while the client is idle.
pub(crate) async fn serve<S>(
    stream: S,
    shared: Arc<Shared>,
    permissions: Option<Arc<[String]>>,
    mut shutdown: watch::Receiver<bool>,
) where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (reader, mut writer) = tokio::io::split(stream);
    let mut reader = BufReader::new(reader);
    let mut line = Vec::new();
    let mut batch: Option<Batch> = None;
    loop {
        let read = tokio::select! {
            biased;
            read = next_line(&mut reader, &mut line) => read,
            _ = shutdown.wait_for(|stop| *stop) => return,
        };
        if !matches!(read, Ok(true)) {
            return;
        }
        let next = handle(
            &shared,
            permissions.as_deref(),
            &mut batch,
            &line,
            &mut writer,
        )
        .await;
        if matches!(next, Ok(Next::Close) | Err(_)) {
            let _ = writer.shutdown().await;
            return;
        }
    }
}

async fn handle<W: AsyncWrite + Unpin>(
    shared: &Arc<Shared>,
    permissions: Option<&[String]>,
    batch: &mut Option<Batch>,
    line: &[u8],
    writer: &mut W,
) -> std::io::Result<Next> {
    let line = protocol::strip_carriage_return(line);
    let request = protocol::split(line);
    // Compatibility: a command word that runs into an escaped line end
    // closes the connection without a reply (RC-12a). Provenance:
    // black-box compatibility test.
    let Some(word) = request.field(0) else {
        return Ok(Next::Close);
    };
    let word = word.to_vec();
    if let Some(open) = batch.as_mut() {
        open.lines += 1;
    }
    // Compatibility: an unknown word is reported before the -P check, a
    // denied command before the check of where it may be used (RC-121,
    // RC-130). Provenance: black-box compatibility test.
    let command = match Command::find(&word) {
        None => return fail(batch, &unknown(&word), writer).await,
        Some(command) if !command.permitted(permissions) => {
            return fail(batch, b"Permission denied.", writer).await;
        }
        Some(command) => command,
    };
    match (command, batch.is_some()) {
        (Command::Quit, _) => return Ok(Next::Close),
        (Command::Dot, true) => {
            let summary = batch.take().unwrap_or_default().summary();
            writer.write_all(&summary).await?;
            return Ok(Next::Continue);
        }
        (Command::Batch, false) => {
            *batch = Some(Batch::default());
            writer
                .write_all(b"0 Go ahead.  End with dot '.' on its own line.\n")
                .await?;
            return Ok(Next::Continue);
        }
        (Command::Wrote | Command::Dot, _) => return fail(batch, &cant_use(&word), writer).await,
        (other, true) if !other.runs_in_batch() => {
            return fail(batch, &cant_use(&word), writer).await;
        }
        _ => {}
    }
    // Rondi policy (RC-80): a CREATE that reads sources or a template
    // waits for a slot here, without holding a blocking thread, and keeps
    // it until its file is written.
    let slot = if command == Command::Create
        && super::create::reads_inputs(request.fields.get(2..).unwrap_or_default())
    {
        let slots = Arc::clone(&shared.create_inputs);
        Some(slots.acquire_owned().await.map_err(std::io::Error::other)?)
    } else {
        None
    };
    // Rondi policy (RC-95): a DUMP holds a copy of the file and a blocking
    // thread until its reply is sent, so only a few run at once. A waiting
    // one holds its connection even if the client has left, so only a
    // limited number wait.
    let _dumping = if command == Command::Dump {
        let Ok(place) = Arc::clone(&shared.dump_queue).try_acquire_owned() else {
            return fail(batch, b"Too many DUMP requests are waiting.", writer).await;
        };
        let slots = Arc::clone(&shared.dumps);
        let slot = slots.acquire_owned().await.map_err(std::io::Error::other)?;
        Some((slot, place))
    } else {
        None
    };
    let worker = Arc::clone(shared);
    let owned = line.to_vec();
    let answer = tokio::task::spawn_blocking(move || {
        let answer = worker.execute(command, &owned);
        drop(slot);
        answer
    })
    .await
    .map_err(std::io::Error::other)?;
    match answer {
        Answer::Done(reply) => {
            if batch.is_none() {
                writer.write_all(&reply).await?;
            }
            Ok(Next::Continue)
        }
        Answer::Failed(text) => fail(batch, &text, writer).await,
        Answer::FailedThenClose(text) => {
            // Compatibility: inside a batch the connection closes without
            // the summary (RC-112). Provenance: black-box compatibility
            // test.
            if batch.is_none() {
                writer.write_all(&failure(&text)).await?;
            }
            Ok(Next::Close)
        }
        Answer::Dump(dump) => {
            stream_dump(dump, writer, &shared.dumps, DUMP_STALL).await?;
            Ok(Next::Close)
        }
        Answer::Fetch(reply) => {
            for chunk in reply.chunks(FETCH_CHUNK) {
                writer.write_all(&chunk).await?;
            }
            Ok(Next::Continue)
        }
    }
}

/// How long a client may take over one chunk of a `DUMP` while every slot is
/// taken.
const DUMP_STALL: Duration = Duration::from_secs(60);

/// Streams a validated [`rondi::RrdDump`] to `writer` in [`FETCH_CHUNK`]
/// blocks over a bounded channel so peak memory per `DUMP` connection stays
/// constant regardless of archive row count.
async fn stream_dump<W: AsyncWrite + Unpin>(
    mut dump: Box<rondi::RrdDump>,
    writer: &mut W,
    slots: &tokio::sync::Semaphore,
    stall: Duration,
) -> std::io::Result<()> {
    struct ChunkWriter {
        tx: tokio::sync::mpsc::Sender<Vec<u8>>,
        buffer: Vec<u8>,
    }

    impl std::io::Write for ChunkWriter {
        fn write(&mut self, mut bytes: &[u8]) -> std::io::Result<usize> {
            let total = bytes.len();
            while !bytes.is_empty() {
                let space = FETCH_CHUNK - self.buffer.len();
                let take = space.min(bytes.len());
                self.buffer.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                if self.buffer.len() == FETCH_CHUNK {
                    self.flush()?;
                }
            }
            Ok(total)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            if self.buffer.is_empty() {
                return Ok(());
            }
            let chunk = std::mem::replace(&mut self.buffer, Vec::with_capacity(FETCH_CHUNK));
            self.tx
                .blocking_send(chunk)
                .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(4);
    let producer = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        let mut sink = ChunkWriter {
            tx,
            buffer: Vec::with_capacity(FETCH_CHUNK),
        };
        let written = dump.write_to(rondi::RrdDumpHeader::Dtd, &mut sink);
        let flushed = sink.flush();
        written.map_err(std::io::Error::other).and(flushed)
    });
    while let Some(chunk) = rx.recv().await {
        // Rondi policy (RC-95): a client that takes too long over a chunk
        // loses its slot, but only while all of them are taken.
        let mut sent = std::pin::pin!(writer.write_all(&chunk));
        loop {
            match tokio::time::timeout(stall, &mut sent).await {
                Ok(result) => break result?,
                Err(_) if slots.available_permits() == 0 => {
                    tracing::warn!("rrdcached_dump_stalled");
                    return Err(std::io::ErrorKind::TimedOut.into());
                }
                Err(_) => {}
            }
        }
    }
    producer.await.map_err(std::io::Error::other)??;
    Ok(())
}

/// Sends an error, or records it in the batch.
async fn fail<W: AsyncWrite + Unpin>(
    batch: &mut Option<Batch>,
    text: &[u8],
    writer: &mut W,
) -> std::io::Result<Next> {
    match batch {
        Some(open) => Ok(if open.record(text) {
            Next::Continue
        } else {
            Next::Close
        }),
        None => {
            writer.write_all(&failure(text)).await?;
            Ok(Next::Continue)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lines_are_bounded_and_need_their_line_feed() {
        let input = [b"PING\nPI".as_slice(), &[b'x'; LINE_MAX], b"\n"].concat();
        let mut reader = BufReader::with_capacity(16, input.as_slice());
        let mut line = Vec::new();
        assert!(next_line(&mut reader, &mut line).await.unwrap());
        assert_eq!(line, b"PING");
        assert!(next_line(&mut reader, &mut line).await.is_err());
        let mut reader = BufReader::new(&b"PING"[..]);
        assert!(!next_line(&mut reader, &mut line).await.unwrap());
        let exact = [&[b'x'; LINE_MAX][..], b"\n"].concat();
        let mut reader = BufReader::with_capacity(7, exact.as_slice());
        assert!(next_line(&mut reader, &mut line).await.unwrap());
        assert_eq!(line.len(), LINE_MAX);
    }

    // Rondi policy (RC-80): a CREATE with -r or -t waits while every slot
    // is taken and runs once one is free; one without them does not wait.
    #[tokio::test]
    async fn creates_with_inputs_wait_for_a_slot() {
        use super::super::files::Names;
        use super::super::service::Settings;
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let definitions = [
            "DS:x:GAUGE:600:U:U".to_owned(),
            "RRA:AVERAGE:0.5:1:10".to_owned(),
        ];
        rondi::create_rrd_at(
            &std::fs::File::open(&base).unwrap(),
            std::ffi::OsStr::new("a.rrd"),
            1_000_000_000,
            300,
            &definitions,
            false,
        )
        .unwrap();
        let shared = Arc::new(Shared::new(
            Names::new(Some(&base), true).unwrap(),
            Settings {
                no_overwrite: false,
                recursive_create: false,
                write_interval: 3600,
                write_jitter: 0,
                flush_at_shutdown: false,
                max_pending_bytes: 1 << 20,
            },
            None,
        ));
        let request = |line: String| {
            let shared = Arc::clone(&shared);
            tokio::spawn(async move {
                let mut reply = Vec::new();
                handle(&shared, None, &mut None, line.as_bytes(), &mut reply)
                    .await
                    .unwrap();
                reply
            })
        };
        let words = definitions.join(" ");
        let taken = Arc::clone(&shared.create_inputs)
            .acquire_many_owned(super::super::create::INPUT_SLOTS as u32)
            .await
            .unwrap();
        let plain = request(format!("CREATE p.rrd -b 1000000000 {words}"));
        assert_eq!(plain.await.unwrap(), b"0 RRD created OK\n");
        let mut waiting = request(format!("CREATE n.rrd -r a.rrd {words}"));
        let blocked =
            tokio::time::timeout(std::time::Duration::from_millis(200), &mut waiting).await;
        assert!(blocked.is_err(), "CREATE -r ran without a slot");
        assert!(!base.join("n.rrd").exists());
        drop(taken);
        assert_eq!(waiting.await.unwrap(), b"0 RRD created OK\n");
        let template = request("CREATE m.rrd -t a.rrd".to_owned());
        assert_eq!(template.await.unwrap(), b"0 RRD created OK\n");
        // A failed request gives its slot back too.
        let failed = request(format!("CREATE f.rrd -r missing.rrd {words}"));
        assert_eq!(
            failed.await.unwrap(),
            b"-1 RRD Error: Cannot open source RRD missing.rrd\n"
        );
        assert_eq!(
            shared.create_inputs.available_permits(),
            super::super::create::INPUT_SLOTS
        );

        // DUMP waits for a slot too, and is refused when too many wait.
        let slots = Arc::clone(&shared.dumps)
            .acquire_many_owned(super::super::DUMP_SLOTS as u32)
            .await
            .unwrap();
        let mut waiting = request("DUMP a.rrd".to_owned());
        let blocked = tokio::time::timeout(Duration::from_millis(200), &mut waiting).await;
        assert!(blocked.is_err(), "DUMP ran without a slot");
        let places = super::super::DUMP_PLACES as u32 - 1;
        let places = Arc::clone(&shared.dump_queue)
            .try_acquire_many_owned(places)
            .unwrap();
        assert_eq!(
            request("DUMP a.rrd".to_owned()).await.unwrap(),
            b"-1 Too many DUMP requests are waiting.\n"
        );
        drop((slots, places));
        assert!(waiting.await.unwrap().ends_with(b"</rrd>\n"));
        assert_eq!(
            shared.dump_queue.available_permits(),
            super::super::DUMP_PLACES
        );
    }

    #[test]
    fn batch_errors_count_every_line() {
        let mut batch = Batch {
            lines: 1,
            ..Batch::default()
        };
        assert!(batch.record(b"No permission to recursively create: x\nDid you pass -R?"));
        batch.lines = 2;
        assert!(batch.record(b"Unknown command: NOPE"));
        assert_eq!(
            batch.summary(),
            b"3 errors\n1 No permission to recursively create: x\nDid you pass -R?\n2 Unknown command: NOPE\n"
        );
    }

    #[tokio::test]
    async fn stream_dump_handles_multi_chunk_output_and_early_client_disconnect() {
        use std::pin::Pin;
        use std::task::{Context, Poll};

        struct TruncatedSink {
            limit: usize,
            written: usize,
        }

        impl AsyncWrite for TruncatedSink {
            fn poll_write(
                mut self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                buf: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                if self.written >= self.limit {
                    return Poll::Ready(Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)));
                }
                let take = buf.len().min(self.limit - self.written);
                self.written += take;
                Poll::Ready(Ok(take))
            }

            fn poll_flush(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }

            fn poll_shutdown(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("big.rrd");
        rondi::create_rrd_file(
            &path,
            1_000_000_000,
            60,
            &[
                "DS:a:GAUGE:120:U:U".to_owned(),
                "DS:b:GAUGE:120:U:U".to_owned(),
            ],
            &["RRA:AVERAGE:0.5:1:2500".to_owned()],
            false,
        )
        .unwrap();

        let expected = rondi::dump_rrd_file(&path).unwrap();
        assert!(expected.len() > FETCH_CHUNK * 2);

        let dump = rondi::RrdDump::open_path(&path).unwrap();
        let mut full = Vec::new();
        let slots = tokio::sync::Semaphore::new(1);
        stream_dump(Box::new(dump), &mut full, &slots, DUMP_STALL)
            .await
            .unwrap();
        assert_eq!(full, expected.as_bytes());

        // Disconnecting after one chunk returns BrokenPipe cleanly without deadlock.
        let dump = rondi::RrdDump::open_path(&path).unwrap();
        let mut truncated = TruncatedSink {
            limit: FETCH_CHUNK,
            written: 0,
        };
        let err = stream_dump(Box::new(dump), &mut truncated, &slots, DUMP_STALL)
            .await
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);

        // A client that stops reading is dropped only once no slot is free.
        let dump = rondi::RrdDump::open_path(&path).unwrap();
        let (_unread, mut stalled) = tokio::io::duplex(16);
        let stall = Duration::from_millis(20);
        let mut sending = std::pin::pin!(stream_dump(Box::new(dump), &mut stalled, &slots, stall));
        tokio::time::timeout(stall * 10, &mut sending)
            .await
            .expect_err("a slot is free");
        let _taken = slots.acquire().await.unwrap();
        let err = sending.await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
    }
}
