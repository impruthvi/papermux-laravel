#![cfg(feature = "anydoc")]

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use papermux_laravel::{PaperMux, PaperMuxError, PaperMuxServiceProvider};

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/field-notes", field_notes);
            });
        })
}

fn create() -> Application {
    configure().create()
}

async fn field_notes(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .file(fixture("field-notes.docx"))
        .markdown()
        .await?)
}

#[laravel::test(app = create)]
async fn a_handler_extracts_markdown_from_a_local_docx(app: Application) {
    let response = app.get("/field-notes").await;

    response.assert_ok();

    let markdown = response.text();

    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
    assert!(markdown.contains("## Supplies Checked"), "{markdown}");
    assert!(markdown.contains("**quartzite tide marker**"), "{markdown}");
    assert!(markdown.contains("*northern jetty*"), "{markdown}");
    assert!(markdown.contains("- Brass lamp wicks"), "{markdown}");
    assert!(markdown.contains("- Kelp-dyed signal flags"), "{markdown}");
    assert!(markdown.contains("| 1012 hPa | 1007 hPa |"), "{markdown}");
    assert!(markdown.contains("End of shift."), "{markdown}");
}

#[laravel::test(app = create)]
async fn a_missing_local_file_is_a_typed_error(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .file(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/missing.docx"
        ))
        .markdown()
        .await
        .expect_err("a missing file cannot be extracted");

    assert!(
        matches!(
            error,
            PaperMuxError::SourceUnreadable {
                kind: std::io::ErrorKind::NotFound
            }
        ),
        "{error:?}"
    );
}
