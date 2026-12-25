//! LiteParse's one extraction slot, shared by every service instance in the
//! process, observed through the public API with the real engine.
//!
//! Two things make occupancy observable without guessing at timing. A named
//! pipe shows when a source is opened and holds the read until the test
//! writes to it. PDFium admits one user per process, so holding it stalls a
//! parse. Because the slot is process-wide, every test here first takes
//! [`TURN`], and ends by waiting for an extraction of its own, so nothing it
//! abandoned still holds the slot when the next test starts.
#![cfg(all(feature = "liteparse", unix))]

use std::fs::File;
use std::future::poll_fn;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use laravel::testing::prelude::*;
use papermux_laravel::{
    Driver, Extraction, Input, InputFormat, PaperMux, PaperMuxConfig, PaperMuxError,
    PaperMuxServiceProvider, RegistersDrivers,
};
use rustix::fs::{Mode, OFlags, open};
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

const LEDGER: &[u8] = include_bytes!("fixtures/tide-ledger.pdf");

/// How long to wait before declaring a hang.
const WATCHDOG: Duration = Duration::from_secs(30);

/// Held by the one test that may use LiteParse.
static TURN: Mutex<()> = Mutex::const_new(());

/// A custom driver that returns its input.
struct Echo;

impl Driver for Echo {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        Ok(String::from_utf8_lossy(input.bytes()).into_owned())
    }
}

/// One application's service and how its requests select LiteParse.
struct Instance {
    _app: Application,
    service: PaperMux,
    scoped: bool,
}

impl Instance {
    /// Boots an application on PaperMux's own defaults, whatever the
    /// environment says, apart from what `configure` changes.
    async fn boot(driver: &'static str, configure: fn(&mut PaperMuxConfig)) -> Self {
        let app = Application::configure()
            .for_testing(env!("CARGO_MANIFEST_DIR"))
            .with_providers(|providers| {
                providers.add(PaperMuxServiceProvider);
            })
            .with_services(|app| {
                app.papermux_drivers().add("echo", Echo);
            })
            .with_config(move |config, _| {
                let config = config.section_mut::<PaperMuxConfig>();
                *config = PaperMuxConfig::default();
                config.driver = driver.to_owned();
                configure(config);
            })
            .create();
        app.boot().await.expect("boots");
        let service = PaperMux::clone(&*app.resolve::<PaperMux>().await);
        Self {
            _app: app,
            service,
            scoped: driver != "liteparse",
        }
    }

    /// LiteParse is the default driver.
    async fn default(configure: fn(&mut PaperMuxConfig)) -> Self {
        Self::boot("liteparse", configure).await
    }

    /// LiteParse is selected by each extraction, over a custom default.
    async fn scoped(configure: fn(&mut PaperMuxConfig)) -> Self {
        Self::boot("echo", configure).await
    }

    fn select(&self, extraction: Extraction) -> Extraction {
        if self.scoped {
            extraction.driver("liteparse")
        } else {
            extraction
        }
    }

    fn file(&self, path: &Path) -> Extraction {
        self.select(self.service.file(path))
    }

    fn ledger(&self) -> Extraction {
        self.select(self.service.bytes(LEDGER, InputFormat::Pdf))
    }

    /// Asserts that a request is rejected at once, for either operation and
    /// without reading its source, which would fail with `SourceMissing`.
    async fn assert_overloaded(&self) {
        for operation in OPERATIONS {
            let missing = self.file(Path::new("/absent/never-read.pdf"));
            let result = immediate(operation.run(missing)).await;
            assert!(
                matches!(result, Err(PaperMuxError::Overloaded)),
                "{operation:?}: {result:?}"
            );
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Operation {
    Markdown,
    Document,
}
use Operation::{Document, Markdown};

const OPERATIONS: [Operation; 2] = [Markdown, Document];

impl Operation {
    /// Extracts the ledger and checks that this operation's result is whole.
    async fn run(self, extraction: Extraction) -> Result<(), PaperMuxError> {
        let text = match self {
            Markdown => extraction.markdown().await?,
            Document => serde_json::to_string(&extraction.document().await?).expect("serializes"),
        };
        for expected in ["Saltmarsh lookout", "2.1 m"] {
            assert!(text.contains(expected), "{text}");
        }
        Ok(())
    }
}

type Outcome = Result<(), PaperMuxError>;
type Pending = Pin<Box<dyn Future<Output = Outcome> + Send>>;

/// Polls an extraction once and returns it still pending: it is either
/// running or waiting for the slot.
async fn pending(extraction: impl Future<Output = Outcome> + Send + 'static) -> Pending {
    let mut extraction: Pending = Box::pin(extraction);
    poll_fn(|cx| {
        let poll = extraction.as_mut().poll(cx);
        assert!(poll.is_pending(), "finished at once: {poll:?}");
        Poll::Ready(())
    })
    .await;
    extraction
}

/// Polls an extraction once and returns its result, which must be ready.
async fn immediate(extraction: impl Future<Output = Outcome>) -> Outcome {
    let mut extraction = Box::pin(extraction);
    poll_fn(|cx| match extraction.as_mut().poll(cx) {
        Poll::Ready(result) => Poll::Ready(result),
        Poll::Pending => panic!("the extraction did not finish at once"),
    })
    .await
}

/// Starts or queues an extraction, then lets it continue as its own task.
async fn enqueue(
    extraction: impl Future<Output = Outcome> + Send + 'static,
) -> JoinHandle<Outcome> {
    tokio::spawn(pending(extraction).await)
}

/// A named pipe, which a read opens only once its extraction has the slot.
struct Pipe(PathBuf);

impl Pipe {
    fn new(name: &str) -> Self {
        let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("liteparse-capacity");
        std::fs::create_dir_all(&directory).expect("the scratch directory is writable");
        let path = directory.join(name).with_extension("pdf");
        let _ = std::fs::remove_file(&path);
        // rustix does not expose mkfifoat on macOS.
        let status = std::process::Command::new("mkfifo")
            .arg(&path)
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed: {status}");
        Self(path)
    }

    fn open(&self) -> rustix::io::Result<File> {
        open(&self.0, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()).map(File::from)
    }

    /// Whether no extraction has opened the source.
    fn is_unread(&self) -> bool {
        matches!(self.open(), Err(rustix::io::Errno::NXIO))
    }

    /// Waits until the extraction reads its source. It then has the slot,
    /// and keeps reading until the writer is dropped.
    async fn reader(&self) -> File {
        let start = std::time::Instant::now();
        loop {
            match self.open() {
                Ok(writer) => return writer,
                Err(rustix::io::Errno::NXIO) if start.elapsed() < WATCHDOG => {
                    tokio::task::yield_now().await;
                }
                Err(error) => panic!("waiting for the reader: {error}"),
            }
        }
    }
}

/// Completes the read of a [`Pipe`] with the ledger.
fn finish(mut reader: File) {
    reader.write_all(LEDGER).expect("the ledger fits the pipe");
}

// Sharing

#[laravel::test]
async fn every_instance_selection_and_operation_shares_one_slot() {
    let _turn = TURN.lock().await;
    let instances = [
        Instance::default(|config| config.max_waiting = 0).await,
        Instance::scoped(|config| config.max_waiting = 0).await,
    ];
    let pipe = Pipe::new("shared");
    for holder in &instances {
        for operation in OPERATIONS {
            let held = pending(operation.run(holder.file(&pipe.0))).await;
            let reader = pipe.reader().await;

            for instance in &instances {
                instance.assert_overloaded().await;
                assert_other_drivers_run(&instance.service).await;
            }

            finish(reader);
            held.await.expect("extracts");
        }
    }
}

/// Custom drivers and AnyDoc do not wait for LiteParse.
async fn assert_other_drivers_run(service: &PaperMux) {
    let drivers: &[_] = if cfg!(feature = "anydoc") {
        &["echo", "anydoc"]
    } else {
        &["echo"]
    };
    for driver in drivers {
        let markdown = service
            .bytes(b"tide,height\nmorning,1.4\n".as_slice(), InputFormat::Csv)
            .driver(driver)
            .markdown()
            .await
            .expect("extracts");
        assert!(markdown.contains("morning"), "{driver}: {markdown}");
    }
}

// Waiting

/// Each application's limit applies to its own requests, counted against
/// everything in the one line.
#[laravel::test]
async fn each_instance_applies_its_own_waiting_limit_to_the_shared_line() {
    let _turn = TURN.lock().await;
    for narrow_boots_first in [true, false] {
        let (narrow, wide);
        if narrow_boots_first {
            narrow = Instance::default(|config| config.max_waiting = 1).await;
            wide = Instance::scoped(|config| config.max_waiting = 3).await;
        } else {
            wide = Instance::scoped(|config| config.max_waiting = 3).await;
            narrow = Instance::default(|config| config.max_waiting = 1).await;
        }
        let pipe = Pipe::new("limits");
        let held = enqueue(Markdown.run(narrow.file(&pipe.0))).await;
        let reader = pipe.reader().await;

        let mut line = vec![enqueue(Markdown.run(wide.ledger())).await];
        // One waits, which is all `narrow` allows, though not its own.
        narrow.assert_overloaded().await;
        line.push(enqueue(Document.run(wide.ledger())).await);
        line.push(enqueue(Markdown.run(wide.ledger())).await);
        wide.assert_overloaded().await;
        narrow.assert_overloaded().await;

        finish(reader);
        held.await.unwrap().expect("extracts");
        for waiter in line {
            waiter.await.unwrap().expect("extracts");
        }
        // The line is empty again, for either limit.
        for instance in [&narrow, &wide] {
            Markdown.run(instance.ledger()).await.expect("extracts");
        }
    }
}

#[laravel::test]
async fn by_default_sixteen_requests_wait_across_all_instances() {
    let _turn = TURN.lock().await;
    let instances = [
        Instance::default(|_| {}).await,
        Instance::scoped(|_| {}).await,
    ];
    let pipe = Pipe::new("sixteen");
    let held = enqueue(Markdown.run(instances[0].file(&pipe.0))).await;
    let reader = pipe.reader().await;
    let mut line = Vec::new();
    for n in 0..16 {
        let operation = OPERATIONS[n / 2 % 2];
        line.push(enqueue(operation.run(instances[n % 2].ledger())).await);
    }

    for instance in &instances {
        instance.assert_overloaded().await;
    }

    finish(reader);
    for extraction in std::iter::once(held).chain(line) {
        extraction.await.unwrap().expect("extracts");
    }
}

#[laravel::test]
async fn waiters_from_all_instances_start_in_arrival_order_without_those_that_left() {
    let _turn = TURN.lock().await;
    let default = Instance::default(|config| config.max_waiting = 4).await;
    let scoped = Instance::scoped(|config| config.max_waiting = 4).await;
    let hasty = Instance::scoped(|config| config.timeout_seconds = 10).await;
    let [first, cancelled, second, expired, third, fourth] =
        ["first", "cancelled", "second", "expired", "third", "fourth"].map(Pipe::new);
    tokio::time::pause();
    let pipe = Pipe::new("fifo");
    let held = enqueue(Markdown.run(default.file(&pipe.0))).await;
    let mut reader = pipe.reader().await;

    let mut line = vec![enqueue(Document.run(scoped.file(&first.0))).await];
    let leaving = pending(Markdown.run(default.file(&cancelled.0))).await;
    line.push(enqueue(Markdown.run(default.file(&second.0))).await);
    let expiring = pending(Markdown.run(hasty.file(&expired.0))).await;
    default.assert_overloaded().await;

    drop(leaving);
    tokio::time::advance(Duration::from_secs(11)).await;
    let result = immediate(expiring).await;
    assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");

    // Exactly the two places they left are free, at the end of the line.
    line.push(enqueue(Markdown.run(scoped.file(&third.0))).await);
    line.push(enqueue(Document.run(default.file(&fourth.0))).await);
    scoped.assert_overloaded().await;

    let mut unread = [&first, &second, &third, &fourth].into_iter();
    while let Some(next) = unread.next() {
        assert!(next.is_unread() && unread.clone().all(Pipe::is_unread));
        finish(reader);
        reader = next.reader().await;
    }
    finish(reader);
    for extraction in std::iter::once(held).chain(line) {
        extraction.await.unwrap().expect("extracts");
    }
    assert!(cancelled.is_unread() && expired.is_unread());
}

// Deadlines and limits

#[laravel::test]
async fn the_default_deadline_and_input_limit_apply() {
    let _turn = TURN.lock().await;
    let instance = Instance::default(|_| {}).await;
    let full = Instance::scoped(|config| config.max_waiting = 0).await;
    tokio::time::pause();
    let pipe = Pipe::new("defaults");
    let held = pending(Markdown.run(instance.file(&pipe.0))).await;
    let reader = pipe.reader().await;

    let sized = |len| full.select(full.service.bytes(vec![0; len], InputFormat::Pdf));
    let result = immediate(Markdown.run(sized(26_214_400))).await;
    assert!(
        matches!(result, Err(PaperMuxError::Overloaded)),
        "{result:?}"
    );
    let result = immediate(Markdown.run(sized(26_214_401))).await;
    assert!(
        matches!(
            result,
            Err(PaperMuxError::InputTooLarge { limit: 26_214_400 })
        ),
        "{result:?}"
    );

    tokio::time::advance(Duration::from_secs(59)).await;
    let held = pending(held).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    let result = immediate(held).await;
    assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");

    finish(reader);
    Markdown.run(instance.ledger()).await.expect("extracts");
}

#[laravel::test]
async fn waiting_reading_and_parsing_share_one_deadline() {
    let _turn = TURN.lock().await;
    let instance = Instance::default(|config| config.timeout_seconds = 10).await;
    for operation in OPERATIONS {
        tokio::time::pause();
        let (busy, pipe) = (Pipe::new("busy"), Pipe::new("cumulative"));
        let held = enqueue(operation.run(instance.file(&busy.0))).await;
        let reader = busy.reader().await;
        let request = pending(operation.run(instance.file(&pipe.0))).await;
        tokio::time::advance(Duration::from_secs(4)).await;
        finish(reader);
        held.await.unwrap().expect("extracts");

        // The slot was granted; polling the request starts its read.
        let request = pending(request).await;
        let reader = pipe.reader().await;
        tokio::time::advance(Duration::from_secs(4)).await;
        let stall = Stall::start();
        finish(reader);
        let request = pending(request).await;
        tokio::time::advance(Duration::from_secs(1)).await;
        let request = pending(request).await;
        tokio::time::advance(Duration::from_secs(2)).await;
        let result = immediate(request).await;
        assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");

        drop(stall);
        tokio::time::resume();
        operation.run(instance.ledger()).await.expect("extracts");
    }
}

/// Stalls the engine by holding PDFium, which admits one user per process,
/// until dropped. While it lasts, a parse that starts cannot end, so a slot
/// that becomes free proves that no parse started.
struct Stall(Option<(std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>)>);

impl Stall {
    fn start() -> Self {
        let (acquired, held) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let holder = std::thread::spawn(move || {
            let _pdfium = liteparse_pdfium::Library::try_init().expect("PDFium is installed");
            acquired.send(()).expect("the test is waiting");
            let _ = released.recv();
        });
        held.recv().expect("PDFium is free");
        Self(Some((release, holder)))
    }
}

impl Drop for Stall {
    fn drop(&mut self) {
        let (release, holder) = self.0.take().expect("dropped once");
        drop(release);
        let _ = holder.join();
    }
}

#[laravel::test]
async fn a_read_that_ends_after_the_deadline_never_reaches_the_engine() {
    let _turn = TURN.lock().await;
    let hasty = Instance::default(|config| config.timeout_seconds = 10).await;
    let full = Instance::scoped(|config| config.max_waiting = 0).await;
    let next = Instance::scoped(|_| {}).await;
    for operation in OPERATIONS {
        tokio::time::pause();
        let pipe = Pipe::new("late");
        let late = pending(operation.run(hasty.file(&pipe.0))).await;
        let reader = pipe.reader().await;
        tokio::time::advance(Duration::from_secs(11)).await;
        let result = immediate(late).await;
        assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");
        full.assert_overloaded().await;

        let stall = Stall::start();
        finish(reader);
        assert_slot_is_free_while(stall, &next).await;
        tokio::time::resume();
    }
}

/// Asserts that a request gets the slot although the engine is stalled, then
/// lets it finish.
async fn assert_slot_is_free_while(stall: Stall, instance: &Instance) {
    let pipe = Pipe::new("after");
    let after = enqueue(Markdown.run(instance.file(&pipe.0))).await;
    let reader = pipe.reader().await;
    drop(stall);
    finish(reader);
    after.await.unwrap().expect("extracts");
}

#[laravel::test]
async fn a_parse_still_queued_at_the_deadline_never_starts() {
    let _turn = TURN.lock().await;
    let hasty = Instance::default(|config| config.timeout_seconds = 10).await;
    let full = Instance::scoped(|config| config.max_waiting = 0).await;
    let next = Instance::scoped(|_| {}).await;
    // One blocking thread, kept busy so that the parse has to queue.
    let test = async move {
        for operation in OPERATIONS {
            let (release, hold) = std::sync::mpsc::channel::<()>();
            let busy = tokio::task::spawn_blocking(move || hold.recv_timeout(WATCHDOG));
            let queued = pending(operation.run(hasty.ledger())).await;
            // Lets the work run up to the parse it has to wait for.
            tokio::task::yield_now().await;
            tokio::time::advance(Duration::from_secs(11)).await;
            let result = immediate(queued).await;
            assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");
            // The queued parse still owns the slot.
            full.assert_overloaded().await;

            let stall = Stall::start();
            release.send(()).expect("the thread is busy");
            busy.await.unwrap().expect("released");
            assert_slot_is_free_while(stall, &next).await;
        }
    };
    tokio::task::spawn_blocking(|| {
        tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
            .block_on(test);
    })
    .await
    .unwrap();
}

// Running work

/// The timeout is real here: nothing outside the engine shows that a parse
/// has started, and one second is ample for a parse that only has to start.
#[laravel::test]
async fn a_late_parse_keeps_the_slot_until_it_ends() {
    let _turn = TURN.lock().await;
    let hasty = Instance::default(|config| config.timeout_seconds = 1).await;
    let full = Instance::scoped(|config| config.max_waiting = 0).await;
    for operation in OPERATIONS {
        let stall = Stall::start();
        let late = operation.run(hasty.ledger()).await;
        assert!(matches!(late, Err(PaperMuxError::Timeout)), "{late:?}");
        full.assert_overloaded().await;
        assert_recovers(stall).await;
    }
}

#[laravel::test]
async fn work_whose_caller_is_gone_keeps_the_slot_until_it_ends() {
    let _turn = TURN.lock().await;
    let instance = Instance::default(|_| {}).await;
    let full = Instance::scoped(|config| config.max_waiting = 0).await;
    for operation in OPERATIONS {
        let stall = Stall::start();
        drop(pending(operation.run(instance.ledger())).await);
        full.assert_overloaded().await;
        assert_recovers(stall).await;
    }
}

/// Asserts that a waiting request gets the slot once the abandoned parse can
/// end.
async fn assert_recovers(stall: Stall) {
    let instance = Instance::default(|_| {}).await;
    let pipe = Pipe::new("recovery");
    let waiting = enqueue(Markdown.run(instance.file(&pipe.0))).await;
    assert!(pipe.is_unread(), "the slot was free");
    drop(stall);
    finish(pipe.reader().await);
    waiting.await.unwrap().expect("extracts");
}

/// Instances can run on different runtimes. Shutting one down drops its
/// tasks but cannot stop a blocking thread that is still working.
#[laravel::test]
async fn work_outliving_its_runtime_keeps_the_slot_until_it_ends() {
    let _turn = TURN.lock().await;
    let instance = Instance::default(|_| {}).await;
    let full = Instance::scoped(|config| config.max_waiting = 0).await;
    let pipe = Pipe::new("runtime");
    let extraction = Markdown.run(instance.file(&pipe.0));
    let (pipe, reader) = tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let reader = runtime.block_on(async {
            let _running = enqueue(extraction).await;
            pipe.reader().await
        });
        runtime.shutdown_background();
        (pipe, reader)
    })
    .await
    .unwrap();

    full.assert_overloaded().await;

    let waiting = enqueue(Markdown.run(instance.ledger())).await;
    drop((pipe, reader));
    waiting.await.unwrap().expect("extracts");
}
