//! Bounded extraction capacity, observed through the public service of real
//! Laravel applications with a controllable registered driver. Runs with and
//! without the `anydoc` feature.
//!
//! Laravel tests run on a single-threaded runtime, so a request's future
//! polled once from the test reaches its decision (running, waiting or
//! rejected) before anything else runs. Parsers block on Tokio's blocking
//! pool until a test releases them, which is what makes occupancy
//! observable. Watchdogs only turn a regression into a failure instead of a
//! hang; nothing here depends on how long anything takes.

use std::collections::HashSet;
use std::future::poll_fn;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::task::Poll;
use std::time::Duration;

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use papermux_laravel::{
    ConfigurationProblem, Driver, Input, InputFormat, PaperMux, PaperMuxConfig, PaperMuxError,
    PaperMuxServiceProvider, RegistersDrivers,
};
use tokio::sync::watch;

/// PaperMux's documented defaults, pinned so ambient `PAPERMUX_*` variables
/// cannot change what a test observes. Later `with_env` calls override them.
const PAPERMUX_DEFAULTS: [(&str, &str); 5] = [
    ("PAPERMUX_DRIVER", "anydoc"),
    ("PAPERMUX_MAX_INPUT_BYTES", "26214400"),
    ("PAPERMUX_TIMEOUT_SECONDS", "60"),
    ("PAPERMUX_ANYDOC_SLOTS", "2"),
    ("PAPERMUX_MAX_WAITING", "16"),
];

/// How long a watchdog waits before declaring a hang.
const WATCHDOG: Duration = Duration::from_secs(30);

/// Shared control over every `Gate` parser in one application.
#[derive(Clone)]
struct Control(Arc<State>);

struct State {
    /// Names of documents whose parsers may finish.
    released: Mutex<HashSet<String>>,
    wake: Condvar,
    /// Documents whose parsers have started, in the order they started.
    started: watch::Sender<Vec<String>>,
    submitted: tokio::sync::Notify,
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl Default for Control {
    fn default() -> Self {
        Self(Arc::new(State {
            released: Mutex::new(HashSet::new()),
            wake: Condvar::new(),
            started: watch::Sender::new(Vec::new()),
            submitted: tokio::sync::Notify::new(),
            active: AtomicUsize::new(0),
            peak: AtomicUsize::new(0),
        }))
    }
}

/// Counts a parser as active for as long as it runs, including an unwind.
struct Active<'a>(&'a State);

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Control {
    fn submission(&self) -> &tokio::sync::Notify {
        &self.0.submitted
    }

    /// Lets the parser for `document` finish.
    fn release(&self, document: &str) {
        let mut released = self.0.released.lock().expect("not poisoned");
        released.insert(document.to_owned());
        self.0.wake.notify_all();
    }

    /// Waits until the parser for `document` has started.
    async fn started(&self, document: &str) {
        let mut started = self.0.started.subscribe();
        watchdog(started.wait_for(|started| started.iter().any(|name| name == document)))
            .await
            .expect("the sender outlives the test");
    }

    /// The documents whose parsers have started, in order.
    fn starts(&self) -> Vec<String> {
        self.0.started.borrow().clone()
    }

    /// The most parsers ever running at once.
    fn peak(&self) -> usize {
        self.0.peak.load(Ordering::SeqCst)
    }

    /// The parser itself, on a blocking thread. `hold*` documents block until
    /// released, `fail*` documents are damaged, `panic*` documents panic,
    /// and anything else finishes at once.
    fn parse(&self, document: &str) -> Result<String, PaperMuxError> {
        let state = &*self.0;
        let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
        state.peak.fetch_max(active, Ordering::SeqCst);
        let _active = Active(state);
        state
            .started
            .send_modify(|started| started.push(document.to_owned()));
        if document.starts_with("hold") {
            let released = state.released.lock().expect("not poisoned");
            let (_released, wait) = state
                .wake
                .wait_timeout_while(released, WATCHDOG, |released| !released.contains(document))
                .expect("not poisoned");
            assert!(!wait.timed_out(), "{document} was never released");
        }
        let outcome = document.strip_prefix("hold-").unwrap_or(document);
        if outcome.starts_with("fail") {
            return Err(PaperMuxError::InvalidDocument);
        }
        if outcome.starts_with("panic") {
            panic!("engine crashed on {document}");
        }
        Ok(format!("done:{document}"))
    }
}

/// A driver whose parsing runs on a blocking thread, as the `Driver`
/// contract recommends, under the test's control.
struct Gate(Control);

impl Driver for Gate {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        let control = self.0.clone();
        let document = String::from_utf8_lossy(input.bytes()).into_owned();
        let queued = document == "queued";
        let work = laravel::task::spawn_blocking(move || {
            input.check_deadline()?;
            control.parse(&document)
        });
        if queued {
            self.0.submission().notify_one();
        }
        work.await
            .unwrap_or_else(|error| match error.try_into_panic() {
                Ok(payload) => std::panic::resume_unwind(payload),
                Err(_) => Err(PaperMuxError::ExtractionFailed),
            })
    }
}

/// An application with two `Gate` drivers, `gate` (the default) and
/// `other`, each with its own pool, plus routes that inject the service.
fn configure() -> ApplicationBuilder {
    let control = Control::default();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_env("PAPERMUX_DRIVER", "gate")
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(move |app| {
            app.papermux_drivers()
                .add("gate", Gate(control.clone()))
                .add("other", Gate(control.clone()));
            app.instance(control.clone());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/extract", extract);
                route.get("/ping", ping);
                route.get(
                    "/slow",
                    async |papermux: Inject<PaperMux>| -> laravel::Result<String> {
                        Ok(csv(&papermux, "hold-http").await?)
                    },
                );
            });
        })
}

async fn extract(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(b"routed".as_slice(), InputFormat::Csv)
        .markdown()
        .await?)
}

async fn ping() -> &'static str {
    "pong"
}

/// The defaults: one slot per custom driver, sixteen waiting.
fn create() -> Application {
    configure().create()
}

/// One slot and no room to wait, so any slot still held is observable as
/// an immediate `Overloaded`.
fn no_waiting() -> Application {
    configure().with_env("PAPERMUX_MAX_WAITING", "0").create()
}

/// One slot and room for two waiters.
fn two_waiting() -> Application {
    configure().with_env("PAPERMUX_MAX_WAITING", "2").create()
}

/// One slot and room for one waiter.
fn one_waiting() -> Application {
    configure().with_env("PAPERMUX_MAX_WAITING", "1").create()
}

/// The default driver `gate` with three slots.
fn three_slots() -> Application {
    configure()
        .with_config(|config, _| {
            config
                .section_mut::<PaperMuxConfig>()
                .driver_slots
                .insert("gate".to_owned(), 3);
        })
        .create()
}

async fn service(app: &Application) -> (Inject<PaperMux>, Control) {
    let control = (*app.resolve::<Control>().await).clone();
    (app.resolve::<PaperMux>().await, control)
}

type Pending = Pin<Box<dyn Future<Output = Result<String, PaperMuxError>> + Send>>;

/// Polls an extraction once and returns it still pending: it is either
/// running or waiting for a slot.
async fn pending(
    extraction: impl Future<Output = Result<String, PaperMuxError>> + Send + 'static,
) -> Pending {
    let mut extraction: Pending = Box::pin(extraction);
    poll_fn(|cx| {
        assert!(
            extraction.as_mut().poll(cx).is_pending(),
            "the extraction finished at once"
        );
        Poll::Ready(())
    })
    .await;
    extraction
}

/// Polls an extraction once and returns its result, which must be ready.
async fn immediate(
    extraction: impl Future<Output = Result<String, PaperMuxError>>,
) -> Result<String, PaperMuxError> {
    let mut extraction = Box::pin(extraction);
    poll_fn(|cx| match extraction.as_mut().poll(cx) {
        Poll::Ready(result) => Poll::Ready(result),
        Poll::Pending => panic!("the extraction did not finish at once"),
    })
    .await
}

/// Enqueues an extraction, which is then running or waiting for a slot, and
/// lets it continue as its own task.
async fn enqueue(
    extraction: impl Future<Output = Result<String, PaperMuxError>> + Send + 'static,
) -> tokio::task::JoinHandle<Result<String, PaperMuxError>> {
    laravel::task::spawn(pending(extraction).await)
}

async fn watchdog<F: IntoFuture>(future: F) -> F::Output {
    laravel::task::timeout(WATCHDOG, future)
        .await
        .expect("finished before the watchdog")
}

fn csv(
    papermux: &PaperMux,
    document: &str,
) -> impl Future<Output = Result<String, PaperMuxError>> + Send + 'static {
    papermux
        .bytes(document.as_bytes(), InputFormat::Csv)
        .markdown()
}

fn is_overloaded(result: &Result<String, PaperMuxError>) -> bool {
    matches!(result, Err(PaperMuxError::Overloaded))
}

// Admission

#[laravel::test(app = no_waiting)]
async fn a_request_with_no_slot_or_room_to_wait_is_overloaded_at_once(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = pending(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    let rejected = immediate(csv(&papermux, "rejected")).await;

    assert!(is_overloaded(&rejected), "{rejected:?}");
    control.release("hold-1");
    assert_eq!(watchdog(held).await.expect("extracts"), "done:hold-1");
    assert_eq!(
        control.starts(),
        ["hold-1"],
        "the rejected request never ran"
    );
}

/// An in-memory document of 1000 bytes, far over a 10-byte limit.
fn oversized(papermux: &PaperMux) -> impl Future<Output = Result<String, PaperMuxError>> + use<> {
    papermux
        .bytes(vec![b'x'; 1000], InputFormat::Csv)
        .max_input_bytes(10)
        .markdown()
}

#[laravel::test(app = no_waiting)]
async fn oversized_bytes_are_too_large_even_when_no_slot_is_free(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = pending(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    let rejected = immediate(oversized(&papermux)).await;

    assert!(
        matches!(rejected, Err(PaperMuxError::InputTooLarge { limit: 10 })),
        "{rejected:?}"
    );
    control.release("hold-1");
    assert_eq!(watchdog(held).await.expect("extracts"), "done:hold-1");
    assert_eq!(
        control.starts(),
        ["hold-1"],
        "the oversized request never ran"
    );
}

#[laravel::test(app = one_waiting)]
async fn oversized_bytes_never_take_a_place_in_line(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = pending(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    let rejected = immediate(oversized(&papermux)).await;
    // The one place in line is still free for a request that fits.
    let waiter = pending(csv(&papermux, "waiter")).await;
    let overflow = immediate(csv(&papermux, "overflow")).await;

    assert!(
        matches!(rejected, Err(PaperMuxError::InputTooLarge { limit: 10 })),
        "{rejected:?}"
    );
    assert!(is_overloaded(&overflow), "{overflow:?}");
    control.release("hold-1");
    assert_eq!(watchdog(held).await.expect("extracts"), "done:hold-1");
    assert_eq!(watchdog(waiter).await.expect("extracts"), "done:waiter");
    assert_eq!(control.starts(), ["hold-1", "waiter"]);
}

// Capacity

#[laravel::test(app = three_slots)]
async fn no_more_parsers_run_at_once_than_the_configured_slots(app: Application) {
    let (papermux, control) = service(&app).await;
    let documents: Vec<String> = (0..6).map(|n| format!("hold-{n}")).collect();
    let mut extractions = Vec::new();
    for document in &documents {
        extractions.push(enqueue(csv(&papermux, document)).await);
    }

    for document in &documents[..3] {
        control.started(document).await;
    }
    // Each release lets exactly one waiting request start.
    for (finished, next) in documents.iter().zip(&documents[3..]) {
        control.release(finished);
        control.started(next).await;
    }
    for document in &documents[3..] {
        control.release(document);
    }
    for (extraction, document) in extractions.into_iter().zip(&documents) {
        let markdown = watchdog(extraction).await.expect("not cancelled");
        assert_eq!(markdown.expect("extracts"), format!("done:{document}"));
    }

    assert_eq!(
        control.peak(),
        3,
        "three slots were full but never exceeded"
    );
    // The first three run at once, so only the waiters' order is defined.
    assert_eq!(
        control.starts()[3..],
        documents[3..],
        "waiters started in arrival order"
    );
}

/// Boots an application that must not boot, returning the configuration
/// problem and the boot error's full message.
async fn boot_problem(builder: ApplicationBuilder) -> (ConfigurationProblem, String) {
    let error = builder
        .create()
        .boot()
        .await
        .expect_err("the application must not boot");
    let problem = error
        .chain()
        .find_map(|cause| cause.downcast_ref::<PaperMuxError>())
        .and_then(|error| match error {
            PaperMuxError::InvalidConfiguration { problem } => Some(problem.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("not a configuration problem: {error:#}"));
    (problem, format!("{error:#}"))
}

fn slots(driver: &'static str, count: u32) -> ApplicationBuilder {
    configure().with_config(move |config, _| {
        config
            .section_mut::<PaperMuxConfig>()
            .driver_slots
            .insert(driver.to_owned(), count);
    })
}

#[laravel::test]
async fn zero_slots_for_a_custom_driver_stop_the_application_from_booting() {
    let (problem, message) = boot_problem(slots("other", 0)).await;

    assert_eq!(
        problem,
        ConfigurationProblem::InvalidSlots {
            driver: "other".into()
        }
    );
    assert!(message.contains("`other`"), "{message}");
    assert!(message.contains("at least 1"), "{message}");
}

#[laravel::test]
async fn zero_anydoc_slots_stop_the_application_from_booting() {
    // Rejected whether or not AnyDoc is compiled in, so enabling the
    // feature later cannot turn a bad setting into a running pool.
    let (problem, message) = boot_problem(configure().with_env("PAPERMUX_ANYDOC_SLOTS", "0")).await;

    assert_eq!(
        problem,
        ConfigurationProblem::InvalidSlots {
            driver: "anydoc".into()
        }
    );
    assert!(message.contains("PAPERMUX_ANYDOC_SLOTS"), "{message}");
}

#[laravel::test]
async fn slots_for_a_driver_that_is_not_registered_stop_the_application_from_booting() {
    for name in ["gates", "anydoc", "liteparse"] {
        let (problem, message) = boot_problem(slots(name, 987654321)).await;

        assert_eq!(
            problem,
            ConfigurationProblem::UnknownSlotsDriver { name: name.into() },
            "{name}"
        );
        assert!(message.contains(&format!("`{name}`")), "{message}");
        assert!(message.contains("driver_slots"), "{message}");
        assert!(!message.contains("987654321"), "{message}");
        if name == "anydoc" {
            assert!(message.contains("PAPERMUX_ANYDOC_SLOTS"), "{message}");
        } else if name == "liteparse" {
            assert!(message.contains("fixed"), "{message}");
        }
    }
}

// Waiting

#[laravel::test(app = create)]
async fn sixteen_requests_wait_by_default_and_the_next_is_overloaded(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;
    let mut waiting = Vec::new();
    for n in 0..16 {
        waiting.push(enqueue(csv(&papermux, &format!("waiting-{n}"))).await);
    }

    let rejected = immediate(csv(&papermux, "rejected")).await;

    assert!(is_overloaded(&rejected), "{rejected:?}");
    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
    for (n, extraction) in waiting.into_iter().enumerate() {
        let markdown = watchdog(extraction).await.expect("not cancelled");
        assert_eq!(markdown.expect("extracts"), format!("done:waiting-{n}"));
    }
    assert!(!control.starts().contains(&"rejected".to_owned()));
}

#[laravel::test(app = two_waiting)]
async fn the_waiting_limit_is_configurable(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    let first = enqueue(csv(&papermux, "first")).await;
    let second = enqueue(csv(&papermux, "second")).await;

    let rejected = immediate(csv(&papermux, "rejected")).await;

    assert!(is_overloaded(&rejected), "{rejected:?}");
    control.release("hold-1");
    for extraction in [held, first, second] {
        watchdog(extraction)
            .await
            .expect("not cancelled")
            .expect("extracts");
    }
}

#[laravel::test(app = create)]
async fn waiting_requests_start_in_arrival_order(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;
    let mut waiting = Vec::new();
    for document in ["c", "a", "d", "b"] {
        waiting.push(enqueue(csv(&papermux, document)).await);
    }

    control.release("hold-1");
    for extraction in std::iter::once(held).chain(waiting) {
        watchdog(extraction)
            .await
            .expect("not cancelled")
            .expect("extracts");
    }

    assert_eq!(control.starts(), ["hold-1", "c", "a", "d", "b"]);
}

/// A file under the test's own scratch directory, which may not exist yet.
fn scratch(name: &str) -> PathBuf {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("concurrency");
    std::fs::create_dir_all(&directory).expect("the scratch directory is writable");
    let path = directory.join(name);
    let _ = std::fs::remove_file(&path);
    path
}

#[laravel::test(app = no_waiting)]
async fn an_overloaded_request_never_reads_its_source(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    // Reading this source would fail with `SourceMissing`.
    let missing = scratch("never-read.csv");
    let rejected = immediate(papermux.file(&missing).markdown()).await;

    assert!(is_overloaded(&rejected), "{rejected:?}");
    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
    assert_eq!(control.starts(), ["hold-1"], "no parser ran for it");
}

#[laravel::test(app = create)]
async fn a_waiting_request_reads_its_source_only_once_it_has_a_slot(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;
    let path = scratch("written-while-waiting.csv");

    // The file does not exist while the request waits, so reading it then
    // would fail with `SourceMissing`.
    let waiting = enqueue(papermux.file(&path).markdown()).await;
    std::fs::write(&path, "written later").expect("the scratch file is writable");
    control.release("hold-1");

    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
    let markdown = watchdog(waiting).await.expect("not cancelled");
    assert_eq!(markdown.expect("extracts"), "done:written later");
}

// Cancellation

#[laravel::test(app = two_waiting)]
async fn a_cancelled_waiter_frees_its_place_and_never_starts(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;
    let abandoned = pending(csv(&papermux, "abandoned")).await;
    let second = enqueue(csv(&papermux, "second")).await;
    let full = immediate(csv(&papermux, "full")).await;
    assert!(is_overloaded(&full), "the line was full: {full:?}");

    drop(abandoned);
    // Its place is free at once, with the slot still busy.
    let third = enqueue(csv(&papermux, "third")).await;

    control.release("hold-1");
    for extraction in [held, second, third] {
        watchdog(extraction)
            .await
            .expect("not cancelled")
            .expect("extracts");
    }
    assert_eq!(
        control.starts(),
        ["hold-1", "second", "third"],
        "the rest kept their order and the abandoned request never started"
    );
}

#[laravel::test(app = one_waiting)]
async fn a_running_parser_keeps_its_slot_after_its_caller_stops_waiting(app: Application) {
    let (papermux, control) = service(&app).await;
    let abandoned = pending(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    drop(abandoned);
    let next = pending(csv(&papermux, "next")).await;

    // `next` is waiting, not running: it fills the only waiting place, so
    // one more request is overloaded. Had dropping the caller released its
    // slot, `next` would hold that slot and this request would wait.
    let rejected = immediate(csv(&papermux, "rejected")).await;
    assert!(is_overloaded(&rejected), "{rejected:?}");
    assert_eq!(control.starts(), ["hold-1"], "`next` has not started");

    control.release("hold-1");
    let markdown = watchdog(next).await.expect("extracts once the parser ends");

    assert_eq!(markdown, "done:next");
    assert_eq!(control.starts(), ["hold-1", "next"]);
    assert_eq!(control.peak(), 1, "the two parsers never overlapped");
}

// Recovery

#[laravel::test(app = no_waiting)]
async fn every_ending_of_an_extraction_frees_its_slot(app: Application) {
    let (papermux, _control) = service(&app).await;
    let missing = scratch("missing.csv");
    let cases: Vec<(&str, Pending)> = vec![
        ("success", Box::pin(csv(&papermux, "fine"))),
        (
            "source failure",
            Box::pin(papermux.file(&missing).markdown()),
        ),
        (
            "invalid input",
            Box::pin(
                papermux
                    .bytes(b"%PDF-1.7".as_slice(), InputFormat::Csv)
                    .markdown(),
            ),
        ),
        ("parser failure", Box::pin(csv(&papermux, "fail-1"))),
        ("parser panic", Box::pin(csv(&papermux, "panic-1"))),
    ];

    let mut outcomes = Vec::new();
    for (case, extraction) in cases {
        // With no room to wait, a slot still held would make the next
        // extraction overloaded.
        outcomes.push((case, watchdog(extraction).await));
    }
    let after = watchdog(csv(&papermux, "after")).await;

    assert_eq!(
        outcomes[0].1.as_deref().ok(),
        Some("done:fine"),
        "{outcomes:?}"
    );
    assert!(
        matches!(outcomes[1].1, Err(PaperMuxError::SourceMissing)),
        "{outcomes:?}"
    );
    assert!(
        matches!(outcomes[2].1, Err(PaperMuxError::InvalidInput { .. })),
        "{outcomes:?}"
    );
    assert!(
        matches!(outcomes[3].1, Err(PaperMuxError::InvalidDocument)),
        "{outcomes:?}"
    );
    assert!(
        matches!(outcomes[4].1, Err(PaperMuxError::ParserPanicked)),
        "{outcomes:?}"
    );
    assert_eq!(after.expect("the slot is free again"), "done:after");
}

// Isolation

#[laravel::test(app = no_waiting)]
async fn a_full_pool_does_not_hold_up_another_driver(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;
    let rejected = immediate(csv(&papermux, "rejected")).await;
    assert!(is_overloaded(&rejected), "{rejected:?}");

    let other = papermux
        .bytes(b"elsewhere".as_slice(), InputFormat::Csv)
        .driver("other")
        .markdown();

    assert_eq!(watchdog(other).await.expect("extracts"), "done:elsewhere");
    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
}

#[laravel::test(app = no_waiting)]
async fn separate_applications_have_separate_pools(app: Application) {
    let (papermux, control) = service(&app).await;
    let other_app = no_waiting();
    let (other, _) = service(&other_app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;
    let rejected = immediate(csv(&papermux, "rejected")).await;
    assert!(is_overloaded(&rejected), "{rejected:?}");

    let elsewhere = watchdog(csv(&other, "elsewhere")).await;

    assert_eq!(elsewhere.expect("extracts"), "done:elsewhere");
    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
}

#[laravel::test(app = no_waiting)]
async fn the_application_stays_responsive_while_a_parser_runs(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    watchdog(app.get("/ping"))
        .await
        .assert_ok()
        .assert_see("pong");
    let unrelated = laravel::task::spawn(async { "unrelated" });
    assert_eq!(
        watchdog(unrelated).await.expect("not cancelled"),
        "unrelated"
    );

    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
}

#[laravel::test(app = no_waiting)]
async fn every_injected_service_shares_the_same_slots(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    let resolved = app.resolve::<PaperMux>().await;
    let cloned = PaperMux::clone(&papermux);
    for service in [&*resolved, &cloned] {
        let rejected = immediate(csv(service, "rejected")).await;
        assert!(is_overloaded(&rejected), "{rejected:?}");
    }
    watchdog(app.get("/extract")).await.assert_status(503);

    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
    watchdog(app.get("/extract"))
        .await
        .assert_ok()
        .assert_see("done:routed");
}

#[laravel::test(app = create)]
async fn discovery_and_building_requests_take_no_slot(app: Application) {
    let (papermux, control) = service(&app).await;
    let held = enqueue(csv(&papermux, "hold-1")).await;
    control.started("hold-1").await;

    // Capability questions and unawaited requests neither wait nor fill the
    // line, however many there are.
    for _ in 0..64 {
        assert!(papermux.supports(InputFormat::Csv, papermux_laravel::Capability::Markdown));
        let _ = papermux
            .bytes(b"built".as_slice(), InputFormat::Csv)
            .driver("gate");
    }
    let waiting = enqueue(csv(&papermux, "still-room")).await;

    control.release("hold-1");
    watchdog(held)
        .await
        .expect("not cancelled")
        .expect("extracts");
    assert_eq!(
        watchdog(waiting)
            .await
            .expect("not cancelled")
            .expect("extracts"),
        "done:still-room"
    );
}

// Defaults

#[test]
fn the_default_limits_are_two_anydoc_slots_one_per_custom_driver_and_sixteen_waiting() {
    let config = PaperMuxConfig::default();

    assert_eq!(config.anydoc_slots, 2);
    assert!(config.driver_slots.is_empty());
    assert_eq!(PaperMux::DEFAULT_DRIVER_SLOTS, 1);
    assert_eq!(config.max_waiting, 16);
}

#[cfg(feature = "anydoc")]
#[laravel::test]
async fn separate_applications_have_separate_anydoc_pools() {
    let applications = [no_waiting(), no_waiting()];
    let mut admitted = Vec::new();
    for app in &applications {
        let (papermux, _control) = service(app).await;
        let anydoc = || {
            papermux
                .bytes(b"tide\n1.4\n".as_slice(), InputFormat::Csv)
                .driver("anydoc")
                .markdown()
        };
        // Both of this application's slots are free, whatever the other holds.
        admitted.push(pending(anydoc()).await);
        admitted.push(pending(anydoc()).await);
        assert!(is_overloaded(&immediate(anydoc()).await));
    }
    for extraction in admitted {
        watchdog(extraction).await.expect("extracts");
    }
}

/// AnyDoc cannot be held mid-parse, so its two slots are observed through
/// admission: on Laravel's single-threaded test runtime, no extraction's work
/// runs until the test yields, so requests polled back to back fill both
/// slots and all sixteen waiting places, and the next is overloaded.
#[cfg(feature = "anydoc")]
#[laravel::test(app = create)]
async fn anydoc_runs_two_extractions_at_once_with_sixteen_waiting_by_default(app: Application) {
    assert_anydoc_admission(&app, 18).await;
}

#[cfg(feature = "anydoc")]
#[laravel::test]
async fn anydoc_uses_its_configured_slots_even_as_an_override() {
    let app = configure()
        .with_env("PAPERMUX_ANYDOC_SLOTS", "3")
        .with_env("PAPERMUX_MAX_WAITING", "0")
        .create();
    app.boot().await.expect("boots");
    assert_anydoc_admission(&app, 3).await;
}

#[cfg(feature = "anydoc")]
async fn assert_anydoc_admission(app: &Application, capacity: usize) {
    let (papermux, _control) = service(app).await;
    let anydoc = |n: usize| {
        papermux
            .bytes(
                format!("tide,height\nmorning,{n}\n").into_bytes(),
                InputFormat::Csv,
            )
            .driver("anydoc")
            .markdown()
    };
    let mut admitted = Vec::new();
    for n in 0..capacity {
        admitted.push(pending(anydoc(n)).await);
    }

    let rejected = immediate(anydoc(capacity)).await;

    assert!(is_overloaded(&rejected), "{rejected:?}");
    for (n, extraction) in admitted.into_iter().enumerate() {
        let markdown = watchdog(extraction).await.expect("extracts");
        assert!(markdown.contains(&format!("{n}")), "{markdown}");
    }
}

#[test]
fn the_default_extraction_timeout_is_sixty_seconds() {
    assert_eq!(PaperMuxConfig::default().timeout_seconds, 60);
}

#[laravel::test]
async fn invalid_timeouts_stop_boot_without_echoing_the_setting() {
    for value in ["0", "18446744073709551615", "-1", "secret-marker"] {
        let (problem, message) =
            boot_problem(configure().with_env("PAPERMUX_TIMEOUT_SECONDS", value)).await;
        assert_eq!(problem, ConfigurationProblem::InvalidTimeout);
        assert!(message.contains("PAPERMUX_TIMEOUT_SECONDS"));
        assert!(!message.contains("secret-marker"));
    }
}

fn short_deadline() -> Application {
    configure()
        .with_env("PAPERMUX_TIMEOUT_SECONDS", "10")
        .with_env("PAPERMUX_MAX_WAITING", "1")
        .create()
}

async fn advance(seconds: u64) {
    tokio::time::advance(Duration::from_secs(seconds)).await;
}

#[laravel::test(app = short_deadline)]
async fn timeout_leaves_the_only_slot_with_the_parser_until_return_or_unwind(app: Application) {
    let (papermux, control) = service(&app).await;
    tokio::time::pause();
    let mut expected = Vec::new();
    for document in ["hold-success", "hold-fail", "hold-panic"] {
        let built = papermux.bytes(document.as_bytes(), InputFormat::Csv);
        advance(20).await;
        let first = pending(built.markdown()).await;
        control.started(document).await;
        expected.push(document);
        advance(9).await;
        let first = pending(first).await;
        advance(2).await;
        let result = immediate(first).await;
        assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");
        assert_eq!(control.0.active.load(Ordering::SeqCst), 1);

        let next = pending(csv(&papermux, "next")).await;
        assert!(is_overloaded(&immediate(csv(&papermux, "full")).await));
        assert_eq!(control.starts(), expected);
        control.release(document);
        assert_eq!(watchdog(next).await.unwrap(), "done:next");
        assert_eq!(
            watchdog(csv(&papermux, "after")).await.unwrap(),
            "done:after"
        );
        expected.extend(["next", "after"]);
        assert_eq!(control.starts(), expected);
        assert_eq!(control.peak(), 1);
    }
}

#[laravel::test(app = two_waiting)]
async fn expired_waiter_frees_its_place_without_reading_or_disrupting_fifo(app: Application) {
    let (papermux, control) = service(&app).await;
    tokio::time::pause();
    let held = pending(csv(&papermux, "hold-slot")).await;
    control.started("hold-slot").await;
    let path = scratch("expired.csv");
    let expired = pending(papermux.file(&path).markdown()).await;
    advance(40).await;
    let second = enqueue(csv(&papermux, "second")).await;
    assert!(is_overloaded(&immediate(csv(&papermux, "full")).await));
    advance(19).await;
    let expired = pending(expired).await;
    advance(2).await;
    let result = immediate(expired).await;
    assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");
    assert!(matches!(immediate(held).await, Err(PaperMuxError::Timeout)));
    let third = enqueue(csv(&papermux, "third")).await;
    control.release("hold-slot");
    for waiter in [second, third] {
        watchdog(waiter).await.unwrap().unwrap();
    }
    assert_eq!(control.starts(), ["hold-slot", "second", "third"]);
}

// A named pipe lets the test observe File::open and hold read_to_end
// until the writer is dropped, without guessing when the reader runs.
#[cfg(unix)]
fn pipe(name: &str) -> PathBuf {
    let path = scratch(name);
    // rustix does not expose mkfifoat on macOS.
    let status = std::process::Command::new("mkfifo")
        .args(["-m", "600"])
        .arg(&path)
        .status()
        .expect("run mkfifo");
    assert!(status.success(), "mkfifo failed for {path:?}: {status}");
    path
}

#[cfg(unix)]
async fn writer(path: &std::path::Path) -> std::fs::File {
    use rustix::fs::{Mode, OFlags, open};
    let start = std::time::Instant::now();
    loop {
        match open(path, OFlags::WRONLY | OFlags::NONBLOCK, Mode::empty()) {
            Ok(fd) => {
                std::fs::remove_file(path).unwrap();
                return fd.into();
            }
            Err(rustix::io::Errno::NXIO) if start.elapsed() < WATCHDOG => {
                tokio::task::yield_now().await
            }
            Err(error) => panic!("waiting for the reader: {error}"),
        }
    }
}

#[cfg(unix)]
#[laravel::test(app = short_deadline)]
async fn a_late_read_holds_capacity_but_never_reaches_the_parser(app: Application) {
    use std::io::Write;
    let (papermux, control) = service(&app).await;
    tokio::time::pause();
    let path = pipe("late.csv");
    let reading = pending(papermux.file(&path).markdown()).await;
    let mut source = writer(&path).await;
    advance(11).await;
    assert!(matches!(
        immediate(reading).await,
        Err(PaperMuxError::Timeout)
    ));
    let next = pending(csv(&papermux, "next")).await;
    assert!(is_overloaded(&immediate(csv(&papermux, "full")).await));
    source.write_all(b"late").unwrap();
    drop(source);
    assert_eq!(watchdog(next).await.unwrap(), "done:next");
    assert_eq!(control.starts(), ["next"]);
}

#[cfg(unix)]
#[laravel::test(app = short_deadline)]
async fn queue_read_and_parse_share_ten_seconds(app: Application) {
    use std::io::Write;
    let (papermux, control) = service(&app).await;
    tokio::time::pause();
    let held = pending(csv(&papermux, "hold-slot")).await;
    control.started("hold-slot").await;
    let path = pipe("cumulative.csv");
    let request = enqueue(papermux.file(&path).markdown()).await;
    advance(4).await;
    control.release("hold-slot");
    watchdog(held).await.unwrap();

    let mut source = writer(&path).await;
    advance(4).await;
    source.write_all(b"hold-parse").unwrap();
    drop(source);
    control.started("hold-parse").await;
    advance(1).await;
    assert!(!request.is_finished());
    advance(2).await;
    let result = watchdog(request).await.unwrap();
    control.release("hold-parse");
    assert!(matches!(result, Err(PaperMuxError::Timeout)), "{result:?}");
    watchdog(csv(&papermux, "after")).await.unwrap();
    assert_eq!(control.starts(), ["hold-slot", "hold-parse", "after"]);
}

// Use one busy blocking thread so submitted closures cannot start until
// the test has advanced the clock. Run the nested runtime off the app's
// async thread and retain the app context for Laravel storage and tasks.
async fn with_one_blocking_thread(test: impl Future<Output = ()> + Send + 'static) {
    let context = laravel::context::Context::current().unwrap();
    tokio::task::spawn_blocking(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap();
        runtime.block_on(context.scope(test));
    })
    .await
    .unwrap();
}

#[laravel::test(app = short_deadline)]
async fn a_parser_queued_on_the_blocking_executor_cannot_start_late(app: Application) {
    let (papermux, control) = service(&app).await;
    with_one_blocking_thread(async move {
        let (release, hold) = std::sync::mpsc::channel();
        let busy = tokio::task::spawn_blocking(move || hold.recv_timeout(WATCHDOG).unwrap());
        let first = pending(csv(&papermux, "queued")).await;
        control.submission().notified().await;
        advance(11).await;
        assert!(matches!(
            immediate(first).await,
            Err(PaperMuxError::Timeout)
        ));
        release.send(()).unwrap();
        busy.await.unwrap();
        assert_eq!(watchdog(csv(&papermux, "next")).await.unwrap(), "done:next");
        assert_eq!(control.starts(), ["next"]);
    })
    .await;
}

#[cfg(target_os = "linux")]
#[laravel::test(app = short_deadline)]
async fn deferred_file_and_disk_reads_never_open_an_expired_document(app: Application) {
    use rustix::fs::inotify;
    let (papermux, control) = service(&app).await;
    let disk = laravel::storage::fake("local").unwrap();
    disk.put("deferred.csv", "unopened").await.unwrap();
    let path = disk.path("deferred.csv").unwrap().unwrap();
    with_one_blocking_thread(async move {
        for source in [papermux.file(&path), papermux.disk("local", "deferred.csv")] {
            let events = inotify::init(inotify::CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&events, &path, inotify::WatchFlags::OPEN).unwrap();
            let (release, hold) = std::sync::mpsc::channel();
            let busy = tokio::task::spawn_blocking(move || hold.recv_timeout(WATCHDOG).unwrap());
            let reading = pending(source.markdown()).await;
            // The other driver submits its parser behind the read.
            let other = pending(
                papermux
                    .bytes(b"queued".as_slice(), InputFormat::Csv)
                    .driver("other")
                    .markdown(),
            )
            .await;
            control.submission().notified().await;
            advance(11).await;
            assert!(matches!(
                immediate(reading).await,
                Err(PaperMuxError::Timeout)
            ));
            assert!(matches!(
                immediate(other).await,
                Err(PaperMuxError::Timeout)
            ));
            release.send(()).unwrap();
            busy.await.unwrap();
            watchdog(csv(&papermux, "next")).await.unwrap();
            assert_eq!(
                rustix::io::read(events, &mut [0u8; 128]),
                Err(rustix::io::Errno::WOULDBLOCK)
            );
        }
        assert_eq!(control.starts(), ["next", "next"]);
    })
    .await;
}

#[laravel::test(app = short_deadline)]
async fn a_timeout_propagates_through_laravel_as_504(app: Application) {
    let (papermux, control) = service(&app).await;
    tokio::time::pause();
    let (response, ()) = tokio::join!(app.get("/slow").into_future(), async {
        control.started("hold-http").await;
        advance(11).await;
    });
    control.release("hold-http");
    response.assert_status(504);
    watchdog(csv(&papermux, "after")).await.unwrap();
}

// Poll the waiter only after both its permit and timer are ready.
#[laravel::test(app = short_deadline)]
async fn expiry_wins_a_race_with_an_available_slot_or_result(app: Application) {
    let (papermux, control) = service(&app).await;
    tokio::time::pause();
    let first = pending(csv(&papermux, "hold-first")).await;
    control.started("hold-first").await;
    let waiter = pending(csv(&papermux, "expired")).await;
    control.release("hold-first");
    // Wait for the first driver to finish, leaving the waiter unpolled.
    watchdog(first).await.unwrap();
    advance(11).await;
    assert!(matches!(
        immediate(waiter).await,
        Err(PaperMuxError::Timeout)
    ));
    let late = pending(csv(&papermux, "ready")).await;
    watchdog(csv(&papermux, "after")).await.unwrap();
    advance(11).await;
    assert!(matches!(immediate(late).await, Err(PaperMuxError::Timeout)));
    assert_eq!(control.starts(), ["hold-first", "ready", "after"]);
}
