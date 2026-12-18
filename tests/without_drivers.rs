//! A build without built-in drivers: the application must configure a
//! registered custom driver, and nothing ever reaches the compiled-out
//! AnyDoc driver.

#![cfg(not(feature = "anydoc"))]

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use papermux_laravel::{
    ConfigurationProblem, Driver, Input, InputFormat, PaperMux, PaperMuxError,
    PaperMuxServiceProvider, RegistersDrivers,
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

/// A standard installation: the provider and nothing else.
fn standard() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
}

/// Echoes plain text, so a test can tell it ran.
struct Echo;

impl Driver for Echo {
    type Options = ();

    fn supports(&self, _: InputFormat) -> bool {
        true
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        Ok(String::from_utf8_lossy(input.bytes()).into_owned())
    }
}

/// A custom-only installation with `echo` as its default driver.
fn configure() -> ApplicationBuilder {
    standard()
        .with_env("PAPERMUX_DRIVER", "echo")
        .with_services(|app| {
            app.papermux_drivers().add("echo", Echo);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/extract", extract);
            });
        })
}

fn create() -> Application {
    configure().create()
}

#[laravel::input]
#[validate(anyone)]
struct DocumentUpload {
    #[validate(required)]
    document: UploadedFile,
}

/// Removes the temporary file first: reading it would report it unreadable.
async fn extract(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let extraction = papermux.upload(form.document.clone()).driver("anydoc");
    std::fs::remove_file(form.document.path()).expect("the temporary file is removed");
    let error = extraction
        .markdown()
        .await
        .expect_err("AnyDoc is not compiled in");

    Ok(format!("{error:?}"))
}

#[laravel::test]
async fn without_a_usable_default_driver_the_application_does_not_boot() {
    let error = standard()
        .create()
        .boot()
        .await
        .expect_err("the default `anydoc` driver is not compiled in");

    assert!(
        matches!(
            error.downcast_ref::<PaperMuxError>(),
            Some(PaperMuxError::InvalidConfiguration {
                problem: ConfigurationProblem::UnavailableDefaultDriver { name }
            }) if name == "anydoc"
        ),
        "{error:#}"
    );
    let message = format!("{error:#}");
    assert!(message.contains("not compiled in"), "{message}");
}

#[laravel::test(app = create)]
async fn a_custom_default_driver_works_without_anydoc(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let markdown = papermux
        .file(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/berth-manifest.csv"
        ))
        .markdown()
        .await
        .expect("the custom driver extracts it");

    assert!(markdown.starts_with("Vessel,Berth,Cargo"), "{markdown}");
}

#[laravel::test(app = create)]
async fn selecting_anydoc_never_reads_the_file(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    // A missing file would be reported as missing if it were opened.
    let error = papermux
        .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.docx"))
        .driver("anydoc")
        .markdown()
        .await
        .expect_err("AnyDoc is not compiled in");

    assert!(
        matches!(error, PaperMuxError::DriverUnavailable),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn selecting_anydoc_never_reads_the_upload(app: Application) {
    let response = app
        .post("/extract")
        .attach(
            "document",
            Attachment::from_data(b"PK\x03\x04".as_slice(), "a.docx"),
        )
        .await;

    response.assert_ok();
    assert_eq!(response.text(), "DriverUnavailable");
}

#[laravel::test(app = create)]
async fn selecting_anydoc_never_resolves_the_disk(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    // An undefined disk would be reported unavailable if it were looked up.
    let error = papermux
        .disk("archive", "reports/absent.docx")
        .driver("anydoc")
        .markdown()
        .await
        .expect_err("AnyDoc is not compiled in");

    assert!(
        matches!(error, PaperMuxError::DriverUnavailable),
        "{error:?}"
    );
}
