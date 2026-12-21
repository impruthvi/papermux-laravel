#![cfg(feature = "liteparse")]

use laravel::testing::prelude::*;
use papermux_laravel::{Capability, InputFormat, PaperMux, PaperMuxError, PaperMuxServiceProvider};

const LEDGER: &[u8] = include_bytes!("fixtures/tide-ledger.pdf");

#[laravel::test]
async fn a_liteparse_default_separates_the_crew_list_from_the_watch_table() {
    let app = application("liteparse");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    assert!(service.supports(InputFormat::Pdf, Capability::Markdown));
    let markdown = service
        .bytes(LEDGER, InputFormat::Pdf)
        .max_input_bytes(LEDGER.len() as u64)
        .markdown()
        .await
        .unwrap();
    assert_ledger(&markdown);
}

fn assert_ledger(markdown: &str) {
    let mut lines = markdown.lines().map(str::trim);
    for member in ["Saltmarsh lookout", "Driftwood cartographer"] {
        assert!(
            lines.any(|line| line.starts_with(['-', '*', '+']) && line.contains(member)),
            "{markdown}"
        );
    }
    fn cells(line: &str) -> impl Iterator<Item = &str> {
        line.trim_matches('|').split('|').map(str::trim)
    }
    assert!(
        lines.any(|line| cells(line).eq(["Watch", "Swell"])),
        "{markdown}"
    );
    let separator = lines.next().expect("Markdown table delimiter");
    assert!(
        cells(separator)
            .map(|cell| cell.trim_matches(':'))
            .map(|cell| cell.len() >= 3 && cell.bytes().all(|byte| byte == b'-'))
            .eq([true, true]),
        "{markdown}"
    );
    for row in [["Morning", "1.4 m"], ["Evening", "2.1 m"]] {
        assert!(
            cells(lines.next().expect("watch row")).eq(row),
            "{markdown}"
        );
    }
}

#[cfg(feature = "anydoc")]
#[laravel::test]
async fn a_liteparse_override_leaves_anydoc_as_default() {
    let app = application("anydoc");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    let markdown = service
        .file(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/tide-ledger.pdf"
        ))
        .driver("liteparse")
        .markdown()
        .await
        .unwrap();
    assert_ledger(&markdown);
    assert!(service.supports(InputFormat::Docx, Capability::Markdown));
}

#[cfg(feature = "anydoc")]
#[laravel::test]
#[ignore = "run in a separate process without PDFium on any loader path"]
async fn missing_pdfium_only_affects_explicit_liteparse_use() {
    let app = application("anydoc");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    assert!(matches!(
        service.driver_supports("liteparse", InputFormat::Pdf, Capability::Markdown),
        Ok(true)
    ));
    let oversized = service
        .bytes(LEDGER, InputFormat::Pdf)
        .driver("liteparse")
        .max_input_bytes(1)
        .markdown()
        .await;
    assert!(matches!(
        oversized,
        Err(PaperMuxError::InputTooLarge { limit: 1 })
    ));
    let error = service
        .bytes(LEDGER, InputFormat::Pdf)
        .driver("liteparse")
        .markdown()
        .await
        .unwrap_err();
    assert!(
        matches!(error, PaperMuxError::DriverUnavailable),
        "{error:?}"
    );
    assert!(error.to_string().contains("PDFIUM_LIB_PATH"));
    assert!(
        service
            .bytes(LEDGER, InputFormat::Pdf)
            .markdown()
            .await
            .unwrap()
            .contains("copper buoy")
    );
}

fn application(driver: &'static str) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("PAPERMUX_DRIVER", driver)
        .with_env("PAPERMUX_MAX_INPUT_BYTES", "26214400")
        .with_env("PAPERMUX_TIMEOUT_SECONDS", "60")
        .with_env("PAPERMUX_ANYDOC_SLOTS", "2")
        .with_env("PAPERMUX_MAX_WAITING", "16")
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .create()
}

#[laravel::test]
#[ignore = "run in a separate process without PDFium on any loader path"]
async fn missing_pdfium_prevents_a_liteparse_default_from_booting() {
    let error = application("liteparse")
        .boot()
        .await
        .expect_err("PDFium is absent");
    assert!(
        matches!(
            error.downcast_ref::<PaperMuxError>(),
            Some(PaperMuxError::DriverUnavailable)
        ),
        "{error:#}"
    );
    assert!(format!("{error:#}").contains("PDFIUM_LIB_PATH"));
}
