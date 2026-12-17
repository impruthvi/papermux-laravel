#![cfg(not(feature = "anydoc"))]

use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use papermux_laravel::{PaperMux, PaperMuxError, PaperMuxServiceProvider};

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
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
