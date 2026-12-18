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
    active: AtomicUsize,
    peak: AtomicUsize,
}

impl Default for Control {
    fn default() -> Self {
        Self(Arc::new(State {
            released: Mutex::new(HashSet::new()),
            wake: Condvar::new(),
            started: watch::Sender::new(Vec::new()),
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
        if document.starts_with("fail") {
            return Err(PaperMuxError::InvalidDocument);
        }
        if document.starts_with("panic") {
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
        laravel::task::spawn_blocking(move || control.parse(&document))
            .await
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
    for name in ["gates", "anydoc"] {
        let (problem, message) = boot_problem(slots(name, 2)).await;

        assert_eq!(
            problem,
            ConfigurationProblem::UnknownSlotsDriver { name: name.into() },
            "{name}"
        );
        assert!(message.contains(&format!("`{name}`")), "{message}");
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

/// AnyDoc cannot be held mid-parse, so its two slots are observed through
/// admission: on Laravel's single-threaded test runtime, no extraction's work
/// runs until the test yields, so requests polled back to back fill both
/// slots and all sixteen waiting places, and the next is overloaded.
#[cfg(feature = "anydoc")]
#[laravel::test(app = create)]
async fn anydoc_runs_two_extractions_at_once_with_sixteen_waiting_by_default(app: Application) {
    let (papermux, _control) = service(&app).await;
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
    for n in 0..18 {
        admitted.push(pending(anydoc(n)).await);
    }

    let rejected = immediate(anydoc(18)).await;

    assert!(is_overloaded(&rejected), "{rejected:?}");
    for (n, extraction) in admitted.into_iter().enumerate() {
        let markdown = watchdog(extraction).await.expect("extracts");
        assert!(markdown.contains(&format!("{n}")), "{markdown}");
    }
}
