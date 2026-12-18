#![cfg(feature = "anydoc")]

use laravel::config::filesystems::LocalDisk;
use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::storage;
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

fn fixture_bytes(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).expect("the fixture exists")
}

/// An application with the framework's `local` disk and a second named local
/// disk, `documents`. Tests replace both with isolated fakes: real local
/// Laravel disks, each in its own temporary directory.
fn configure() -> ApplicationBuilder {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_envs(PAPERMUX_DEFAULTS)
        .with_config(|config, _| {
            config
                .filesystems
                .add_disk("documents", LocalDisk::new("storage/app/documents"))
                // A disk whose configuration Laravel rejects when resolved.
                .add_disk("misconfigured", LocalDisk::new(""));
        })
        .with_providers(|providers| {
            providers.add(PaperMuxServiceProvider);
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.get("/too-large", too_large);
                route.get("/unknown-disk", unknown_disk);
            });
        })
}

async fn too_large(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .disk("documents", "reports/field-notes.docx")
        .max_input_bytes(16)
        .markdown()
        .await?)
}

async fn unknown_disk(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .disk("archive", "reports/field-notes.docx")
        .markdown()
        .await?)
}

fn create() -> Application {
    configure().create()
}

#[laravel::test(app = create)]
async fn a_docx_on_a_named_disk_extracts_to_markdown(app: Application) {
    let documents = storage::fake("documents").expect("the disk is faked");
    documents
        .put(
            "reports/field-notes.docx",
            fixture_bytes("field-notes.docx"),
        )
        .await
        .expect("the object is stored");
    let papermux = app.resolve::<PaperMux>().await;

    let markdown = papermux
        .disk("documents", "reports/field-notes.docx")
        .markdown()
        .await
        .expect("the stored DOCX extracts");

    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
    assert!(markdown.contains("| 1012 hPa | 1007 hPa |"), "{markdown}");
}

async fn store(disk: &storage::FakeDisk, key: &str, contents: Vec<u8>) {
    disk.put(key, contents).await.expect("the object is stored");
}

#[laravel::test(app = create)]
async fn a_pdf_on_a_named_disk_extracts_to_markdown(app: Application) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "ledgers/2026/tide-ledger.pdf",
        fixture_bytes("tide-ledger.pdf"),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    let markdown = papermux
        .disk("documents", "ledgers/2026/tide-ledger.pdf")
        .markdown()
        .await
        .expect("the stored PDF extracts");

    assert!(markdown.contains("# Tide Ledger"), "{markdown}");
    assert!(markdown.contains("|Morning|1.4 m|"), "{markdown}");
}

#[laravel::test(app = create)]
async fn the_named_disk_is_read_not_another_disk_with_the_same_key(app: Application) {
    let local = storage::fake("local").expect("the disk is faked");
    let documents = storage::fake("documents").expect("the disk is faked");
    store(&local, "exports/crew.csv", b"crew\nLOCAL-ROSTER\n".to_vec()).await;
    store(
        &documents,
        "exports/crew.csv",
        b"crew\nDOCUMENTS-ROSTER\n".to_vec(),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    let from_local = papermux
        .disk("local", "exports/crew.csv")
        .markdown()
        .await
        .expect("the local object extracts");
    let from_documents = papermux
        .disk("documents", "exports/crew.csv")
        .markdown()
        .await
        .expect("the documents object extracts");

    assert!(from_local.contains("LOCAL-ROSTER"), "{from_local}");
    assert!(!from_local.contains("DOCUMENTS-ROSTER"), "{from_local}");
    assert!(
        from_documents.contains("DOCUMENTS-ROSTER"),
        "{from_documents}"
    );
    assert!(!from_documents.contains("LOCAL-ROSTER"), "{from_documents}");
}

#[laravel::test(app = create)]
async fn an_object_only_on_the_default_disk_is_missing_from_the_named_disk(app: Application) {
    let local = storage::fake("local").expect("the disk is faked");
    let _documents = storage::fake("documents").expect("the disk is faked");
    store(
        &local,
        "reports/field-notes.docx",
        fixture_bytes("field-notes.docx"),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .disk("documents", "reports/field-notes.docx")
        .markdown()
        .await
        .expect_err("the named disk has no such object");

    assert!(matches!(error, PaperMuxError::SourceMissing), "{error:?}");
}

#[laravel::test(app = create)]
async fn building_or_dropping_an_extraction_touches_no_disk(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    // Laravel refuses to fake a disk once any disk has been resolved, so
    // faking after building proves the request resolved nothing.
    let extraction = papermux.disk("documents", "inbox/later.docx");
    drop(papermux.disk("archive", "never/read.docx"));
    drop(papermux.disk("documents", "never/read.docx").clone());
    let documents = storage::fake("documents").expect("no disk has been resolved yet");
    // The object is stored only after the request was built.
    store(
        &documents,
        "inbox/later.docx",
        fixture_bytes("field-notes.docx"),
    )
    .await;

    let markdown = extraction
        .markdown()
        .await
        .expect("the object exists by now");

    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
}

fn is_reason(error: &PaperMuxError, expected: InvalidInputReason) -> bool {
    matches!(error, PaperMuxError::InvalidInput { reason } if *reason == expected)
}

#[laravel::test(app = create)]
async fn an_opaque_key_needs_and_accepts_an_explicit_format_hint(app: Application) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "objects/8f2c41",
        fixture_bytes("field-notes.docx"),
    )
    .await;
    store(
        &documents,
        "objects/8f2c41.bin",
        fixture_bytes("field-notes.docx"),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    let unhinted = papermux
        .disk("documents", "objects/8f2c41")
        .markdown()
        .await
        .expect_err("an opaque key names no format");
    assert!(
        is_reason(&unhinted, InvalidInputReason::FormatHintMissing),
        "{unhinted:?}"
    );

    for key in ["objects/8f2c41", "objects/8f2c41.bin"] {
        let markdown = papermux
            .disk("documents", key)
            .format(InputFormat::Docx)
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{key}: {error:?}"));

        assert!(
            markdown.contains("# Harbor Lantern Field Notes"),
            "{key}: {markdown}"
        );
    }
}

#[laravel::test(app = create)]
async fn an_unsupported_extension_is_rejected_before_the_disk_is_resolved(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .disk("archive", "objects/8f2c41.bin")
        .markdown()
        .await
        .expect_err("the extension names no supported format");

    // The undefined disk was never looked up.
    assert!(
        matches!(error, PaperMuxError::UnsupportedFormat),
        "{error:?}"
    );
}

const PDF: &[u8] = b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n1 0 obj\n<< /Type /Catalog >>\nendobj\n";

#[laravel::test(app = create)]
async fn content_that_contradicts_the_format_hint_is_rejected_before_parsing(app: Application) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(&documents, "reports/quarterly.docx", PDF.to_vec()).await;
    store(
        &documents,
        "objects/8f2c41",
        fixture_bytes("tide-ledger.pdf"),
    )
    .await;
    store(
        &documents,
        "sheets/beacons.xlsx",
        fixture_bytes("signal-drill.pptx"),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    let misnamed = papermux
        .disk("documents", "reports/quarterly.docx")
        .markdown()
        .await
        .expect_err("PDF content contradicts a .docx key");
    let mishinted = papermux
        .disk("documents", "objects/8f2c41")
        .format(InputFormat::Docx)
        .markdown()
        .await
        .expect_err("PDF content contradicts a DOCX hint");
    let same_container = papermux
        .disk("documents", "sheets/beacons.xlsx")
        .markdown()
        .await
        .expect_err("a presentation is not a workbook");

    for error in [misnamed, mishinted, same_container] {
        assert!(
            is_reason(&error, InvalidInputReason::FormatMismatch),
            "{error:?}"
        );
    }
}

#[laravel::test(app = create)]
async fn an_unknown_disk_is_unavailable_without_falling_back(app: Application) {
    let local = storage::fake("local").expect("the disk is faked");
    store(
        &local,
        "reports/field-notes.docx",
        fixture_bytes("field-notes.docx"),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    for disk in ["archive", "misconfigured", ""] {
        let error = papermux
            .disk(disk, "reports/field-notes.docx")
            .markdown()
            .await
            .expect_err("the disk cannot be used");

        assert!(
            matches!(error, PaperMuxError::DiskUnavailable),
            "{disk}: {error:?}"
        );
    }
}

#[laravel::test(app = create)]
async fn a_missing_object_is_a_missing_source(app: Application) {
    let _documents = storage::fake("documents").expect("the disk is faked");
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .disk("documents", "reports/absent.docx")
        .markdown()
        .await
        .expect_err("a missing object cannot be extracted");

    assert!(matches!(error, PaperMuxError::SourceMissing), "{error:?}");
}

#[cfg(unix)]
#[laravel::test(app = create)]
async fn an_object_that_cannot_be_read_is_an_unreadable_source(app: Application) {
    use std::os::unix::fs::PermissionsExt;

    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "locked/field-notes.docx",
        fixture_bytes("field-notes.docx"),
    )
    .await;
    let path = documents
        .path("locked/field-notes.docx")
        .expect("the key is valid")
        .expect("a local disk has paths");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000))
        .expect("the object is locked");
    if std::fs::File::open(&path).is_ok() {
        // Privileged users read past file permissions.
        return;
    }
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .disk("documents", "locked/field-notes.docx")
        .markdown()
        .await
        .expect_err("a locked object cannot be read");

    assert!(
        matches!(
            error,
            PaperMuxError::SourceUnreadable {
                kind: std::io::ErrorKind::PermissionDenied
            }
        ),
        "{error:?}"
    );
}

#[laravel::test(app = create)]
async fn a_key_outside_the_disk_is_never_read(app: Application) {
    let _documents = storage::fake("documents").expect("the disk is faked");
    let papermux = app.resolve::<PaperMux>().await;

    for key in [
        "../field-notes.docx",
        "/etc/field-notes.docx",
        "a\\\\b.docx",
    ] {
        let error = papermux
            .disk("documents", key)
            .markdown()
            .await
            .expect_err("the key cannot name an object on the disk");

        assert!(
            matches!(
                error,
                PaperMuxError::SourceUnreadable {
                    kind: std::io::ErrorKind::InvalidInput
                }
            ),
            "{key}: {error:?}"
        );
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
async fn a_stricter_limit_accepts_an_object_exactly_at_it_and_rejects_one_byte_more(
    app: Application,
) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "reports/field-notes.docx",
        fixture_bytes("field-notes.docx"),
    )
    .await;
    let size = u64::try_from(fixture_bytes("field-notes.docx").len()).expect("small");
    let papermux = app.resolve::<PaperMux>().await;

    let markdown = papermux
        .disk("documents", "reports/field-notes.docx")
        .max_input_bytes(size)
        .markdown()
        .await
        .expect("an object exactly at the limit extracts");
    let error = papermux
        .disk("documents", "reports/field-notes.docx")
        .max_input_bytes(size - 1)
        .markdown()
        .await
        .expect_err("the object is one byte over the limit");

    assert!(
        markdown.contains("# Harbor Lantern Field Notes"),
        "{markdown}"
    );
    assert!(is_too_large(&error, size - 1), "{error:?}");

    let later = papermux
        .disk("documents", "reports/field-notes.docx")
        .markdown()
        .await;
    assert!(
        later.is_ok(),
        "a stricter limit does not carry over: {later:?}"
    );
}

#[laravel::test(app = create)]
async fn an_object_at_the_application_limit_reaches_the_parser_and_one_byte_more_does_not(
    app: Application,
) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "padded/exact.docx",
        docx_shaped(APPLICATION_LIMIT),
    )
    .await;
    store(
        &documents,
        "padded/over.docx",
        docx_shaped(APPLICATION_LIMIT + 1),
    )
    .await;
    let papermux = app.resolve::<PaperMux>().await;

    let exact = papermux
        .disk("documents", "padded/exact.docx")
        .markdown()
        .await
        .expect_err("the padding is not a real DOCX");
    let over = papermux
        .disk("documents", "padded/over.docx")
        .max_input_bytes(APPLICATION_LIMIT * 2)
        .markdown()
        .await
        .expect_err("a larger per-extraction limit cannot raise the ceiling");

    // The parser, not the size check, rejected the exact-limit padding; the
    // oversized object was rejected before it.
    assert!(matches!(exact, PaperMuxError::InvalidDocument), "{exact:?}");
    assert!(is_too_large(&over, APPLICATION_LIMIT), "{over:?}");
}

#[laravel::test(app = create)]
async fn disk_failures_map_to_http_statuses(app: Application) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "reports/field-notes.docx",
        fixture_bytes("field-notes.docx"),
    )
    .await;

    app.get("/too-large").await.assert_status(413);
    app.get("/unknown-disk").await.assert_status(500);
}

#[laravel::test(app = create)]
async fn diagnostics_omit_disk_keys_and_contents(app: Application) {
    let documents = storage::fake("documents").expect("the disk is faked");
    store(
        &documents,
        "tenants/acme/token-sk_live_51Hsecret.docx",
        b"PK\x03\x04 SECRET-DOCUMENT-MARKER".to_vec(),
    )
    .await;
    let root = documents.path("").expect("valid").expect("local");
    let papermux = app.resolve::<PaperMux>().await;

    let extraction = papermux
        .disk("documents", "tenants/acme/token-sk_live_51Hsecret.docx")
        .max_input_bytes(8);
    let too_large = extraction
        .clone()
        .markdown()
        .await
        .expect_err("over the limit");
    let missing = papermux
        .disk("documents", "tenants/acme/token-sk_live_51Hmissing.docx")
        .markdown()
        .await
        .expect_err("missing");
    let invalid = papermux
        .disk("documents", "../tenants/acme/token-sk_live_51Hescape.docx")
        .markdown()
        .await
        .expect_err("invalid key");
    let unknown = papermux
        .disk("secret-tenant-disk", "token-sk_live_51H.docx")
        .markdown()
        .await
        .expect_err("unknown disk");

    for diagnostic in [
        format!("{extraction:?}"),
        format!("{too_large:?}"),
        too_large.to_string(),
        format!("{missing:?}"),
        missing.to_string(),
        format!("{invalid:?}"),
        invalid.to_string(),
        format!("{unknown:?}"),
        unknown.to_string(),
    ] {
        assert!(!diagnostic.contains("sk_live"), "{diagnostic}");
        assert!(!diagnostic.contains("acme"), "{diagnostic}");
        assert!(!diagnostic.contains("secret-tenant"), "{diagnostic}");
        assert!(
            !diagnostic.contains(&*root.to_string_lossy()),
            "{diagnostic}"
        );
        assert!(
            !diagnostic.contains("SECRET-DOCUMENT-MARKER"),
            "{diagnostic}"
        );
    }
}
