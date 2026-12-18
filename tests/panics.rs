//! Unwinding parser panics become typed extraction failures, and nothing
//! sensitive reaches a diagnostic PaperMux controls. Runs with and without
//! the `anydoc` feature, so custom-only installations are covered.
//!
//! The panics here run through Rust's global panic hook, which these tests
//! leave untouched: the default hook prints each payload to the test's
//! captured stderr before PaperMux recovers. That output belongs to the host,
//! not PaperMux, so assertions cover errors, error chains, Laravel responses,
//! Laravel's error reports and `Debug` output instead.

use std::sync::{Arc, Mutex};

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::routing::Params;
use laravel::testing::prelude::*;
use papermux_laravel::{
    Driver, Input, InputFormat, PaperMux, PaperMuxError, PaperMuxServiceProvider, RegistersDrivers,
};

/// PaperMux's documented defaults, pinned so ambient `PAPERMUX_*` variables
/// cannot change what a test observes. Later `with_env` calls override them.
const PAPERMUX_DEFAULTS: [(&str, &str); 5] = [
    ("PAPERMUX_DRIVER", "anydoc"),
    ("PAPERMUX_MAX_INPUT_BYTES", "26214400"),
    ("PAPERMUX_TIMEOUT_SECONDS", "60"),
    ("PAPERMUX_ANYDOC_SLOTS", "2"),
    ("PAPERMUX_MAX_WAITING", "16"),
];

/// A synthetic credential, unique to these tests.
const CREDENTIAL: &str = "pmx_live_CANARY_7f3a91c2";

/// A synthetic marker for document contents, unique to these tests.
const DOCUMENT: &str = "DOCUMENT-CANARY-5e8b04";

/// Panics with a payload quoting its credential and the document whenever
/// the document asks it to, and otherwise lists the document's rows.
struct Fragile {
    api_key: String,
}

impl Driver for Fragile {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        let text = String::from_utf8_lossy(input.bytes()).into_owned();
        if text.contains("panic") {
            panic!("engine crashed with key {} on {text}", self.api_key);
        }
        Ok(text.lines().map(|row| format!("- {row}\n")).collect())
    }
}

/// A panic payload that is not a string, quoting a credential in its
/// `Debug` output.
#[derive(Debug)]
#[expect(dead_code, reason = "only a panic hook would print the payload")]
struct EngineState {
    authorization: String,
}

/// Panics in a way chosen by the document: after awaiting once, on a
/// blocking thread, or with a payload that is not a string. Or fails the
/// ordinary way, as an engine reporting a damaged or scanned document would.
struct Hazard;

impl Driver for Hazard {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        let text = String::from_utf8_lossy(input.bytes()).into_owned();
        if text.starts_with("later") {
            // Suspends once, so the panic happens on a later poll.
            tokio::task::yield_now().await;
            panic!("engine crashed on {text}");
        }
        if text.starts_with("blocking") {
            // The recommended way to surface a blocking-thread panic.
            return laravel::task::spawn_blocking(move || -> Result<String, PaperMuxError> {
                panic!("engine crashed on {text}")
            })
            .await
            .unwrap_or_else(|error| match error.try_into_panic() {
                Ok(payload) => std::panic::resume_unwind(payload),
                Err(_) => Err(PaperMuxError::ExtractionFailed),
            });
        }
        if text.starts_with("any") {
            std::panic::panic_any(EngineState {
                authorization: format!("Bearer {CREDENTIAL} {text}"),
            });
        }
        if text.starts_with("damaged") {
            return Err(PaperMuxError::InvalidDocument);
        }
        if text.starts_with("scanned") {
            return Err(PaperMuxError::NeedsOcr {
                pages: vec![2],
                page_count: 3,
            });
        }
        Ok(text)
    }
}

/// Panics while checking its options, before any extraction starts.
struct Picky;

impl Driver for Picky {
    type Options = u8;

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    fn validate(&self, _: &u8, _: InputFormat) -> Result<(), papermux_laravel::OptionsProblem> {
        panic!("validation bug, not a parser panic")
    }

    async fn markdown(&self, input: Input, _: &u8) -> Result<String, PaperMuxError> {
        Ok(String::from_utf8_lossy(input.bytes()).into_owned())
    }
}

/// Panics before it returns a future at all.
struct Eager;

impl Driver for Eager {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Csv
    }

    #[expect(
        unreachable_code,
        reason = "the driver panics before building its future"
    )]
    fn markdown(
        &self,
        _: Input,
        (): &(),
    ) -> impl Future<Output = Result<String, PaperMuxError>> + Send {
        panic!("engine refused key {CREDENTIAL}");
        std::future::ready(Ok(String::new()))
    }
}

/// Everything Laravel's error handler reported in one application: each
/// failure's message, `Debug` output and source chain, as a log or reporter
/// would see them.
#[derive(Clone, Default)]
struct Reports(Arc<Mutex<Vec<String>>>);

impl Reports {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().expect("not poisoned"))
    }
}

/// Answers each failure a handler can tell apart by matching on its variant,
/// never its message.
async fn classify(
    papermux: Inject<PaperMux>,
    Params(case): Params<String>,
) -> laravel::Result<String> {
    let csv = |text: &str| papermux.bytes(text.as_bytes().to_vec(), InputFormat::Csv);
    let extraction = match case.as_str() {
        "panicked" => papermux.bytes(panicking_document(), InputFormat::Csv),
        "damaged" => csv("damaged").driver("hazard"),
        "scanned" => csv("scanned").driver("hazard"),
        "unknown-driver" => csv("rows").driver("missing"),
        "missing-source" => papermux.file("storage/app/papermux-no-such-file.csv"),
        "mismatched-input" => papermux.bytes(b"%PDF-1.7\n".to_vec(), InputFormat::Csv),
        "unsupported-format" => papermux.bytes(b"%PDF-1.7\n".to_vec(), InputFormat::Pdf),
        "invalid-options" => csv("rows").options(CREDENTIAL.to_owned()),
        _ => csv("tide,height"),
    };
    Ok(match extraction.markdown().await {
        Ok(markdown) => markdown,
        Err(PaperMuxError::ParserPanicked) => "parser panicked".to_owned(),
        Err(PaperMuxError::InvalidDocument) => "invalid document".to_owned(),
        Err(PaperMuxError::NeedsOcr { pages, .. }) => format!("needs OCR on {pages:?}"),
        Err(PaperMuxError::UnknownDriver) => "unknown driver".to_owned(),
        Err(PaperMuxError::SourceMissing) => "missing source".to_owned(),
        Err(PaperMuxError::InvalidInput { .. }) => "invalid input".to_owned(),
        Err(PaperMuxError::UnsupportedFormat) => "unsupported format".to_owned(),
        Err(PaperMuxError::InvalidOptions { .. }) => "invalid options".to_owned(),
        Err(error) => return Err(error.into()),
    })
}

/// Leaves a panicked extraction to Laravel's error handler.
async fn propagate(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(panicking_document(), InputFormat::Csv)
        .markdown()
        .await?)
}

fn configure() -> ApplicationBuilder {
    let reports = Reports::default();
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_env("PAPERMUX_DRIVER", "fragile")
        .with_errors({
            let reports = reports.clone();
            move |errors, _| {
                errors.report_all(move |error| {
                    let mut seen = vec![error.to_string(), format!("{error:?}")];
                    for cause in error.chain() {
                        seen.push(cause.to_string());
                        seen.push(format!("{cause:?}"));
                    }
                    reports.0.lock().expect("not poisoned").extend(seen);
                });
            }
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/classify/{case}", classify);
                route.get("/propagate", propagate);
            });
        })
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_services(|app| {
            app.papermux_drivers()
                .add(
                    "fragile",
                    Fragile {
                        api_key: CREDENTIAL.to_owned(),
                    },
                )
                .add("hazard", Hazard)
                .add("eager", Eager)
                .add("picky", Picky);
            app.instance(reports);
        })
}

fn create() -> Application {
    configure().create()
}

/// A CSV document that makes `fragile` panic.
fn panicking_document() -> Vec<u8> {
    format!("panic,{DOCUMENT}\n").into_bytes()
}

#[laravel::test(app = create)]
async fn a_panicking_driver_fails_with_parser_panicked(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .bytes(panicking_document(), InputFormat::Csv)
        .markdown()
        .await
        .expect_err("the driver panicked");

    assert!(matches!(error, PaperMuxError::ParserPanicked), "{error:?}");
}

#[laravel::test(app = create)]
async fn the_application_extracts_again_after_a_driver_panics(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    papermux
        .bytes(panicking_document(), InputFormat::Csv)
        .markdown()
        .await
        .expect_err("the driver panicked");

    // The same service and driver, and a freshly resolved service.
    let again = papermux
        .bytes(b"tide,height\n".as_slice(), InputFormat::Csv)
        .markdown()
        .await;
    let resolved = app
        .resolve::<PaperMux>()
        .await
        .bytes(b"lamp,wick\n".as_slice(), InputFormat::Csv)
        .markdown()
        .await;

    assert_eq!(again.expect("extracts after a panic"), "- tide,height\n");
    assert_eq!(resolved.expect("extracts after a panic"), "- lamp,wick\n");
}

/// Extracts `document` with the named driver.
async fn extract(
    app: &Application,
    driver: &str,
    document: String,
) -> Result<String, PaperMuxError> {
    app.resolve::<PaperMux>()
        .await
        .bytes(document.into_bytes(), InputFormat::Csv)
        .driver(driver)
        .markdown()
        .await
}

#[laravel::test(app = create)]
async fn a_panic_after_the_driver_awaits_is_parser_panicked(app: Application) {
    let error = extract(&app, "hazard", format!("later,{DOCUMENT}")).await;

    assert!(
        matches!(error, Err(PaperMuxError::ParserPanicked)),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn a_panic_before_the_driver_returns_a_future_is_parser_panicked(app: Application) {
    let error = extract(&app, "eager", format!("rows,{DOCUMENT}")).await;

    assert!(
        matches!(error, Err(PaperMuxError::ParserPanicked)),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn a_blocking_thread_panic_the_driver_resumes_is_parser_panicked(app: Application) {
    let error = extract(&app, "hazard", format!("blocking,{DOCUMENT}")).await;

    assert!(
        matches!(error, Err(PaperMuxError::ParserPanicked)),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn a_panic_with_a_payload_that_is_not_a_string_is_parser_panicked(app: Application) {
    let error = extract(&app, "hazard", format!("any,{DOCUMENT}")).await;

    assert!(
        matches!(error, Err(PaperMuxError::ParserPanicked)),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn handlers_tell_failures_apart_by_variant(app: Application) {
    let mut answers = Vec::new();
    for case in [
        "panicked",
        "damaged",
        "scanned",
        "unknown-driver",
        "missing-source",
        "mismatched-input",
        "unsupported-format",
        "invalid-options",
        "succeeds",
    ] {
        let response = app.get(format!("/classify/{case}")).await;
        response.assert_ok();
        answers.push((case, response.text()));
    }

    assert_eq!(
        answers,
        [
            ("panicked", "parser panicked".to_owned()),
            ("damaged", "invalid document".to_owned()),
            ("scanned", "needs OCR on [2]".to_owned()),
            ("unknown-driver", "unknown driver".to_owned()),
            ("missing-source", "missing source".to_owned()),
            ("mismatched-input", "invalid input".to_owned()),
            ("unsupported-format", "unsupported format".to_owned()),
            ("invalid-options", "invalid options".to_owned()),
            ("succeeds", "- tide,height\n".to_owned()),
        ]
    );
}

fn create_debugging() -> Application {
    configure().with_env("APP_DEBUG", "true").create()
}

fn create_quiet() -> Application {
    configure().with_env("APP_DEBUG", "false").create()
}

/// Asserts no synthetic secret appears in any diagnostic.
#[track_caller]
fn assert_redacted<'a>(diagnostics: impl IntoIterator<Item = &'a str>) {
    for diagnostic in diagnostics {
        for secret in [CREDENTIAL, DOCUMENT] {
            assert!(
                !diagnostic.contains(secret),
                "`{secret}` leaked into: {diagnostic}"
            );
        }
    }
}

/// Requests `/propagate` as a browser and as a JSON client, asserting both
/// are server errors, and returns their bodies.
async fn propagated(app: &Application) -> [String; 2] {
    let page = app.get("/propagate").await;
    page.assert_status(500).assert_reported::<PaperMuxError>();
    let json = app
        .get("/propagate")
        .header("accept", "application/json")
        .await;
    json.assert_status(500).assert_reported::<PaperMuxError>();
    [page.text(), json.text()]
}

#[laravel::test(app = create_quiet)]
async fn a_propagated_panic_is_a_server_error_without_secrets(app: Application) {
    let bodies = propagated(&app).await;
    let reports = app.resolve::<Reports>().await.take();

    assert_redacted(bodies.iter().map(String::as_str));
    assert_redacted(reports.iter().map(String::as_str));
    assert!(
        reports
            .iter()
            .any(|report| report.contains("The extraction driver failed unexpectedly.")),
        "{reports:?}"
    );
}

#[laravel::test(app = create_debugging)]
async fn the_debug_page_for_a_panic_shows_no_secrets(app: Application) {
    let bodies = propagated(&app).await;
    let reports = app.resolve::<Reports>().await.take();

    assert_redacted(bodies.iter().map(String::as_str));
    assert_redacted(reports.iter().map(String::as_str));
    assert!(
        bodies
            .iter()
            .all(|body| body.contains("The extraction driver failed unexpectedly.")),
        "the debug page and JSON explain the failure: {bodies:?}"
    );
}

/// Every diagnostic an error offers: its message, `Debug` output and source
/// chain, directly and once converted into a Laravel error.
fn diagnostics(error: PaperMuxError) -> Vec<String> {
    let mut seen = vec![error.to_string(), format!("{error:?}")];
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        seen.push(cause.to_string());
        seen.push(format!("{cause:?}"));
        source = cause.source();
    }
    let error = laravel::Error::from(error);
    seen.push(error.to_string());
    seen.push(format!("{error:?}"));
    seen.extend(error.chain().map(|cause| format!("{cause} {cause:?}")));
    seen
}

#[laravel::test(app = create)]
async fn panic_errors_carry_no_payload(app: Application) {
    for (driver, document) in [
        (
            "fragile",
            String::from_utf8(panicking_document()).expect("UTF-8"),
        ),
        ("hazard", format!("later,{DOCUMENT}")),
        ("hazard", format!("blocking,{DOCUMENT}")),
        ("hazard", format!("any,{DOCUMENT}")),
        ("eager", format!("rows,{DOCUMENT}")),
    ] {
        let error = extract(&app, driver, document)
            .await
            .expect_err("the driver panicked");
        assert!(std::error::Error::source(&error).is_none(), "{error:?}");

        let seen = diagnostics(error);

        assert_redacted(seen.iter().map(String::as_str));
        assert!(
            seen.iter().all(|diagnostic| !diagnostic.contains("engine")),
            "{seen:?}"
        );
    }
}

/// Options carrying a credential, as a driver for a hosted engine might take.
#[derive(Debug, Default)]
struct HostedOptions {
    #[expect(dead_code, reason = "only `Debug` output of the options would read it")]
    api_key: String,
}

#[laravel::test(app = create)]
async fn service_registry_request_and_input_debug_output_shows_no_secrets(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let drivers = app.resolve::<papermux_laravel::Drivers>().await;
    let extraction = papermux
        .file(format!("storage/app/{DOCUMENT}.csv"))
        .driver("fragile")
        .options(HostedOptions {
            api_key: CREDENTIAL.to_owned(),
        });
    let bytes = papermux.bytes(panicking_document(), InputFormat::Csv);
    let input = Input::new(panicking_document(), InputFormat::Csv);
    let config = app
        .config()
        .section::<papermux_laravel::PaperMuxConfig>()
        .clone();

    let seen = [
        format!("{papermux:?}"),
        format!("{drivers:?}"),
        format!("{extraction:?}"),
        format!("{bytes:?}"),
        format!("{input:?}"),
        format!("{config:?}"),
    ];

    assert_redacted(seen.iter().map(String::as_str));
}

/// The built-in driver's engine messages can quote the document, so only its
/// typed failure is kept.
#[cfg(feature = "anydoc")]
#[laravel::test(app = create)]
async fn built_in_engine_failures_keep_no_upstream_message(app: Application) {
    // A ZIP local file header followed by document text, which AnyDoc
    // rejects as a damaged DOCX.
    let damaged = [b"PK\x03\x04".as_slice(), DOCUMENT.as_bytes()].concat();

    let error = app
        .resolve::<PaperMux>()
        .await
        .bytes(damaged, InputFormat::Docx)
        .driver("anydoc")
        .markdown()
        .await
        .expect_err("the document is damaged");

    assert!(matches!(error, PaperMuxError::InvalidDocument), "{error:?}");
    assert_redacted(diagnostics(error).iter().map(String::as_str));
}

#[laravel::test(app = create)]
async fn panics_outside_the_driver_extraction_are_not_converted(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let outcome = laravel::task::spawn(async move {
        papermux
            .bytes(b"rows".as_slice(), InputFormat::Csv)
            .driver("picky")
            .options(1_u8)
            .markdown()
            .await
    })
    .await;

    assert!(
        outcome.as_ref().is_err_and(|error| error.is_panic()),
        "the panic unwinds instead of becoming an error: {outcome:?}"
    );
}
