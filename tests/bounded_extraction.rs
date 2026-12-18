#![cfg(feature = "anydoc")]

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use papermux_laravel::{
    InputFormat, InvalidInputReason, PaperMux, PaperMuxError, PaperMuxServiceProvider,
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

fn fixture(name: &str) -> String {
    format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"))
}

fn fixture_bytes() -> Vec<u8> {
    std::fs::read(fixture("field-notes.docx")).expect("the fixture exists")
}

/// A fresh directory for one test's files.
fn scratch(test: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("the scratch directory is created");
    dir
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
                route.get("/from-file", from_file);
                route.get("/from-bytes", from_bytes);
                route.get("/too-large", too_large);
                route.get("/mismatched", mismatched);
            });
        })
}

fn create() -> Application {
    configure().create()
}

async fn from_file(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .file(fixture("field-notes.docx"))
        .markdown()
        .await?)
}

async fn from_bytes(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(fixture_bytes(), InputFormat::Docx)
        .markdown()
        .await?)
}

async fn too_large(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .file(fixture("field-notes.docx"))
        .max_input_bytes(16)
        .markdown()
        .await?)
}

async fn mismatched(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(b"%PDF-1.7".as_slice(), InputFormat::Docx)
        .markdown()
        .await?)
}

#[laravel::test(app = create)]
async fn rejected_input_maps_to_http_statuses(app: Application) {
    app.get("/too-large").await.assert_status(413);
    app.get("/mismatched").await.assert_status(422);
}

#[laravel::test(app = create)]
async fn bytes_and_a_file_with_the_same_document_give_the_same_markdown(app: Application) {
    let from_file = app.get("/from-file").await;
    let from_bytes = app.get("/from-bytes").await;

    from_file.assert_ok();
    from_bytes.assert_ok();
    let markdown = from_bytes.text();
    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
    assert!(markdown.contains("| 1012 hPa | 1007 hPa |"), "{markdown}");
    assert_eq!(markdown, from_file.text());
}

#[laravel::test(app = create)]
async fn a_file_is_not_read_until_markdown_is_requested(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("deferred").join("later.docx");

    let extraction = papermux.file(&path);
    drop(papermux.file(scratch("dropped").join("never.docx")));
    std::fs::copy(fixture("field-notes.docx"), &path).expect("the fixture is copied");

    let markdown = extraction.markdown().await.expect("the file exists by now");

    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
}

#[laravel::test(app = create)]
async fn a_missing_file_is_a_missing_source(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .file(scratch("missing").join("absent.docx"))
        .markdown()
        .await
        .expect_err("a missing file cannot be extracted");

    assert!(matches!(error, PaperMuxError::SourceMissing), "{error:?}");
}

#[laravel::test(app = create)]
async fn a_file_that_cannot_be_read_is_an_unreadable_source(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let directory = scratch("unreadable").join("folder.docx");
    std::fs::create_dir(&directory).expect("the directory is created");

    let error = papermux
        .file(&directory)
        .markdown()
        .await
        .expect_err("a directory cannot be extracted");

    assert!(
        matches!(error, PaperMuxError::SourceUnreadable { .. }),
        "{error:?}"
    );
}

fn is_missing_hint(error: &PaperMuxError) -> bool {
    matches!(
        error,
        PaperMuxError::InvalidInput {
            reason: InvalidInputReason::FormatHintMissing
        }
    )
}

#[laravel::test(app = create)]
async fn a_file_without_an_extension_needs_a_format_hint(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("no-hint").join("8f2c41");
    std::fs::copy(fixture("field-notes.docx"), &path).expect("the fixture is copied");

    let error = papermux
        .file(&path)
        .markdown()
        .await
        .expect_err("the format cannot be inferred");

    assert!(is_missing_hint(&error), "{error:?}");
}

#[laravel::test(app = create)]
async fn an_explicit_format_hint_covers_a_file_without_a_usable_extension(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("explicit-hint");

    for name in ["8f2c41", "field-notes.txt", "FIELD-NOTES.DOCX"] {
        let path = dir.join(name);
        std::fs::copy(fixture("field-notes.docx"), &path).expect("the fixture is copied");

        let markdown = papermux
            .file(&path)
            .format(InputFormat::Docx)
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));

        assert!(
            markdown.contains("# Harbor Lantern Field Notes"),
            "{name}: {markdown}"
        );
    }
}

fn is_format_mismatch(error: &PaperMuxError) -> bool {
    matches!(
        error,
        PaperMuxError::InvalidInput {
            reason: InvalidInputReason::FormatMismatch
        }
    )
}

const PDF: &[u8] = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<< /Type /Catalog >>\nendobj\n";

#[laravel::test(app = create)]
async fn a_misleading_filename_does_not_select_the_parser(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("misleading").join("quarterly-report.docx");
    std::fs::write(&path, PDF).expect("the file is written");

    let error = papermux
        .file(&path)
        .markdown()
        .await
        .expect_err("PDF content contradicts a .docx name");

    assert!(is_format_mismatch(&error), "{error:?}");
}

#[laravel::test(app = create)]
async fn bytes_that_contradict_their_format_hint_are_rejected(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    for content in [PDF, b"name,amount\nlamp wicks,4\n".as_slice(), b""] {
        let error = papermux
            .bytes(content, InputFormat::Docx)
            .markdown()
            .await
            .expect_err("the content is not a DOCX");

        assert!(is_format_mismatch(&error), "{error:?}");
    }
}

/// The application limit the spec sets: 25 MiB.
const APPLICATION_LIMIT: u64 = 25 * 1024 * 1024;

/// DOCX-signed padding: passes the format check but is not a valid package.
fn docx_shaped(len: u64) -> Vec<u8> {
    let mut bytes = vec![0; usize::try_from(len).expect("fits in memory")];
    bytes[..4].copy_from_slice(b"PK\x03\x04");
    bytes
}

fn is_too_large(error: &PaperMuxError, expected: u64) -> bool {
    matches!(error, PaperMuxError::InputTooLarge { limit } if *limit == expected)
}

#[laravel::test(app = create)]
async fn bytes_one_past_the_application_limit_are_rejected(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .bytes(docx_shaped(APPLICATION_LIMIT + 1), InputFormat::Docx)
        .markdown()
        .await
        .expect_err("the input is one byte too large");

    assert!(is_too_large(&error, APPLICATION_LIMIT), "{error:?}");
}

#[laravel::test(app = create)]
async fn a_file_one_past_the_application_limit_is_rejected(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("file-overflow").join("padded.docx");
    std::fs::write(&path, docx_shaped(APPLICATION_LIMIT + 1)).expect("the file is written");

    let error = papermux
        .file(&path)
        .markdown()
        .await
        .expect_err("the file is one byte too large");

    assert!(is_too_large(&error, APPLICATION_LIMIT), "{error:?}");
}

#[laravel::test(app = create)]
async fn a_stricter_limit_accepts_input_exactly_at_it_and_rejects_one_byte_more(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let size = u64::try_from(fixture_bytes().len()).expect("the fixture is small");

    let from_file = papermux
        .file(fixture("field-notes.docx"))
        .max_input_bytes(size)
        .markdown()
        .await
        .expect("a file exactly at the limit extracts");
    let from_bytes = papermux
        .bytes(fixture_bytes(), InputFormat::Docx)
        .max_input_bytes(size)
        .markdown()
        .await
        .expect("bytes exactly at the limit extract");

    assert!(
        from_file.contains("# Harbor Lantern Field Notes"),
        "{from_file}"
    );
    assert_eq!(from_bytes, from_file);

    let file_error = papermux
        .file(fixture("field-notes.docx"))
        .max_input_bytes(size - 1)
        .markdown()
        .await
        .expect_err("the file is one byte over the limit");
    let bytes_error = papermux
        .bytes(fixture_bytes(), InputFormat::Docx)
        .max_input_bytes(size - 1)
        .markdown()
        .await
        .expect_err("the bytes are one byte over the limit");

    assert!(is_too_large(&file_error, size - 1), "{file_error:?}");
    assert!(is_too_large(&bytes_error, size - 1), "{bytes_error:?}");
}

#[laravel::test(app = create)]
async fn an_extraction_cannot_raise_the_application_limit(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("raise").join("padded.docx");
    std::fs::write(&path, docx_shaped(APPLICATION_LIMIT + 1)).expect("the file is written");

    let file_error = papermux
        .file(&path)
        .max_input_bytes(APPLICATION_LIMIT * 2)
        .markdown()
        .await
        .expect_err("the application limit still applies");
    let bytes_error = papermux
        .bytes(docx_shaped(APPLICATION_LIMIT + 1), InputFormat::Docx)
        .max_input_bytes(u64::MAX)
        .markdown()
        .await
        .expect_err("the application limit still applies");

    assert!(
        is_too_large(&file_error, APPLICATION_LIMIT),
        "{file_error:?}"
    );
    assert!(
        is_too_large(&bytes_error, APPLICATION_LIMIT),
        "{bytes_error:?}"
    );
}

#[laravel::test(app = create)]
async fn input_exactly_at_the_application_limit_reaches_the_parser(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("exact").join("padded.docx");
    std::fs::write(&path, docx_shaped(APPLICATION_LIMIT)).expect("the file is written");

    let file_error = papermux
        .file(&path)
        .markdown()
        .await
        .expect_err("the padding is not a real DOCX");
    let bytes_error = papermux
        .bytes(docx_shaped(APPLICATION_LIMIT), InputFormat::Docx)
        .markdown()
        .await
        .expect_err("the padding is not a real DOCX");

    // The parser, not the size check, rejected it.
    assert!(
        matches!(file_error, PaperMuxError::InvalidDocument),
        "{file_error:?}"
    );
    assert!(
        matches!(bytes_error, PaperMuxError::InvalidDocument),
        "{bytes_error:?}"
    );
}

#[cfg(unix)]
#[laravel::test(app = create)]
async fn the_limit_applies_to_bytes_read_when_metadata_understates_them(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    // Reports a size of zero, then never ends.
    let error = papermux
        .file("/dev/zero")
        .format(InputFormat::Docx)
        .max_input_bytes(64 * 1024)
        .markdown()
        .await
        .expect_err("an endless stream exceeds any limit");

    assert!(is_too_large(&error, 64 * 1024), "{error:?}");
}

#[cfg(unix)]
#[laravel::test(app = create)]
async fn a_source_without_a_reported_size_extracts_within_the_limit(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let pipe = scratch("fifo").join("field-notes.docx");
    let status = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo runs");
    assert!(status.success());
    let size = u64::try_from(fixture_bytes().len()).expect("the fixture is small");

    let writer = {
        let pipe = pipe.clone();
        std::thread::spawn(move || std::fs::write(pipe, fixture_bytes()))
    };
    let markdown = papermux
        .file(&pipe)
        .max_input_bytes(size)
        .markdown()
        .await
        .expect("a stream exactly at the limit extracts");
    writer
        .join()
        .expect("the writer finishes")
        .expect("the pipe is written");

    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );

    let writer = {
        let pipe = pipe.clone();
        // The reader may stop early, breaking the pipe; that is fine.
        std::thread::spawn(move || drop(std::fs::write(pipe, fixture_bytes())))
    };
    let error = papermux
        .file(&pipe)
        .max_input_bytes(size - 1)
        .markdown()
        .await
        .expect_err("a stream one byte over the limit is rejected");
    writer.join().expect("the writer finishes");

    assert!(is_too_large(&error, size - 1), "{error:?}");
}

#[laravel::test(app = create)]
async fn a_stricter_limit_and_format_hint_stay_with_their_own_extraction(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let extensionless = scratch("isolation").join("8f2c41");
    std::fs::copy(fixture("field-notes.docx"), &extensionless).expect("the fixture is copied");

    let strict = papermux
        .file(fixture("field-notes.docx"))
        .max_input_bytes(16)
        .markdown();
    let hinted = papermux
        .file(&extensionless)
        .format(InputFormat::Docx)
        .markdown();
    let plain = papermux
        .bytes(fixture_bytes(), InputFormat::Docx)
        .markdown();
    let (strict, hinted, plain) = laravel::task::join!(strict, hinted, plain);

    assert!(is_too_large(&strict.expect_err("16 bytes is too few"), 16));
    assert!(hinted.is_ok(), "{hinted:?}");
    assert!(plain.is_ok(), "{plain:?}");

    let later = app.resolve::<PaperMux>().await;
    let unrestricted = later
        .file(fixture("field-notes.docx"))
        .markdown()
        .await
        .expect("an earlier stricter limit does not carry over");
    let unhinted = later
        .file(&extensionless)
        .markdown()
        .await
        .expect_err("an earlier format hint does not carry over");

    assert!(unrestricted.contains("# Harbor Lantern Field Notes"));
    assert!(is_missing_hint(&unhinted), "{unhinted:?}");
}

#[laravel::test(app = create)]
async fn diagnostics_omit_source_locations_and_contents(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("diagnostics").join("token-sk_live_51Hsecret.docx");
    std::fs::write(&path, b"PK\x03\x04 SECRET-DOCUMENT-MARKER").expect("the file is written");

    let file = papermux.file(&path).max_input_bytes(8);
    let bytes = papermux.bytes(
        b"PK\x03\x04 SECRET-DOCUMENT-MARKER".as_slice(),
        InputFormat::Docx,
    );
    let error = file.clone().markdown().await.expect_err("over the limit");

    for diagnostic in [
        format!("{file:?}"),
        format!("{bytes:?}"),
        format!("{error:?}"),
        error.to_string(),
    ] {
        assert!(!diagnostic.contains("sk_live"), "{diagnostic}");
        assert!(!diagnostic.contains("diagnostics"), "{diagnostic}");
        assert!(
            !diagnostic.contains("SECRET-DOCUMENT-MARKER"),
            "{diagnostic}"
        );
    }
}

/// A ZIP package whose identity is EPUB: one stored `mimetype` entry.
fn epub_package() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        })
    }

    let name = b"mimetype";
    let data = b"application/epub+zip";
    let (crc, size, name_len) = (crc32(data), data.len() as u32, name.len() as u16);
    let mut zip = Vec::new();
    // Local file header, stored (no compression).
    zip.extend(b"PK\x03\x04\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    zip.extend(crc.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(name_len.to_le_bytes());
    zip.extend(0u16.to_le_bytes());
    zip.extend(name);
    zip.extend(data);
    let directory = zip.len() as u32;
    // Central directory entry.
    zip.extend(b"PK\x01\x02\x14\x00\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    zip.extend(crc.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(name_len.to_le_bytes());
    zip.extend([0; 12]);
    zip.extend(0u32.to_le_bytes());
    zip.extend(name);
    let directory_len = zip.len() as u32 - directory;
    // End of central directory.
    zip.extend(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
    zip.extend(directory_len.to_le_bytes());
    zip.extend(directory.to_le_bytes());
    zip.extend(0u16.to_le_bytes());
    zip
}

#[laravel::test(app = create)]
async fn another_zip_package_named_as_a_docx_is_rejected_before_parsing(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let path = scratch("zip-mismatch").join("chapter.docx");
    std::fs::write(&path, epub_package()).expect("the file is written");

    let file_error = papermux
        .file(&path)
        .markdown()
        .await
        .expect_err("an EPUB package is not a DOCX");
    let bytes_error = papermux
        .bytes(epub_package(), InputFormat::Docx)
        .markdown()
        .await
        .expect_err("an EPUB package is not a DOCX");

    assert!(is_format_mismatch(&file_error), "{file_error:?}");
    assert!(is_format_mismatch(&bytes_error), "{bytes_error:?}");
}
