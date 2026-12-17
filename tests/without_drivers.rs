#![cfg(not(feature = "anydoc"))]

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use papermux_laravel::{PaperMux, PaperMuxError, PaperMuxServiceProvider};

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/extract", extract);
            });
        })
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
    let extraction = papermux.upload(form.document.clone());
    std::fs::remove_file(form.document.path()).expect("the temporary file is removed");
    let error = extraction
        .markdown()
        .await
        .expect_err("no driver can extract it");

    Ok(format!("{error:?}"))
}

fn create() -> Application {
    configure().create()
}

#[laravel::test(app = create)]
async fn without_a_driver_the_source_is_never_read(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    // A missing file would be reported as missing if it were opened.
    let error = papermux
        .file(concat!(env!("CARGO_TARGET_TMPDIR"), "/absent.docx"))
        .markdown()
        .await
        .expect_err("no driver can extract it");

    assert!(
        matches!(error, PaperMuxError::DriverUnavailable),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn without_a_driver_an_upload_is_never_read(app: Application) {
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
async fn without_a_driver_no_disk_is_resolved(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    // An undefined disk would be reported unavailable if it were looked up.
    let error = papermux
        .disk("archive", "reports/absent.docx")
        .markdown()
        .await
        .expect_err("no driver can extract it");

    assert!(
        matches!(error, PaperMuxError::DriverUnavailable),
        "{error:?}"
    );
}
