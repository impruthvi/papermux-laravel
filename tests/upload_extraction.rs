#![cfg(feature = "anydoc")]

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::http::middleware::LimitUploads;
use laravel::testing::prelude::*;
use laravel::validation::Valid;
use papermux_laravel::{InputFormat, PaperMux, PaperMuxError, PaperMuxServiceProvider};

/// PaperMux's documented defaults, pinned so ambient `PAPERMUX_*` variables
/// cannot change what a test observes. Later `with_env` calls override them.
const PAPERMUX_DEFAULTS: [(&str, &str); 5] = [
    ("PAPERMUX_DRIVER", "anydoc"),
    ("PAPERMUX_MAX_INPUT_BYTES", "26214400"),
    ("PAPERMUX_TIMEOUT_SECONDS", "60"),
    ("PAPERMUX_ANYDOC_SLOTS", "2"),
    ("PAPERMUX_MAX_WAITING", "16"),
];

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/extract", extract);
                route.post("/deferred", deferred);
                route.post("/vanished", vanished);
                route.post("/try", try_extract);
                route.post("/try-docx", try_extract_docx);
                route.post("/grown", grown);
                route.post("/diagnostics", diagnostics);
                route.post("/lifetime", lifetime);
                // Laravel's own multipart limit (16 MiB by default) is an HTTP
                // limit, separate from PaperMux's; raise it above PaperMux's
                // ceiling so PaperMux's check is what an upload meets.
                route
                    .post("/large", try_extract)
                    .middleware(LimitUploads::megabytes(26));
                route
                    .post("/large-status", extract)
                    .middleware(LimitUploads::megabytes(26));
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
    /// A stricter input size limit for this extraction, if any.
    limit: Option<u64>,
}

async fn extract(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    Ok(papermux.upload(form.document).markdown().await?)
}

#[laravel::test(app = create)]
async fn a_handler_extracts_markdown_from_an_uploaded_docx(app: Application) {
    let response = app
        .post("/extract")
        .attach(
            "document",
            Attachment::from_path(fixture("field-notes.docx")),
        )
        .await;

    response.assert_ok();
    let markdown = response.text();
    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
    assert!(markdown.contains("**quartzite tide marker**"), "{markdown}");
    assert!(markdown.contains("- Brass lamp wicks"), "{markdown}");
    assert!(markdown.contains("| 1012 hPa | 1007 hPa |"), "{markdown}");
}

/// Builds the extraction while the upload holds a placeholder, then puts the
/// real document in place before asking for Markdown.
async fn deferred(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let path = form.document.path().to_owned();
    let extraction = papermux.upload(form.document.clone());
    drop(papermux.upload(form.document));
    std::fs::copy(fixture("field-notes.docx"), path).expect("the upload is replaced");

    Ok(extraction.markdown().await?)
}

#[laravel::test(app = create)]
async fn an_upload_is_not_read_until_markdown_is_requested(app: Application) {
    let response = app
        .post("/deferred")
        .attach(
            "document",
            Attachment::from_data(b"placeholder".as_slice(), "field-notes.docx"),
        )
        .await;

    response.assert_ok();
    let markdown = response.text();
    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
}

/// The outcome as text, so tests can tell typed failures apart.
fn outcome(result: Result<String, PaperMuxError>) -> String {
    result.unwrap_or_else(|error| format!("error: {error:?}"))
}

/// Extracts after the temporary file has gone, as when a cleaner removes it.
async fn vanished(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let extraction = papermux.upload(form.document.clone());
    std::fs::remove_file(form.document.path()).expect("the temporary file is removed");

    Ok(outcome(extraction.markdown().await))
}

#[laravel::test(app = create)]
async fn an_upload_whose_temporary_file_is_gone_is_an_unreadable_source(app: Application) {
    let response = app
        .post("/vanished")
        .attach(
            "document",
            Attachment::from_path(fixture("field-notes.docx")),
        )
        .await;

    response.assert_ok();
    assert_eq!(
        response.text(),
        "error: SourceUnreadable { kind: NotFound }"
    );
}

async fn try_extract(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let mut extraction = papermux.upload(form.document);
    if let Some(limit) = form.limit {
        extraction = extraction.max_input_bytes(limit);
    }
    Ok(outcome(extraction.markdown().await))
}

async fn try_extract_docx(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    Ok(outcome(
        papermux
            .upload(form.document)
            .format(InputFormat::Docx)
            .markdown()
            .await,
    ))
}

fn docx_named(name: &str) -> Attachment {
    Attachment::from_path(fixture("field-notes.docx")).named(name)
}

const MISSING_HINT: &str = "error: InvalidInput { reason: FormatHintMissing }";

#[laravel::test(app = create)]
async fn an_upload_without_an_extension_needs_an_explicit_format(app: Application) {
    // The framework keeps only the part after the last slash, and PaperMux
    // never opens the name: `/etc/passwd` arrives as `passwd`.
    for name in ["8f2c41", "/etc/passwd", ".."] {
        let unhinted = app.post("/try").attach("document", docx_named(name)).await;
        let hinted = app
            .post("/try-docx")
            .attach("document", docx_named(name))
            .await;

        assert_eq!(unhinted.text(), MISSING_HINT, "{name}");
        assert!(
            hinted.text().contains("# Harbor Lantern Field Notes"),
            "{name}: {}",
            hinted.text()
        );
    }
}

const MISMATCH: &str = "error: InvalidInput { reason: FormatMismatch }";
const DOCX_MIME: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

#[laravel::test(app = create)]
async fn a_misleading_name_or_content_type_does_not_select_the_parser(app: Application) {
    // A real PDF claiming, by name and content type, to be a DOCX.
    let pdf_as_docx = Attachment::from_path(fixture("tide-ledger.pdf"))
        .named("tide-ledger.docx")
        .mime(DOCX_MIME);
    // A spreadsheet package, which shares DOCX's ZIP container.
    let xlsx_as_docx = Attachment::from_path(fixture("beacons.xlsx"))
        .named("beacons.docx")
        .mime(DOCX_MIME);
    // A DOCX claiming to be a PDF.
    let docx_as_pdf = docx_named("field-notes.pdf").mime("application/pdf");

    for attachment in [pdf_as_docx, xlsx_as_docx, docx_as_pdf] {
        let response = app.post("/try").attach("document", attachment).await;
        assert_eq!(response.text(), MISMATCH);
    }

    // An explicit hint is checked against the content the same way.
    let hinted = app
        .post("/try-docx")
        .attach(
            "document",
            Attachment::from_path(fixture("tide-ledger.pdf")),
        )
        .await;
    assert_eq!(hinted.text(), MISMATCH);
}

#[laravel::test(app = create)]
async fn the_client_content_type_is_not_consulted(app: Application) {
    let response = app
        .post("/try")
        .attach("document", docx_named("field-notes.docx").mime("image/png"))
        .await;

    assert!(
        response.text().contains("# Harbor Lantern Field Notes"),
        "{}",
        response.text()
    );
}

#[laravel::test(app = create)]
async fn an_unsupported_extension_needs_an_explicit_format(app: Application) {
    let unhinted = app
        .post("/try")
        .attach("document", docx_named("field-notes.txt"))
        .await;
    let hinted = app
        .post("/try-docx")
        .attach("document", docx_named("field-notes.txt"))
        .await;

    assert_eq!(unhinted.text(), "error: UnsupportedFormat");
    assert!(
        hinted.text().contains("# Harbor Lantern Field Notes"),
        "{}",
        hinted.text()
    );
}

#[laravel::test(app = create)]
async fn uploads_of_other_formats_extract_through_the_same_call(app: Application) {
    let cases: [(&str, &[&str]); 2] = [
        (
            "tide-ledger.pdf",
            &["# Tide Ledger", "**copper buoy**", "|Morning|1.4 m|"],
        ),
        (
            "BEACONS.XLSX",
            &["## Beacons", "| Gullrock | 14 |", "## Keepers"],
        ),
    ];

    for (name, expected) in cases {
        let path = fixture(&name.to_ascii_lowercase());
        let response = app
            .post("/extract")
            .attach("document", Attachment::from_path(path).named(name))
            .await;

        response.assert_ok();
        let markdown = response.text();
        for text in expected {
            assert!(markdown.contains(text), "{name}: {markdown}");
        }
    }
}

fn fixture_len(name: &str) -> u64 {
    std::fs::metadata(fixture(name))
        .expect("the fixture exists")
        .len()
}

#[laravel::test(app = create)]
async fn a_stricter_limit_accepts_an_upload_exactly_at_it_and_rejects_one_byte_more(
    app: Application,
) {
    let size = fixture_len("field-notes.docx");

    let exact = app
        .post("/try")
        .attach("document", docx_named("field-notes.docx"))
        .form([("limit", size.to_string())])
        .await;
    let over = app
        .post("/try")
        .attach("document", docx_named("field-notes.docx"))
        .form([("limit", (size - 1).to_string())])
        .await;

    assert!(
        exact.text().contains("# Harbor Lantern Field Notes"),
        "{}",
        exact.text()
    );
    assert_eq!(
        over.text(),
        format!("error: InputTooLarge {{ limit: {} }}", size - 1)
    );
}

/// The application limit the spec sets: 25 MiB.
const APPLICATION_LIMIT: u64 = 25 * 1024 * 1024;

/// DOCX-signed padding: passes the format check but is not a valid package.
fn docx_shaped(len: u64) -> Attachment {
    let mut bytes = vec![0; usize::try_from(len).expect("fits in memory")];
    bytes[..4].copy_from_slice(b"PK\x03\x04");
    Attachment::from_data(bytes, "padded.docx")
}

#[laravel::test(app = create)]
async fn an_upload_exactly_at_the_application_limit_reaches_the_parser(app: Application) {
    let response = app
        .post("/large")
        .attach("document", docx_shaped(APPLICATION_LIMIT))
        .await;

    // The parser, not the size check, rejected the padding.
    assert_eq!(response.text(), "error: InvalidDocument");
}

#[laravel::test(app = create)]
async fn an_upload_cannot_raise_the_application_limit(app: Application) {
    let expected = format!("error: InputTooLarge {{ limit: {APPLICATION_LIMIT} }}");

    for limit in [None, Some(APPLICATION_LIMIT * 2), Some(u64::MAX)] {
        let mut request = app
            .post("/large")
            .attach("document", docx_shaped(APPLICATION_LIMIT + 1));
        if let Some(limit) = limit {
            request = request.form([("limit", limit.to_string())]);
        }

        assert_eq!(request.await.text(), expected, "{limit:?}");
    }

    app.post("/large-status")
        .attach("document", docx_shaped(APPLICATION_LIMIT + 1))
        .await
        .assert_status(413);
}

/// Grows the temporary file after Laravel recorded the upload's size, so the
/// reported size understates the bytes PaperMux will read.
async fn grown(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    use std::io::Write;

    let reported = form.document.size();
    std::fs::OpenOptions::new()
        .append(true)
        .open(form.document.path())
        .and_then(|mut file| file.write_all(b"\0"))
        .expect("the temporary file grows");
    let result = papermux
        .upload(form.document)
        .max_input_bytes(reported)
        .markdown()
        .await;

    Ok(format!("reported {reported}, {}", outcome(result)))
}

#[laravel::test(app = create)]
async fn the_limit_applies_to_the_bytes_read_not_the_reported_size(app: Application) {
    let size = fixture_len("field-notes.docx");

    let response = app
        .post("/grown")
        .attach("document", docx_named("field-notes.docx"))
        .await;

    assert_eq!(
        response.text(),
        format!("reported {size}, error: InputTooLarge {{ limit: {size} }}")
    );
}

#[laravel::test(app = create)]
async fn rejected_uploads_map_to_http_statuses(app: Application) {
    let pdf_as_docx = Attachment::from_path(fixture("tide-ledger.pdf")).named("ledger.docx");

    app.post("/extract")
        .attach("document", pdf_as_docx)
        .await
        .assert_status(422);
    app.post("/extract")
        .attach("document", docx_named("8f2c41"))
        .await
        .assert_status(422);
    app.post("/extract")
        .attach("document", docx_named("notes.txt"))
        .await
        .assert_status(415);
}

#[laravel::test(app = create)]
async fn laravel_rejects_a_form_over_its_upload_limit_before_the_handler_runs(app: Application) {
    // 17 MiB is within PaperMux's 25 MiB limit but over Laravel's default
    // 16 MiB `LimitUploads`, so the handler, which would answer 200 with the
    // outcome, never runs.
    let response = app
        .post("/try")
        .attach("document", docx_shaped(17 * 1024 * 1024))
        .await;

    response.assert_status(413);
    assert!(!response.text().contains("error:"), "{}", response.text());
}

/// Returns every PaperMux diagnostic for an upload, one per line, after the
/// temporary file's name.
async fn diagnostics(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let temporary = form
        .document
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_owned();
    let unhinted = papermux.upload(form.document.clone());
    let limited = papermux.upload(form.document.clone()).max_input_bytes(8);
    let hinted = papermux.upload(form.document).format(InputFormat::Docx);
    let error = limited
        .clone()
        .markdown()
        .await
        .expect_err("over the limit");
    let mismatch = hinted.clone().markdown().await.expect_err("not a DOCX");

    Ok([
        temporary,
        format!("{unhinted:?}"),
        format!("{limited:?}"),
        format!("{hinted:?}"),
        format!("{error:?}"),
        error.to_string(),
        format!("{mismatch:?}"),
        mismatch.to_string(),
    ]
    .join("\n"))
}

#[laravel::test(app = create)]
async fn diagnostics_omit_the_client_name_temporary_path_and_contents(app: Application) {
    let response = app
        .post("/diagnostics")
        .attach(
            "document",
            Attachment::from_data(
                b"%PDF-1.7 SECRET-DOCUMENT-MARKER".as_slice(),
                "token-sk_live_51Hsecret.docx",
            )
            .mime("text/x-secret-mime"),
        )
        .await;

    response.assert_ok();
    let text = response.text();
    let mut lines = text.lines();
    let temporary = lines.next().expect("the temporary name comes first");
    assert!(temporary.starts_with("laravel-upload-"), "{temporary}");
    let temp_dir = std::env::temp_dir();
    let temp_dir = temp_dir.to_string_lossy();

    let diagnostics: Vec<&str> = lines.collect();
    assert_eq!(diagnostics.len(), 7, "{text}");
    assert!(diagnostics[0].contains(r#"source: "upload""#), "{text}");
    for diagnostic in diagnostics {
        for secret in [
            "sk_live",
            "token",
            "SECRET-DOCUMENT-MARKER",
            "x-secret-mime",
            temporary,
            &temp_dir,
        ] {
            assert!(!diagnostic.contains(secret), "{secret} in {diagnostic}");
        }
    }
}

/// Hands the only handle to PaperMux, extracts on another task, and reports
/// where the temporary file was.
async fn lifetime(
    papermux: Inject<PaperMux>,
    Valid(form): Valid<DocumentUpload>,
) -> laravel::Result<String> {
    let path = form.document.path().to_owned();
    let extraction = papermux.upload(form.document);
    let markdown = laravel::task::spawn(extraction.markdown())
        .await
        .expect("the task completes")?;

    Ok(format!(
        "{}\n{}",
        path.display(),
        markdown.lines().next().unwrap_or_default()
    ))
}

#[laravel::test(app = create)]
async fn laravel_still_deletes_the_temporary_file_after_extraction(app: Application) {
    let response = app
        .post("/lifetime")
        .attach("document", docx_named("field-notes.docx"))
        .await;

    response.assert_ok();
    let text = response.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert_eq!(lines[1], "# Harbor Lantern Field Notes", "{text}");
    assert!(
        !std::path::Path::new(lines[0]).exists(),
        "PaperMux kept the upload alive after the request: {text}"
    );
}
