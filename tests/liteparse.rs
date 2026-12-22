#![cfg(feature = "liteparse")]

use laravel::testing::prelude::*;
use papermux_laravel::{Capability, InputFormat, PaperMux, PaperMuxError, PaperMuxServiceProvider};

const LEDGER: &[u8] = include_bytes!("fixtures/tide-ledger.pdf");

/// Document text that must never reach a diagnostic.
const SENTINEL: &str = "SentinelCormorant";

/// One page of a PDF assembled by [`pdf`].
enum Page {
    Blank,
    Text(&'static str),
    /// A page-filling image, as a scanner produces.
    Scan,
    /// An image covering part of an otherwise empty page.
    Figure,
    /// A page-tree entry whose page object does not exist.
    Missing,
}

/// Assembles an uncompressed PDF with a correct cross-reference table.
fn pdf(pages: &[Page]) -> Vec<u8> {
    let kids: String = (0..pages.len())
        .map(|index| match pages[index] {
            Page::Missing => "99999 0 R ".to_owned(),
            _ => format!("{} 0 R ", 5 + index * 2),
        })
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
        "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 \
         /ColorSpace /DeviceGray /Length 4 >>\nstream\n0z0z\nendstream"
            .to_owned(),
    ];
    for (index, page) in pages.iter().enumerate() {
        let content = match page {
            Page::Blank | Page::Missing => String::new(),
            Page::Text(text) => format!("BT /F1 12 Tf 72 700 Td ({text}) Tj ET"),
            Page::Scan => "q 612 0 0 792 0 0 cm /Im1 Do Q".to_owned(),
            Page::Figure => "q 200 0 0 200 100 400 cm /Im1 Do Q".to_owned(),
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents {} 0 R \
             /Resources << /Font << /F1 3 0 R >> /XObject << /Im1 4 0 R >> >> >>",
            6 + index * 2
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut document = "%PDF-1.7\n".to_owned();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(document.len());
        document += &format!("{} 0 obj\n{object}\nendobj\n", index + 1);
    }
    let (start, size) = (document.len(), objects.len() + 1);
    document += &format!("xref\n0 {size}\n0000000000 65535 f \n");
    for offset in offsets {
        document += &format!("{offset:010} 00000 n \n");
    }
    document += &format!("trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    document.into_bytes()
}

/// Extracts Markdown with LiteParse as the application's default.
async fn markdown(document: Vec<u8>) -> Result<String, PaperMuxError> {
    let app = application("liteparse");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    service.bytes(document, InputFormat::Pdf).markdown().await
}

#[laravel::test]
async fn a_blank_pdf_has_no_extractable_text() {
    for pages in [vec![Page::Blank], vec![Page::Blank, Page::Blank]] {
        let count = pages.len();
        let result = markdown(pdf(&pages)).await;
        assert!(
            matches!(result, Err(PaperMuxError::NoExtractableText)),
            "{count} pages: {result:?}"
        );
    }
}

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

#[laravel::test]
async fn marks_that_render_as_nothing_never_succeed_with_empty_markdown() {
    for mark in ["   ", "-"] {
        let result = markdown(pdf(&[Page::Text(mark)])).await;
        assert!(
            matches!(result, Err(PaperMuxError::NoExtractableText)),
            "{mark:?}: {result:?}"
        );
    }
}

#[laravel::test]
async fn a_scanned_permit_has_no_extractable_text_rather_than_needing_ocr() {
    let permit = include_bytes!("fixtures/scanned-permit.pdf");
    let error = markdown(permit.to_vec()).await.unwrap_err();
    assert!(
        matches!(error, PaperMuxError::NoExtractableText),
        "{error:?}"
    );
    assert_eq!(error.to_string(), "The document has no extractable text.");
}

#[cfg(feature = "anydoc")]
#[laravel::test]
async fn a_scanned_permit_needs_ocr_with_anydoc_but_has_no_text_with_liteparse() {
    let app = application("anydoc");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    let permit = || {
        service.bytes(
            include_bytes!("fixtures/scanned-permit.pdf"),
            InputFormat::Pdf,
        )
    };

    let anydoc = permit().markdown().await;
    let liteparse = permit().driver("liteparse").markdown().await;

    assert!(
        matches!(&anydoc, Err(PaperMuxError::NeedsOcr { pages, page_count: 1 }) if pages == &[1]),
        "{anydoc:?}"
    );
    assert!(
        matches!(liteparse, Err(PaperMuxError::NoExtractableText)),
        "{liteparse:?}"
    );
}

#[laravel::test]
async fn a_mixed_pdf_returns_only_the_text_of_its_text_pages() {
    let document = pdf(&[
        Page::Scan,
        Page::Text("Alpha tern"),
        Page::Blank,
        Page::Figure,
        Page::Text("Omega gull"),
        Page::Scan,
    ]);
    assert_eq!(
        markdown(document).await.unwrap(),
        "Alpha tern\n\nOmega gull"
    );
}

#[laravel::test]
async fn text_repeated_on_every_page_is_kept() {
    let document = pdf(&[const { Page::Text("Harbour closed") }; 4]);
    let markdown = markdown(document).await.unwrap();
    assert_eq!(markdown.matches("Harbour closed").count(), 4, "{markdown}");
}

#[laravel::test]
async fn a_page_that_fails_to_load_fails_the_whole_extraction() {
    for pages in [
        [
            Page::Text(SENTINEL),
            Page::Missing,
            Page::Text("Omega gull"),
        ],
        // Not mistaken for a document without text.
        [Page::Blank, Page::Blank, Page::Missing],
    ] {
        assert_failed(markdown(pdf(&pages)).await);
    }
}

#[laravel::test]
async fn a_pdf_without_pages_is_not_a_complete_extraction() {
    assert_failed(markdown(pdf(&[])).await);
}

#[laravel::test]
async fn a_pdf_at_the_engine_page_cap_is_complete() {
    let mut pages: Vec<_> = (0..999).map(|_| Page::Blank).collect();
    pages.push(Page::Text("Thousandth tern"));
    assert_eq!(markdown(pdf(&pages)).await.unwrap(), "Thousandth tern");
}

#[laravel::test]
async fn a_pdf_beyond_the_engine_page_cap_is_rejected_rather_than_truncated() {
    let with_text: Vec<_> = (0..1001).map(|_| Page::Text(SENTINEL)).collect();
    assert_failed(markdown(pdf(&with_text)).await);

    // The dropped page is the only one with text, so the pages that were
    // processed look like a document without any.
    let mut text_last: Vec<_> = (0..1000).map(|_| Page::Blank).collect();
    text_last.push(Page::Text(SENTINEL));
    assert_failed(markdown(pdf(&text_last)).await);
}

#[laravel::test]
async fn malformed_and_encrypted_pdfs_are_invalid_documents() {
    let sealed = include_bytes!("fixtures/sealed-log.pdf").to_vec();
    let garbage = format!("%PDF-1.7\n{SENTINEL}\n").into_bytes();
    let mut truncated = pdf(&[Page::Text(SENTINEL)]);
    truncated.truncate(truncated.len() / 2);
    // An encryption scheme the engine does not implement.
    let unsupported = String::from_utf8(pdf(&[Page::Text(SENTINEL)]))
        .unwrap()
        .replace(
            "/Root 1 0 R",
            &format!("/Root 1 0 R /Encrypt << /Filter /{SENTINEL} /V 1 >>"),
        )
        .into_bytes();
    for (name, document) in [
        ("encrypted", sealed),
        ("garbage", garbage),
        ("truncated", truncated),
        ("unsupported encryption", unsupported),
    ] {
        let error = markdown(document).await.unwrap_err();
        assert!(
            matches!(error, PaperMuxError::InvalidDocument),
            "{name}: {error:?}"
        );
        assert_sanitized(&error);
    }
}

#[laravel::test]
async fn a_late_parse_times_out_and_keeps_its_slot_until_it_ends() {
    let app = configure("liteparse")
        .with_env("PAPERMUX_TIMEOUT_SECONDS", "1")
        .with_env("PAPERMUX_MAX_WAITING", "0")
        .create();
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    let extract = || service.bytes(LEDGER, InputFormat::Pdf).markdown();

    // PDFium admits one user per process, so holding it stalls the parse.
    let (acquired, held) = std::sync::mpsc::channel();
    let (release, released) = std::sync::mpsc::channel::<()>();
    let holder = std::thread::spawn(move || {
        let _pdfium = liteparse_pdfium::Library::try_init().unwrap();
        acquired.send(()).unwrap();
        let _ = released.recv();
    });
    tokio::task::spawn_blocking(move || held.recv().unwrap())
        .await
        .unwrap();

    let late = extract().await;
    let rejected = extract().await;
    drop(release);
    holder.join().unwrap();

    assert!(matches!(late, Err(PaperMuxError::Timeout)), "{late:?}");
    assert!(
        matches!(rejected, Err(PaperMuxError::Overloaded)),
        "{rejected:?}"
    );
    // The abandoned parse ends and gives its slot back.
    for _ in 0..500 {
        match extract().await {
            Err(PaperMuxError::Overloaded | PaperMuxError::Timeout) => {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            recovered => return assert_ledger(&recovered.unwrap()),
        }
    }
    panic!("the slot was never released");
}

fn assert_failed(result: Result<String, PaperMuxError>) {
    let error = result.unwrap_err();
    assert!(
        matches!(error, PaperMuxError::ExtractionFailed),
        "{error:?}"
    );
    assert_sanitized(&error);
}

/// Neither the document's contents nor the engine's own messages show.
fn assert_sanitized(error: &PaperMuxError) {
    use std::error::Error;
    let diagnostics = format!("{error} {error:?} {error:#?}").to_lowercase();
    for leaked in [
        &SENTINEL.to_lowercase(),
        "pdf",
        "password",
        "security",
        "page",
    ] {
        assert!(!diagnostics.contains(leaked), "{diagnostics}");
    }
    assert!(error.source().is_none());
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
    configure(driver).create()
}

fn configure(driver: &'static str) -> laravel::foundation::ApplicationBuilder {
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
