#![cfg(feature = "anydoc")]

use laravel::container::Inject;
use laravel::foundation::ApplicationBuilder;
use laravel::testing::prelude::*;
use papermux_laravel::{
    BlockKind, Capability, Content, InputFormat, InvalidInputReason, PaperMux, PaperMuxError,
    PaperMuxServiceProvider,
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

/// A fresh directory for one test's files.
fn scratch(test: &str) -> std::path::PathBuf {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("format-coverage")
        .join(test);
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
                route.get("/unsupported", unsupported);
                route.get("/corrupt", corrupt);
                route.get("/scanned", scanned);
            });
        })
}

async fn unsupported(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux.file(fixture("notes.txt")).markdown().await?)
}

async fn corrupt(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .bytes(b"PK\x03\x04 damaged".as_slice(), InputFormat::Xlsx)
        .markdown()
        .await?)
}

async fn scanned(papermux: Inject<PaperMux>) -> laravel::Result<String> {
    Ok(papermux
        .file(fixture("scanned-permit.pdf"))
        .markdown()
        .await?)
}

fn create() -> Application {
    configure().create()
}

#[laravel::test(app = create)]
async fn anydoc_document_validation_precedes_parsing(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    assert!(!service.supports(InputFormat::Pdf, Capability::Document));
    assert!(matches!(
        service
            .file(fixture("missing.pdf"))
            .driver("anydoc")
            .document()
            .await,
        Err(PaperMuxError::UnsupportedCapability)
    ));
    assert!(matches!(
        service
            .file(fixture("field-notes.docx"))
            .max_input_bytes(1)
            .document()
            .await,
        Err(PaperMuxError::InputTooLarge { limit: 1 })
    ));
    assert!(matches!(
        service
            .bytes(fixture_bytes("field-notes.docx"), InputFormat::Xlsx)
            .document()
            .await,
        Err(PaperMuxError::InvalidInput {
            reason: InvalidInputReason::FormatMismatch
        })
    ));
    assert!(matches!(
        service
            .bytes(b"PK\x03\x04 damaged".as_slice(), InputFormat::Xlsx)
            .document()
            .await,
        Err(PaperMuxError::InvalidDocument)
    ));
}

#[laravel::test(app = create)]
async fn anydoc_document_keeps_ledger_structure(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let doc = service
        .file(fixture("tide-ledger.odt"))
        .document()
        .await
        .unwrap();
    let Content::Continuous(blocks) = doc.content else {
        panic!("unexpected pages")
    };
    let mut kinds = blocks.iter().map(|block| &block.kind);
    assert!(kinds.any(
        |kind| matches!(kind, BlockKind::Heading { text, level: Some(1) } if text == "Tide Ledger")
    ));
    assert!(kinds.any(|kind| matches!(kind, BlockKind::Paragraph(text) if text.contains("copper buoy") && !text.contains("**"))));
    assert!(kinds.any(|kind| matches!(kind, BlockKind::List { ordered: false, items } if items.iter().any(|item| item.trim() == "Saltmarsh lookout"))));
    assert!(kinds.any(|kind| matches!(kind, BlockKind::Table(table) if table.rows.iter().any(|row| row.cells[0].text == "Morning" && row.cells[1].text == "1.4 m"))));
    assert!(
        kinds.any(
            |kind| matches!(kind, BlockKind::Paragraph(text) if text.contains("Ledger closed"))
        )
    );
}

#[laravel::test(app = create)]
async fn anydoc_documents_preserve_spans_headers_and_note_text(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let doc = service
        .file(fixture("watch-log.odt"))
        .document()
        .await
        .unwrap();
    let Content::Continuous(blocks) = doc.content else {
        panic!("unexpected pages")
    };
    let BlockKind::Table(table) = &blocks[0].kind else {
        panic!("missing table")
    };
    let rows = &table.rows;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].cells.len(), 1);
    let header = &rows[0].cells[0];
    assert_eq!(header.text, "Watch log");
    assert_eq!(header.column_span, 2);
    assert_eq!(header.is_header, Some(true));
    assert_eq!(rows[1].cells[0].text, "North");
    assert_eq!(rows[1].cells[0].row_span, 2);
    assert_eq!(rows[1].cells[0].is_header, Some(false));
    assert_eq!(rows[2].cells.len(), 1);
    assert_eq!(rows[2].cells[0].text, "Dusk");
    assert!(
        matches!(&blocks.last().unwrap().kind, BlockKind::Text(text) if text.contains("Local time"))
    );
}

#[laravel::test(app = create)]
async fn notes_follow_first_reference_not_definition_order(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    let doc = service
        .file(fixture("note-order.docx"))
        .document()
        .await
        .unwrap();
    let Content::Continuous(blocks) = doc.content else {
        panic!("unexpected pages")
    };
    let notes: Vec<_> = blocks
        .iter()
        .filter_map(|block| match &block.kind {
            BlockKind::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notes, ["Morning", "Evening"]);
}

#[laravel::test(app = create)]
async fn anydoc_extracts_continuous_documents_in_reading_order(app: Application) {
    let service = app.resolve::<PaperMux>().await;
    for case in CASES {
        use InputFormat::*;
        let (first, last) = match case.format {
            Docx => ("Harbor Lantern", "1007 hPa"),
            Doc | Odt | Rtf => ("copper buoy", "1.4 m"),
            Epub => ("Lamp Oil", "Two long blasts"),
            Xlsx | Xls | Ods => ("Gullrock", "Wren Halloway"),
            Csv => ("Salt, cod", "Quiet Heron"),
            Pptx | Ppt | Odp => ("amber pennant", "Log every flare"),
            Pdf => continue,
            _ => panic!("untested format"),
        };
        assert!(service.supports(case.format, Capability::Document));
        let doc = service
            .bytes(fixture_bytes(case.fixture), case.format)
            .document()
            .await
            .unwrap();
        assert_eq!(doc.format, case.format);
        assert_eq!(doc.page_count(), None);
        assert_eq!((doc.title, doc.author, doc.subject), (None, None, None));
        let Content::Continuous(blocks) = doc.content else {
            panic!("unexpected pages")
        };
        assert!(blocks.iter().all(|block| block.bounding_box.is_none()));
        assert!(
            document_text(&blocks)
                .split_once(first)
                .is_some_and(|(_, rest)| rest.contains(last)),
            "{}",
            case.fixture
        );
    }
}

fn document_text(blocks: &[papermux_laravel::Block]) -> String {
    let mut text = Vec::new();
    for block in blocks {
        match &block.kind {
            BlockKind::Heading { text: value, .. }
            | BlockKind::Paragraph(value)
            | BlockKind::Text(value) => text.push(value.as_str()),
            BlockKind::List { items, .. } => text.extend(items.iter().map(String::as_str)),
            BlockKind::Table(table) => text.extend(
                table
                    .rows
                    .iter()
                    .flat_map(|row| &row.cells)
                    .map(|cell| cell.text.as_str()),
            ),
            _ => panic!("unexpected block"),
        }
    }
    text.join("\n")
}

/// One original fixture per advertised format, with text and Markdown
/// formatting the extraction must preserve, in document order.
struct Case {
    fixture: &'static str,
    format: InputFormat,
    expected: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        fixture: "field-notes.docx",
        format: InputFormat::Docx,
        expected: &[
            "# Harbor Lantern Field Notes",
            "**quartzite tide marker**",
            "*northern jetty*",
            "- Brass lamp wicks",
            "| 1012 hPa | 1007 hPa |",
        ],
    },
    Case {
        fixture: "tide-ledger.odt",
        format: InputFormat::Odt,
        expected: &[
            "# Tide Ledger",
            "**copper buoy**",
            "*eastern shoal*",
            "## Crew Rotation",
            "- Saltmarsh lookout",
            "| Morning | 1.4 m |",
            "Ledger closed at slack water.",
        ],
    },
    Case {
        fixture: "tide-ledger.rtf",
        format: InputFormat::Rtf,
        expected: &[
            "Tide Ledger",
            "**copper buoy**",
            "*eastern shoal*",
            "- Driftwood cartographer",
            "| Evening | 2.1 m |",
            "Ledger closed at slack water.",
        ],
    },
    Case {
        fixture: "tide-ledger.doc",
        format: InputFormat::Doc,
        expected: &[
            "# Tide Ledger",
            "**copper buoy**",
            "*eastern shoal*",
            "## Crew Rotation",
            "- Saltmarsh lookout",
            "| Morning | 1.4 m |",
        ],
    },
    Case {
        fixture: "tide-ledger.pdf",
        format: InputFormat::Pdf,
        expected: &[
            "# Tide Ledger",
            "**copper buoy**",
            "*eastern shoal*",
            "## Crew Rotation",
            "- Saltmarsh lookout",
            "|Morning|1.4 m|",
            "Ledger closed at slack water.",
        ],
    },
    Case {
        fixture: "lighthouse-almanac.epub",
        format: InputFormat::Epub,
        expected: &[
            "# Lamp Oil",
            "**evening gun**",
            "*half full*",
            "- Paraffin, preferred",
            "# Fog Signals",
            "Two long blasts every ninety seconds",
        ],
    },
    Case {
        fixture: "beacons.xlsx",
        format: InputFormat::Xlsx,
        expected: SPREADSHEET,
    },
    Case {
        fixture: "beacons.xls",
        format: InputFormat::Xls,
        expected: SPREADSHEET,
    },
    Case {
        fixture: "beacons.ods",
        format: InputFormat::Ods,
        expected: SPREADSHEET,
    },
    Case {
        fixture: "signal-drill.pptx",
        format: InputFormat::Pptx,
        expected: PRESENTATION,
    },
    Case {
        fixture: "signal-drill.ppt",
        format: InputFormat::Ppt,
        expected: PRESENTATION,
    },
    Case {
        fixture: "signal-drill.odp",
        format: InputFormat::Odp,
        expected: PRESENTATION,
    },
    Case {
        fixture: "berth-manifest.csv",
        format: InputFormat::Csv,
        expected: &[
            "| Vessel | Berth | Cargo |",
            "| --- | --- | --- |",
            "| Marrow Gull | 4 | Salt, cod |",
            "| Quiet Heron | 7 | Rope |",
        ],
    },
];

/// Slides keep their order, titles and bullet lists.
const PRESENTATION: &[&str] = &[
    "Signal Drill Briefing",
    "- Hoist the amber pennant",
    "- Sound three short blasts",
    "Debrief at the Boathouse",
    "Log every flare by its serial number.",
];

/// Each sheet becomes a heading followed by a table.
const SPREADSHEET: &[&str] = &[
    "## Beacons",
    "| Beacon | Range |",
    "| Gullrock | 14 |",
    "## Keepers",
    "| Wren Halloway | Night |",
];

/// Asserts that every expected fragment appears, each after the one before.
fn assert_contains_all(case: &Case, markdown: &str) {
    let mut rest = markdown;
    for expected in case.expected {
        let Some(at) = rest.find(expected) else {
            panic!(
                "{}: expected {expected:?}, in order, in\n{markdown}",
                case.fixture
            );
        };
        rest = &rest[at + expected.len()..];
    }
}

#[laravel::test(app = create)]
async fn anydoc_advertises_exactly_the_formats_verified_here(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let advertised: Vec<InputFormat> = InputFormat::ALL
        .iter()
        .copied()
        .filter(|&format| papermux.supports(format, Capability::Markdown))
        .collect();
    let verified: Vec<InputFormat> = CASES.iter().map(|case| case.format).collect();

    for format in &advertised {
        assert!(
            verified.contains(format),
            "{format:?} is advertised untested"
        );
    }
    for format in &verified {
        assert!(
            advertised.contains(format),
            "{format:?} is tested unadvertised"
        );
    }
    assert_eq!(advertised.len(), verified.len(), "one case per format");
}

#[laravel::test(app = create)]
async fn every_advertised_format_extracts_from_a_file_named_by_its_extension(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    for case in CASES {
        let markdown = papermux
            .file(fixture(case.fixture))
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.fixture));

        assert_contains_all(case, &markdown);
    }
}

#[laravel::test(app = create)]
async fn every_advertised_format_extracts_the_same_markdown_from_bytes(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    for case in CASES {
        let from_file = papermux
            .file(fixture(case.fixture))
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.fixture));
        let from_bytes = papermux
            .bytes(fixture_bytes(case.fixture), case.format)
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.fixture));

        assert_contains_all(case, &from_bytes);
        assert_eq!(from_bytes, from_file, "{}", case.fixture);
    }
}

#[laravel::test(app = create)]
async fn every_advertised_format_extracts_from_an_extensionless_file_with_a_hint(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("extensionless");

    for (index, case) in CASES.iter().enumerate() {
        let path = dir.join(format!("object-{index}"));
        std::fs::copy(fixture(case.fixture), &path).expect("the fixture is copied");

        let markdown = papermux
            .file(&path)
            .format(case.format)
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.fixture));

        assert_contains_all(case, &markdown);
    }
}

#[laravel::test(app = create)]
async fn extensions_are_matched_case_insensitively(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("case-insensitive");

    for case in CASES {
        let (stem, extension) = case
            .fixture
            .rsplit_once('.')
            .expect("fixtures have extensions");
        let mixed: String = extension
            .chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c
                }
            })
            .collect();
        for name in [
            format!("{stem}.{}", extension.to_ascii_uppercase()),
            format!("{stem}.{mixed}"),
        ] {
            let path = dir.join(&name);
            std::fs::copy(fixture(case.fixture), &path).expect("the fixture is copied");

            let markdown = papermux
                .file(&path)
                .markdown()
                .await
                .unwrap_or_else(|error| panic!("{name}: {error:?}"));

            assert_contains_all(case, &markdown);
        }
    }
}

#[laravel::test(app = create)]
async fn an_unsupported_extension_is_rejected_before_the_source_is_read(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("unsupported");

    // None of these files exist, so opening one would report a missing source.
    for name in [
        "notes.txt",
        "page.html",
        "ledger.xlsb",
        "macros.docm",
        "scan.png",
    ] {
        let error = papermux
            .file(dir.join(name))
            .markdown()
            .await
            .expect_err("the format is not supported");

        assert!(
            matches!(error, PaperMuxError::UnsupportedFormat),
            "{name}: {error:?}"
        );
    }
}

fn is_invalid_document(error: &PaperMuxError) -> bool {
    matches!(error, PaperMuxError::InvalidDocument)
}

#[laravel::test(app = create)]
async fn a_corrupt_document_in_a_supported_format_is_an_invalid_document(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("corrupt");

    // Every container format whose damage AnyDoc can detect. RTF and CSV
    // parsers recover what they can from damaged text instead.
    let damaged = CASES
        .iter()
        .filter(|case| !matches!(case.format, InputFormat::Rtf | InputFormat::Csv));
    for case in damaged {
        // The container signature survives, so only the parser can tell.
        let truncated = fixture_bytes(case.fixture)[..512].to_vec();
        let path = dir.join(case.fixture);
        std::fs::write(&path, &truncated).expect("the file is written");

        let file_error = papermux
            .file(&path)
            .markdown()
            .await
            .expect_err("a truncated document cannot be extracted");
        let bytes_error = papermux
            .bytes(truncated, case.format)
            .markdown()
            .await
            .expect_err("a truncated document cannot be extracted");

        assert!(
            is_invalid_document(&file_error),
            "{}: {file_error:?}",
            case.fixture
        );
        assert!(
            is_invalid_document(&bytes_error),
            "{}: {bytes_error:?}",
            case.fixture
        );
    }
}

#[laravel::test(app = create)]
async fn a_scanned_pdf_needs_ocr(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let file_error = papermux
        .file(fixture("scanned-permit.pdf"))
        .markdown()
        .await
        .expect_err("an image-only page has no text to extract");
    let bytes_error = papermux
        .bytes(fixture_bytes("scanned-permit.pdf"), InputFormat::Pdf)
        .markdown()
        .await
        .expect_err("an image-only page has no text to extract");

    for error in [file_error, bytes_error] {
        assert!(
            matches!(
                &error,
                PaperMuxError::NeedsOcr { pages, page_count: 1 } if pages == &[1]
            ),
            "{error:?}"
        );
    }
}

#[laravel::test(app = create)]
async fn a_malformed_pdf_is_invalid_rather_than_needing_ocr(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    let error = papermux
        .bytes(b"%PDF-1.7\nnot a page tree\n".as_slice(), InputFormat::Pdf)
        .markdown()
        .await
        .expect_err("the PDF has no readable structure");

    assert!(is_invalid_document(&error), "{error:?}");
}

#[laravel::test(app = create)]
async fn csv_text_that_mentions_a_pdf_header_is_still_csv(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let csv = b"file,header\nharbor-permit.pdf,%PDF-1.7\n".as_slice();

    let markdown = papermux
        .bytes(csv, InputFormat::Csv)
        .markdown()
        .await
        .expect("a PDF header inside a cell does not make the content a PDF");

    assert!(
        markdown.contains("| harbor-permit.pdf | %PDF-1.7 |"),
        "{markdown}"
    );
}

fn is_format_mismatch(error: &PaperMuxError) -> bool {
    matches!(
        error,
        PaperMuxError::InvalidInput {
            reason: InvalidInputReason::FormatMismatch
        }
    )
}

/// Asserts that each fixture's bytes are rejected as a mismatch under every
/// other format of the same container family.
async fn assert_family_members_are_told_apart(papermux: &PaperMux, family: &[InputFormat]) {
    let members = CASES.iter().filter(|case| family.contains(&case.format));
    for case in members {
        for &hint in family.iter().filter(|&&hint| hint != case.format) {
            let error = papermux
                .bytes(fixture_bytes(case.fixture), hint)
                .markdown()
                .await
                .expect_err("the package identifies itself as another format");

            assert!(
                is_format_mismatch(&error),
                "{} as {hint:?}: {error:?}",
                case.fixture
            );
        }
    }
}

#[laravel::test(app = create)]
async fn packages_sharing_a_zip_container_are_told_apart_before_parsing(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    assert_family_members_are_told_apart(
        &papermux,
        &[
            InputFormat::Docx,
            InputFormat::Odt,
            InputFormat::Epub,
            InputFormat::Xlsx,
            InputFormat::Ods,
            InputFormat::Pptx,
            InputFormat::Odp,
        ],
    )
    .await;
}

#[laravel::test(app = create)]
async fn documents_sharing_an_ole_container_are_told_apart_before_parsing(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    assert_family_members_are_told_apart(
        &papermux,
        &[InputFormat::Doc, InputFormat::Xls, InputFormat::Ppt],
    )
    .await;
}

/// A stored ZIP archive holding one plain file: a valid container that is no
/// document format.
fn bare_zip() -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg())
            })
        })
    }

    let name = b"notes.txt";
    let data = b"Moorings checked at low tide.";
    let (crc, size, name_len) = (crc32(data), data.len() as u32, name.len() as u16);
    let mut zip = Vec::new();
    zip.extend(b"PK\x03\x04\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    zip.extend(crc.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(name_len.to_le_bytes());
    zip.extend(0u16.to_le_bytes());
    zip.extend(name);
    zip.extend(data);
    let directory = zip.len() as u32;
    zip.extend(b"PK\x01\x02\x14\x00\x0a\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    zip.extend(crc.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(size.to_le_bytes());
    zip.extend(name_len.to_le_bytes());
    zip.extend([0; 12]);
    zip.extend(0u32.to_le_bytes());
    zip.extend(name);
    let directory_len = zip.len() as u32 - directory;
    zip.extend(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
    zip.extend(directory_len.to_le_bytes());
    zip.extend(directory.to_le_bytes());
    zip.extend(0u16.to_le_bytes());
    zip
}

#[laravel::test(app = create)]
async fn a_zip_signature_alone_does_not_make_a_document(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("bare-zip");

    for (name, format) in [
        ("minutes.docx", InputFormat::Docx),
        ("minutes.odt", InputFormat::Odt),
        ("almanac.epub", InputFormat::Epub),
        ("ledger.xlsx", InputFormat::Xlsx),
        ("ledger.ods", InputFormat::Ods),
        ("briefing.pptx", InputFormat::Pptx),
        ("briefing.odp", InputFormat::Odp),
    ] {
        let path = dir.join(name);
        std::fs::write(&path, bare_zip()).expect("the file is written");

        let file_error = papermux
            .file(&path)
            .markdown()
            .await
            .expect_err("a bare archive is not a document");
        let bytes_error = papermux
            .bytes(bare_zip(), format)
            .markdown()
            .await
            .expect_err("a bare archive is not a document");

        assert!(is_invalid_document(&file_error), "{name}: {file_error:?}");
        assert!(is_invalid_document(&bytes_error), "{name}: {bytes_error:?}");
    }
}

#[laravel::test(app = create)]
async fn a_misleading_filename_does_not_select_the_parser(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("misleading");

    for (content, name) in [
        ("tide-ledger.pdf", "minutes.docx"),
        ("tide-ledger.rtf", "minutes.doc"),
        ("tide-ledger.doc", "minutes.rtf"),
        ("beacons.xls", "beacons.xlsx"),
        ("beacons.xlsx", "beacons.xls"),
        ("beacons.ods", "beacons.csv"),
        ("berth-manifest.csv", "manifest.pdf"),
        ("berth-manifest.csv", "manifest.xlsx"),
        ("scanned-permit.pdf", "permit.epub"),
        ("signal-drill.pptx", "briefing.odp"),
        ("lighthouse-almanac.epub", "almanac.odt"),
    ] {
        let path = dir.join(name);
        std::fs::copy(fixture(content), &path).expect("the fixture is copied");

        let error = papermux
            .file(&path)
            .markdown()
            .await
            .expect_err("the content contradicts the filename");

        assert!(is_format_mismatch(&error), "{content} as {name}: {error:?}");
    }
}

#[laravel::test(app = create)]
async fn an_explicit_hint_that_contradicts_the_content_is_rejected(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    for (content, hint) in [
        ("beacons.xlsx", InputFormat::Pptx),
        ("tide-ledger.odt", InputFormat::Pdf),
        ("tide-ledger.pdf", InputFormat::Csv),
        ("beacons.xls", InputFormat::Csv),
        ("signal-drill.ppt", InputFormat::Pptx),
        ("berth-manifest.csv", InputFormat::Rtf),
    ] {
        // The hint overrides a filename that would have matched.
        let error = papermux
            .file(fixture(content))
            .format(hint)
            .markdown()
            .await
            .expect_err("the content contradicts the hint");

        assert!(
            is_format_mismatch(&error),
            "{content} as {hint:?}: {error:?}"
        );
    }
}

#[laravel::test(app = create)]
async fn format_and_document_failures_map_to_http_statuses(app: Application) {
    app.get("/unsupported").await.assert_status(415);
    app.get("/corrupt").await.assert_status(422);
    app.get("/scanned").await.assert_status(422);
}

#[laravel::test(app = create)]
async fn the_input_size_limit_applies_to_every_format(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;

    for case in CASES {
        let size = u64::try_from(fixture_bytes(case.fixture).len()).expect("fixtures are small");

        let exact = papermux
            .file(fixture(case.fixture))
            .max_input_bytes(size)
            .markdown()
            .await
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.fixture));
        let over = papermux
            .bytes(fixture_bytes(case.fixture), case.format)
            .max_input_bytes(size - 1)
            .markdown()
            .await
            .expect_err("one byte over the limit");

        assert_contains_all(case, &exact);
        assert!(
            matches!(over, PaperMuxError::InputTooLarge { limit } if limit == size - 1),
            "{}: {over:?}",
            case.fixture
        );
    }
}

#[laravel::test(app = create)]
async fn document_failures_omit_engine_details_and_contents(app: Application) {
    let papermux = app.resolve::<PaperMux>().await;
    let dir = scratch("failure-diagnostics");
    let path = dir.join("token-sk_live_51Hsecret.xlsx");
    std::fs::write(&path, b"PK\x03\x04 SECRET-DOCUMENT-MARKER").expect("the file is written");

    let invalid = papermux.file(&path).markdown().await.expect_err("damaged");
    let ocr = papermux
        .file(fixture("scanned-permit.pdf"))
        .markdown()
        .await
        .expect_err("scanned");

    for diagnostic in [
        format!("{invalid:?}"),
        invalid.to_string(),
        format!("{ocr:?}"),
        ocr.to_string(),
    ] {
        for secret in [
            "sk_live",
            "failure-diagnostics",
            "SECRET-DOCUMENT-MARKER",
            "zip",
            "harbor",
        ] {
            assert!(!diagnostic.to_lowercase().contains(secret), "{diagnostic}");
        }
    }
    assert_eq!(
        ocr.to_string(),
        "The document has 1 of 1 pages that need OCR."
    );
}
