//! The strict extraction fake, through the public API of real Laravel
//! applications. Runs with and without the `anydoc` feature: nothing here
//! needs a built-in driver, a native library or a document.
//!
//! These tests prove what the fake does, never that a real engine works.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use papermux_laravel::{
    Block, BlockKind, Capability, ConfigurationProblem, Content, Document, Driver,
    ExpectedExtraction, Input, InputFormat, InvalidInputReason, OptionsProblem, Page, PaperMux,
    PaperMuxError, PaperMuxServiceProvider, RegistersDrivers,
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

/// A path nothing ever creates, so any lookup of it would fail.
const MISSING: &str = "storage/app/never-written/q3-report.docx";

#[laravel::test(app = create)]
async fn the_same_missing_file_has_independent_outputs(app: Application) {
    let fake = app.resolve::<PaperMux>().await;
    let file = ExpectedExtraction::file(MISSING);
    let document = Document::new(
        InputFormat::Docx,
        Content::Continuous(vec![Block::new(BlockKind::Paragraph("Report".into()))]),
    );
    fake.returns(file.clone(), "# Report")
        .returns_document(file.clone(), document.clone());
    assert_eq!(fake.file(MISSING).document().await.unwrap(), document);
    fake.assert_extracted(file.clone().document());
    assert!(
        failure(|| {
            fake.assert_extracted(file.clone());
        })
        .contains("output")
    );
    app.get("/report").await.assert_ok().assert_see("Report");
    fake.assert_extracted(file)
        .assert_extracted_count(2)
        .assert_all_extracted();
}

/// A fake-only installation: the provider and its default configuration,
/// whose default `anydoc` driver may not even be compiled in.
fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/report", report);
                route.post("/upload", vanished_upload);
                route.get("/formats", offered_formats);
                route.get("/permit", import_permit);
                route.get("/minutes", minutes);
            });
        })
}

/// The fake-only test application. `#[laravel::test(app = create)]` boots
/// the application before the test body runs, and booting builds the real
/// service, which a fake-only build cannot. So the fake is swapped in here,
/// before boot; a test programs it through `resolve`, or swaps in a fresh
/// one of its own.
fn create() -> Application {
    let app = configure().create();
    app.swap(PaperMux::fake());
    app
}

/// An application consumer that knows nothing about the fake.
async fn report(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux.file(MISSING).markdown().await?)
}

#[laravel::input]
#[validate(anyone)]
struct DocumentUpload {
    #[validate(required)]
    document: UploadedFile,
}

/// Removes the upload's temporary file before asking for Markdown, so any
/// read or metadata lookup of it would fail.
async fn vanished_upload(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let extraction = papermux.upload(form.document.clone());
    std::fs::remove_file(form.document.path()).expect("the temporary file is removed");
    Ok(extraction.markdown().await?)
}

/// Offers users only the formats PaperMux reports it can extract.
async fn offered_formats(papermux: Inject<PaperMux>) -> String {
    InputFormat::ALL
        .iter()
        .filter(|&&format| papermux.supports(format, Capability::Markdown))
        .map(|format| format!("{format:?}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Turns a rejected format into guidance for the user.
async fn import_permit(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    match papermux.file("storage/app/permit.pdf").markdown().await {
        Ok(markdown) => Ok(markdown),
        Err(PaperMuxError::UnsupportedFormat) => Ok("Choose a DOCX file.".to_owned()),
        Err(error) => Err(error.into()),
    }
}

/// Extracts a document nothing programmed.
async fn minutes(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux.file(secret_path()).markdown().await?)
}

/// A driver that counts its calls, so a test can prove no driver ran.
struct Tripwire(Arc<AtomicUsize>);

impl Driver for Tripwire {
    type Options = ();

    fn supports(&self, _: InputFormat) -> bool {
        true
    }

    async fn markdown(&self, _: Input, (): &()) -> Result<String, PaperMuxError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok("driver output".to_owned())
    }
}

#[laravel::test(app = create)]
async fn an_injected_consumer_receives_programmed_markdown_for_a_missing_file(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::file(MISSING), "# Q3 report");

    let response = app.get("/report").await;

    response.assert_ok();
    assert_eq!(response.text(), "# Q3 report");
}

#[laravel::test(app = create)]
async fn a_fake_swapped_before_boot_is_programmed_through_resolution(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    papermux.returns(ExpectedExtraction::file(MISSING), "# Q3 report");

    let response = app.get("/report").await;

    response.assert_ok();
    assert_eq!(response.text(), "# Q3 report");
    papermux.assert_extracted_count(1);
}

#[laravel::test(app = create)]
async fn bytes_are_answered_without_inspecting_their_contents(app: Application) {
    // Not a PDF: a real extraction would reject it as contradicting its format.
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(
        ExpectedExtraction::bytes(b"not a document".as_slice(), InputFormat::Pdf),
        "# Scanned permit",
    );

    let markdown = papermux
        .bytes(b"not a document".as_slice(), InputFormat::Pdf)
        .markdown()
        .await
        .expect("the fake answers");

    assert_eq!(markdown, "# Scanned permit");
}

#[laravel::test(app = create)]
async fn an_upload_is_answered_without_reading_its_temporary_file(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::upload("field-notes.docx"), "# Notes");

    let response = app
        .post("/upload")
        .attach(
            "document",
            Attachment::from_data(b"placeholder".as_slice(), "field-notes.docx"),
        )
        .await;

    response.assert_ok();
    assert_eq!(response.text(), "# Notes");
}

#[laravel::test(app = create)]
async fn a_disk_object_is_answered_without_resolving_the_disk(app: Application) {
    // No `archive` disk is configured: resolving it would fail.
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(
        ExpectedExtraction::disk("archive", "reports/annual.pdf"),
        "# Annual report",
    );

    let markdown = papermux
        .disk("archive", "reports/annual.pdf")
        .markdown()
        .await
        .expect("the fake answers");

    assert_eq!(markdown, "# Annual report");
}

fn with_tripwire(calls: Arc<AtomicUsize>) -> Application {
    configure()
        .with_env("PAPERMUX_DRIVER", "tripwire")
        .with_services(move |app| {
            app.papermux_drivers().add("tripwire", Tripwire(calls));
        })
        .create()
}

#[laravel::test]
async fn the_fake_never_calls_a_registered_driver() {
    let calls = Arc::new(AtomicUsize::new(0));
    let app = with_tripwire(Arc::clone(&calls));
    let papermux = app.swap(PaperMux::fake());
    papermux
        .returns(ExpectedExtraction::file(MISSING), "# Q3 report")
        .returns(
            ExpectedExtraction::bytes(b"a,b".as_slice(), InputFormat::Csv),
            "| a | b |",
        );

    papermux
        .file(MISSING)
        .markdown()
        .await
        .expect("the fake answers");
    papermux
        .bytes(b"a,b".as_slice(), InputFormat::Csv)
        .markdown()
        .await
        .expect("the fake answers");

    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[laravel::test(app = create)]
async fn building_an_extraction_records_nothing_until_markdown_is_awaited(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::file(MISSING), "# Q3");

    let extraction = papermux.file(MISSING);
    drop(extraction.clone());
    papermux.assert_nothing_extracted();

    extraction.markdown().await.expect("the fake answers");
    papermux.assert_extracted(ExpectedExtraction::file(MISSING));
    papermux.assert_extracted_count(1);
}

#[laravel::test(app = create)]
async fn the_default_and_an_overridden_driver_are_told_apart(app: Application) {
    let permit = "storage/app/permits/17.pdf";
    let papermux = app.swap(PaperMux::fake());
    papermux
        .with_driver("scanner", [InputFormat::Pdf])
        .returns(ExpectedExtraction::file(permit), "default output")
        .returns(
            ExpectedExtraction::file(permit).driver("scanner"),
            "scanner output",
        );

    let scanned = papermux.file(permit).driver("scanner").markdown().await;
    let default = papermux.file(permit).markdown().await;

    assert_eq!(scanned.expect("scanner answers"), "scanner output");
    assert_eq!(default.expect("default answers"), "default output");
    papermux
        .assert_extracted(ExpectedExtraction::file(permit).driver("scanner"))
        .assert_extracted(ExpectedExtraction::file(permit))
        .assert_extracted_count(2);
}

#[laravel::test(app = create)]
async fn an_undeclared_driver_is_unknown_as_it_would_be_in_production(app: Application) {
    let papermux = app.swap(PaperMux::fake());

    let error = papermux
        .file(MISSING)
        .driver("scaner")
        .markdown()
        .await
        .expect_err("nothing declares `scaner`");

    assert!(matches!(error, PaperMuxError::UnknownDriver), "{error:?}");
    papermux.assert_extracted(ExpectedExtraction::file(MISSING).driver("scaner"));
}

#[laravel::test(app = create)]
async fn document_support_is_restricted_per_driver_and_format(app: Application) {
    use InputFormat::{Docx, Pdf};
    let fake = app.resolve::<PaperMux>().await;
    fake.supporting([Docx, Pdf])
        .supporting_documents([Docx])
        .with_document_driver("scanner", [Docx, Pdf], [Pdf]);
    let pdf = ExpectedExtraction::disk("missing", "report.pdf");
    let scan = pdf.clone().driver("scanner").document();
    let document = Document::new(
        Pdf,
        Content::Paginated(vec![Page {
            number: 1,
            blocks: vec![Block::new(BlockKind::Text("First page".into()))],
        }]),
    );
    fake.fails(
        scan.clone(),
        PaperMuxError::NeedsOcr {
            pages: vec![1],
            page_count: 1,
        },
    )
    .returns_document(scan.clone(), document.clone());
    assert!(fake.supports(Pdf, Capability::Markdown));
    assert!(!fake.supports(Pdf, Capability::Document));
    assert!(fake.supports(Docx, Capability::Document));
    assert!(
        fake.driver_supports("scanner", Pdf, Capability::Document)
            .unwrap()
    );
    assert!(
        !fake
            .driver_supports("scanner", Docx, Capability::Document)
            .unwrap()
    );
    fake.assert_nothing_extracted();
    let request = || fake.disk("missing", "report.pdf");
    assert!(matches!(
        request().document().await,
        Err(PaperMuxError::UnsupportedCapability)
    ));
    assert!(matches!(
        fake.file("missing.csv").document().await,
        Err(PaperMuxError::UnsupportedFormat)
    ));
    assert!(matches!(
        fake.file(MISSING).driver("scanner").document().await,
        Err(PaperMuxError::UnsupportedCapability)
    ));
    assert!(
        matches!(request().driver("scanner").document().await, Err(PaperMuxError::NeedsOcr { pages, page_count: 1 }) if pages == [1])
    );
    assert_eq!(
        request().driver("scanner").document().await.unwrap(),
        document
    );
    fake.assert_extracted(pdf.document())
        .assert_extracted(scan)
        .assert_extracted_count(5)
        .assert_all_extracted();
}

#[laravel::test(app = create)]
async fn discovery_follows_the_configured_capabilities(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux
        .supporting([InputFormat::Docx, InputFormat::Odt])
        .with_driver("scanner", [InputFormat::Pdf]);

    app.get("/formats").await.assert_ok().assert_see("Docx,Odt");
    assert!(!papermux.supports(InputFormat::Pdf, Capability::Markdown));
    assert!(matches!(
        papermux.driver_supports("scanner", InputFormat::Pdf, Capability::Markdown),
        Ok(true)
    ));
    assert!(matches!(
        papermux.driver_supports("scanner", InputFormat::Docx, Capability::Markdown),
        Ok(false)
    ));
    assert!(matches!(
        papermux.driver_supports("scaner", InputFormat::Pdf, Capability::Markdown),
        Err(PaperMuxError::UnknownDriver)
    ));
    papermux.assert_nothing_extracted();
}

#[laravel::test(app = create)]
async fn discovery_consumes_no_programmed_extraction(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::file(MISSING), "# Q3");

    for _ in 0..3 {
        assert!(papermux.supports(InputFormat::Docx, Capability::Markdown));
    }
    papermux.assert_nothing_extracted();

    let markdown = papermux.file(MISSING).markdown().await;

    assert_eq!(markdown.expect("still programmed"), "# Q3");
}

#[laravel::test(app = create)]
async fn the_application_handles_an_unsupported_format(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.supporting([InputFormat::Docx]);

    let response = app.get("/permit").await;

    response.assert_ok();
    assert_eq!(response.text(), "Choose a DOCX file.");
    papermux.assert_extracted(ExpectedExtraction::file("storage/app/permit.pdf"));
}

#[laravel::test(app = create)]
async fn formats_resolve_as_they_would_before_a_real_read(app: Application) {
    let papermux = app.swap(PaperMux::fake());

    let unknown_extension = papermux.file("storage/app/notes.txt").markdown().await;
    let no_hint = papermux.file("storage/app/objects/8f2c41").markdown().await;

    assert!(
        matches!(unknown_extension, Err(PaperMuxError::UnsupportedFormat)),
        "{unknown_extension:?}"
    );
    assert!(
        matches!(
            no_hint,
            Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatHintMissing
            })
        ),
        "{no_hint:?}"
    );
    papermux.assert_extracted_count(2);
}

#[laravel::test(app = create)]
async fn a_programmed_typed_failure_reaches_the_application(app: Application) {
    let permit = "storage/app/permits/17.pdf";
    let papermux = app.swap(PaperMux::fake());
    papermux.fails(
        ExpectedExtraction::file(permit),
        PaperMuxError::NeedsOcr {
            pages: vec![2, 3],
            page_count: 3,
        },
    );

    let error = papermux
        .file(permit)
        .markdown()
        .await
        .expect_err("programmed to fail");

    assert!(
        matches!(&error, PaperMuxError::NeedsOcr { pages, page_count: 3 } if pages == &[2, 3]),
        "{error:?}"
    );
}

/// `csv-rows` options in the application under test.
#[derive(Debug, Clone, Default, PartialEq)]
struct RowOptions {
    delimiter: Option<char>,
    password: Option<String>,
}

#[laravel::test(app = create)]
async fn options_and_limits_are_part_of_the_expected_request(app: Application) {
    let manifest = "storage/app/manifest.csv";
    let semicolons = RowOptions {
        delimiter: Some(';'),
        password: None,
    };
    let papermux = app.swap(PaperMux::fake());
    papermux
        .with_driver("csv-rows", [InputFormat::Csv])
        .returns(
            ExpectedExtraction::file(manifest)
                .driver("csv-rows")
                .options(semicolons.clone())
                .max_input_bytes(1024),
            "| Vessel | Berth |",
        )
        .fails(
            ExpectedExtraction::file(manifest)
                .driver("csv-rows")
                .options(RowOptions {
                    delimiter: Some('"'),
                    password: None,
                }),
            PaperMuxError::InvalidOptions {
                problem: OptionsProblem::InvalidValue {
                    option: "delimiter",
                },
            },
        );

    let rows = papermux
        .file(manifest)
        .driver("csv-rows")
        .options(semicolons.clone())
        .max_input_bytes(1024)
        .markdown()
        .await;
    let rejected = papermux
        .file(manifest)
        .driver("csv-rows")
        .options(RowOptions {
            delimiter: Some('"'),
            password: None,
        })
        .markdown()
        .await;

    assert_eq!(rows.expect("programmed"), "| Vessel | Berth |");
    assert!(
        matches!(
            rejected,
            Err(PaperMuxError::InvalidOptions {
                problem: OptionsProblem::InvalidValue {
                    option: "delimiter"
                }
            })
        ),
        "{rejected:?}"
    );
    papermux.assert_extracted(
        ExpectedExtraction::file(manifest)
            .driver("csv-rows")
            .options(semicolons)
            .max_input_bytes(1024),
    );
}

/// Synthetic secrets: none may appear in any diagnostic.
const SECRETS: &[&str] = &[
    "private-block-text",
    "private-document-title",
    "sk_live_51HSECRET",
    "tenant-acme",
    "CONFIDENTIAL-DOCUMENT-MARKER",
    "hunter2-password",
    "# Board minutes",
];

fn secret_path() -> String {
    "storage/app/tenant-acme/sk_live_51HSECRET/minutes.docx".to_owned()
}

fn secret_options() -> RowOptions {
    RowOptions {
        delimiter: Some(';'),
        password: Some("hunter2-password".to_owned()),
    }
}

fn assert_secret_free(diagnostic: &str) {
    for secret in SECRETS {
        assert!(
            !diagnostic.contains(secret),
            "leaked {secret:?}: {diagnostic}"
        );
    }
}

fn panic_text(payload: Box<dyn Any + Send>) -> String {
    match payload.downcast::<String>() {
        Ok(message) => *message,
        Err(payload) => payload
            .downcast::<&str>()
            .map(|message| (*message).to_owned())
            .expect("a panic message"),
    }
}

/// The message of the panic `extraction` fails with.
async fn unexpected(extraction: papermux_laravel::Extraction) -> String {
    let error = tokio::spawn(extraction.markdown())
        .await
        .expect_err("the extraction fails the test");
    panic_text(error.into_panic())
}

#[laravel::test]
async fn wrong_outputs_fail_without_consuming_responses_or_exposing_values() {
    let fake = PaperMux::fake();
    let bytes = b"CONFIDENTIAL-DOCUMENT-MARKER";
    let expected = ExpectedExtraction::bytes(bytes, InputFormat::Csv).options(secret_options());
    let mut document = Document::new(
        InputFormat::Csv,
        Content::Continuous(vec![Block::new(BlockKind::Text(
            "private-block-text".into(),
        ))]),
    );
    document.title = Some("private-document-title".into());
    fake.returns_document(expected.clone(), document.clone());
    let request = || {
        fake.bytes(bytes, InputFormat::Csv)
            .options(secret_options())
    };
    assert_secret_free(&format!(
        "{fake:?} {expected:?} {:?} {document:?}",
        request()
    ));
    let message = unexpected(request()).await;
    assert!(message.contains("output (expected Document, got Markdown)"));
    assert_secret_free(&message);
    assert_secret_free(&failure(|| {
        fake.assert_extracted(expected.clone().document());
    }));
    assert_secret_free(&failure(|| {
        fake.assert_all_extracted();
    }));
    assert_eq!(request().document().await.unwrap(), document);

    fake.returns(expected.clone(), "# Board minutes");
    let error = tokio::spawn(request().document()).await.unwrap_err();
    let message = panic_text(error.into_panic());
    assert_secret_free(&message);
    assert!(message.contains("output (expected Markdown, got Document)"));
    assert!(message.contains(".returns_document("));
    assert_eq!(request().markdown().await.unwrap(), "# Board minutes");
    fake.assert_extracted_count(4);
    let dropped = failure(move || drop(fake));
    assert_secret_free(&dropped);
    assert!(dropped.contains("2 unexpected extractions"));
}

#[laravel::test]
async fn an_unprogrammed_extraction_fails_explicitly_instead_of_returning_markdown() {
    let app = create();
    let papermux = app.swap(PaperMux::fake());

    let message = unexpected(papermux.file(secret_path())).await;

    assert!(message.contains("unexpected extraction"), "{message}");
    assert!(
        message.contains("No extractions are programmed"),
        "{message}"
    );
    assert!(message.contains(".returns("), "{message}");
    assert_secret_free(&message);
    papermux.assert_extracted_count(1);
    let dropped = failure(move || drop((papermux, app)));
    assert!(dropped.contains("1 unexpected extraction"), "{dropped}");
}

#[laravel::test]
async fn a_mismatched_extraction_explains_what_differs_without_values() {
    let app = create();
    let papermux = app.swap(PaperMux::fake());
    papermux
        .with_driver("csv-rows", [InputFormat::Csv, InputFormat::Docx])
        .returns(
            ExpectedExtraction::file(secret_path())
                .driver("csv-rows")
                .options(secret_options()),
            "# Board minutes",
        );

    let message = unexpected(papermux.file("storage/app/tenant-acme/other.docx").options(
        RowOptions {
            delimiter: Some(','),
            password: Some("hunter2-password".to_owned()),
        },
    ))
    .await;

    assert!(message.contains("unexpected extraction"), "{message}");
    assert!(message.contains("source location"), "{message}");
    assert!(
        message.contains("driver (expected `csv-rows`, got default)"),
        "{message}"
    );
    assert!(message.contains("options value"), "{message}");
    assert!(message.contains("output: Markdown"), "{message}");
    assert_secret_free(&message);
    let dropped = failure(move || drop((papermux, app)));
    assert!(dropped.contains("1 unexpected extraction"), "{dropped}");
    assert!(
        dropped.contains("1 programmed extraction was never requested"),
        "{dropped}"
    );
    assert_secret_free(&dropped);
}

/// The message `assertion` panics with.
fn failure(assertion: impl FnOnce()) -> String {
    panic_text(catch_unwind(AssertUnwindSafe(assertion)).expect_err("the assertion fails"))
}

#[laravel::test(app = create)]
async fn a_missing_extraction_fails_its_assertion_safely(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(
        ExpectedExtraction::file("storage/app/agenda.docx"),
        "# Agenda",
    );
    papermux
        .file("storage/app/agenda.docx")
        .markdown()
        .await
        .expect("programmed");

    let message = failure(|| {
        papermux
            .assert_extracted(ExpectedExtraction::file(secret_path()).options(secret_options()));
    });

    assert!(
        message.contains("no recorded extraction matches"),
        "{message}"
    );
    assert!(message.contains("source location"), "{message}");
    assert!(
        message.contains("options (expected fake::RowOptions, got none)"),
        "{message}"
    );
    assert_secret_free(&message);
}

#[laravel::test(app = create)]
async fn a_wrong_count_fails_its_assertion(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::file(MISSING), "# Q3");
    papermux.file(MISSING).markdown().await.expect("programmed");

    let count = failure(|| {
        papermux.assert_extracted_count(2);
    });
    let nothing = failure(|| {
        papermux.assert_nothing_extracted();
    });

    assert!(
        count.contains("expected 2 extractions, but 1 was requested"),
        "{count}"
    );
    assert!(
        nothing.contains("expected 0 extractions, but 1 was requested"),
        "{nothing}"
    );
    assert!(nothing.contains("1. file (driver: default"), "{nothing}");
}

#[laravel::test]
async fn an_unused_programmed_extraction_fails_when_the_fake_is_dropped() {
    let app = create();
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::file(secret_path()), "# Board minutes");

    let message = failure(move || drop((papermux, app)));

    assert!(message.contains("never requested"), "{message}");
    assert!(message.contains("1. file (driver: default"), "{message}");
    assert_secret_free(&message);
}

#[laravel::test]
async fn an_unexpected_extraction_the_application_swallowed_still_fails() {
    let app = create();
    let papermux = app.swap(PaperMux::fake());
    app.get("/minutes").await.assert_server_error();

    let message = failure(move || drop((papermux, app)));

    assert!(message.contains("1 unexpected extraction"), "{message}");
    assert_secret_free(&message);
}

#[laravel::test(app = create)]
async fn debug_output_shows_shape_but_no_secrets(app: Application) {
    let expected = ExpectedExtraction::bytes(
        b"CONFIDENTIAL-DOCUMENT-MARKER".as_slice(),
        InputFormat::Docx,
    )
    .driver("csv-rows")
    .options(secret_options());
    let papermux = app.swap(PaperMux::fake());
    papermux
        .with_driver("csv-rows", [InputFormat::Docx])
        .returns(expected.clone(), "# Board minutes");
    let extraction = papermux
        .bytes(
            b"CONFIDENTIAL-DOCUMENT-MARKER".as_slice(),
            InputFormat::Docx,
        )
        .driver("csv-rows")
        .options(secret_options());

    let service = format!("{papermux:?}");
    let expectation = format!("{expected:?}");
    let request = format!("{extraction:?}");

    assert!(service.contains("fake"), "{service}");
    assert!(service.contains("pending: 1"), "{service}");
    assert!(
        expectation.contains("bytes (driver: `csv-rows`, format: Docx"),
        "{expectation}"
    );
    assert!(request.contains("\"csv-rows\""), "{request}");
    for diagnostic in [&service, &expectation, &request] {
        assert_secret_free(diagnostic);
    }
    extraction.markdown().await.expect("programmed");
    let service = format!("{papermux:?}");
    assert!(service.contains("pending: 0, requested: 1"), "{service}");
}

#[laravel::test]
async fn each_application_has_its_own_fake() {
    let first = create();
    let second = create();
    let first_fake = first.swap(PaperMux::fake());
    first_fake.returns(ExpectedExtraction::file(MISSING), "# First");
    let second_fake = second.swap(PaperMux::fake());
    second_fake.returns(ExpectedExtraction::file(MISSING), "# Second");

    let markdown = first.get("/report").await.text();

    assert_eq!(markdown, "# First");
    first_fake.assert_extracted_count(1);
    second_fake.assert_nothing_extracted();
    second
        .get("/report")
        .await
        .assert_ok()
        .assert_see("# Second");
    first_fake.assert_extracted_count(1);
}

#[laravel::test]
async fn faking_one_application_leaves_another_real() {
    let calls = Arc::new(AtomicUsize::new(0));
    let faked = create();
    let real = with_tripwire(Arc::clone(&calls));
    let _fake = faked.swap(PaperMux::fake());

    let markdown = real
        .resolve::<PaperMux>()
        .await
        .bytes(b"a,b".as_slice(), InputFormat::Csv)
        .markdown()
        .await;

    assert_eq!(markdown.expect("the real driver runs"), "driver output");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

fn misconfigured() -> Application {
    configure().with_env("PAPERMUX_DRIVER", "missing").create()
}

#[laravel::test]
async fn an_unfaked_application_is_still_validated_at_boot() {
    let error = misconfigured()
        .boot()
        .await
        .expect_err("`missing` is not registered");

    assert!(
        matches!(
            error.downcast_ref::<PaperMuxError>(),
            Some(PaperMuxError::InvalidConfiguration {
                problem: ConfigurationProblem::UnknownDefaultDriver { name }
            }) if name == "missing"
        ),
        "{error:#}"
    );
}

#[laravel::test]
async fn a_faked_application_boots_without_any_usable_driver() {
    let app = misconfigured();
    let papermux = app.swap(PaperMux::fake());
    papermux.returns(ExpectedExtraction::file(MISSING), "# Q3 report");

    app.boot()
        .await
        .expect("the fake replaces the configured service");

    app.get("/report")
        .await
        .assert_ok()
        .assert_see("# Q3 report");
}

#[laravel::test]
async fn each_programmed_extraction_answers_one_request() {
    let app = create();
    let papermux = app.swap(PaperMux::fake());
    papermux
        .returns(ExpectedExtraction::file(MISSING), "# First")
        .returns(ExpectedExtraction::file(MISSING), "# Second");

    let first = papermux.file(MISSING).markdown().await;
    let second = papermux.file(MISSING).markdown().await;
    let third = unexpected(papermux.file(MISSING)).await;

    assert_eq!(first.expect("programmed"), "# First");
    assert_eq!(second.expect("programmed"), "# Second");
    assert!(third.contains("No extractions are programmed"), "{third}");
    papermux.assert_extracted_count(3);
    failure(move || drop((papermux, app)));
}

#[laravel::test]
async fn a_real_service_explains_that_assertions_need_the_fake() {
    let calls = Arc::new(AtomicUsize::new(0));
    let papermux = with_tripwire(calls).resolve::<PaperMux>().await;

    let message = failure(|| {
        papermux.assert_nothing_extracted();
    });

    assert!(message.contains("app.swap(PaperMux::fake())"), "{message}");
}

#[laravel::test(app = create)]
async fn every_programmed_extraction_can_be_asserted_used(app: Application) {
    let papermux = app.swap(PaperMux::fake());
    papermux
        .returns(ExpectedExtraction::file(MISSING), "# Q3")
        .returns(ExpectedExtraction::file(secret_path()), "# Board minutes");
    papermux.file(MISSING).markdown().await.expect("programmed");

    let message = failure(|| {
        papermux.assert_all_extracted();
    });

    assert!(
        message.contains("1 programmed extraction was never requested"),
        "{message}"
    );
    assert!(message.contains("1. file (driver: default"), "{message}");
    assert_secret_free(&message);
    papermux
        .file(secret_path())
        .markdown()
        .await
        .expect("programmed");
    papermux.assert_all_extracted();
}
