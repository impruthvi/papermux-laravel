#![cfg(feature = "liteparse")]

use laravel::testing::prelude::*;
use papermux_laravel::{
    Block, BlockKind, Capability, Content, Document, ExpectedExtraction, InputFormat,
    Page as DocumentPage, PaperMux, PaperMuxError, PaperMuxServiceProvider,
};
use serde_json::json;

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
    /// Extra page attributes and a content stream, such as [`show`] builds.
    /// `/F1` is Helvetica, `/F2` its bold and `/F3` Courier.
    Drawn(&'static str, String),
}

/// Shows text at a position in points, measured from the bottom left.
fn show(font: &str, size: u32, x: u32, y: u32, text: &str) -> String {
    format!("BT /{font} {size} Tf {x} {y} Td ({text}) Tj ET\n")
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
            Page::Drawn(_, content) => content.clone(),
        };
        let attributes = match page {
            Page::Drawn(attributes, _) => attributes,
            _ => "",
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] {attributes} \
             /Contents {} 0 R /Resources << /Font << /F1 3 0 R \
             /F2 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >> \
             /F3 << /Type /Font /Subtype /Type1 /BaseFont /Courier >> >> /XObject << /Im1 4 0 R >> >> >>",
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

/// Extracts a document with LiteParse as the application's default.
async fn document(source: Vec<u8>) -> Result<Document, PaperMuxError> {
    let app = application("liteparse");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    service.bytes(source, InputFormat::Pdf).document().await
}

/// The errors of both operations on a document that neither can extract.
async fn failures(source: Vec<u8>) -> [PaperMuxError; 2] {
    [
        markdown(source.clone()).await.unwrap_err(),
        document(source).await.unwrap_err(),
    ]
}

/// The blocks of each page, after checking that pages count from one.
fn pages(document: &Document) -> Vec<&[Block]> {
    let Content::Paginated(pages) = &document.content else {
        panic!("a PDF has pages");
    };
    for (index, page) in pages.iter().enumerate() {
        assert_eq!(page.number, index + 1);
    }
    assert_eq!(document.page_count(), Some(pages.len()));
    pages.iter().map(|page| page.blocks.as_slice()).collect()
}

#[laravel::test]
async fn the_tide_ledger_serializes_as_one_page_of_positioned_blocks() {
    let app = application("liteparse");
    app.boot().await.unwrap();
    let service = app.resolve::<PaperMux>().await;
    assert!(service.supports(InputFormat::Pdf, Capability::Document));
    assert!(!service.supports(InputFormat::Docx, Capability::Document));
    let document = service
        .bytes(LEDGER, InputFormat::Pdf)
        .document()
        .await
        .unwrap();
    assert_ledger_document(&document);
}

/// Text and geometry come from the fixture's generator, `tide-ledger.py`.
fn assert_ledger_document(document: &Document) {
    let mut actual = serde_json::to_value(document).unwrap();
    let blocks = actual["content"]["items"][0]["blocks"]
        .as_array_mut()
        .unwrap();
    // Left edges, and text baselines in points from the top of a 612 by 792
    // point page.
    for (index, left, baselines) in [
        (0, 57.0, vec![63.0]),
        (1, 57.0, vec![85.0]),
        (2, 57.0, vec![124.0]),
        (3, 78.0, vec![145.0, 161.0]),
        (4, 57.0, vec![194.0, 214.0, 234.0]),
        (5, 57.0, vec![262.0]),
    ] {
        let position = blocks[index]
            .as_object_mut()
            .unwrap()
            .remove("bounding_box")
            .unwrap();
        assert_eq!(position.as_object().unwrap().len(), 4);
        let side = |name: &str| position[name].as_f64().unwrap();
        assert!((side("x") - left / 612.0).abs() < 1e-3, "{position}");
        let (top, bottom) = (side("y"), side("y") + side("height"));
        for baseline in baselines {
            assert!(
                (top..=bottom).contains(&(baseline / 792.0)),
                "{index}: {position}"
            );
        }
        if index == 4 {
            // The table's ruled outline is exact.
            for (name, expected) in [
                ("y", 180.0 / 792.0),
                ("width", 140.0 / 612.0),
                ("height", 60.0 / 792.0),
            ] {
                assert!((side(name) - expected).abs() < 1e-6, "{position}");
            }
        }
    }
    let cell = |text: &str, is_header: bool| json!({"text": text, "row_span": 1, "column_span": 1, "is_header": is_header});
    assert_eq!(
        actual,
        json!({
            "format": "pdf",
            "title": "Tide Ledger",
            // What the generator wrote for an unnamed author and subject.
            "author": "anonymous",
            "subject": "unspecified",
            "content": {"type": "paginated", "items": [{"number": 1, "blocks": [
                {"kind": {"type": "heading", "value": {"text": "Tide Ledger", "level": 1}}},
                {"kind": {"type": "paragraph", "value":
                    "The copper buoy drifted toward the eastern shoal before dawn."}},
                {"kind": {"type": "heading", "value": {"text": "Crew Rotation", "level": 2}}},
                {"kind": {"type": "list", "value": {"ordered": false,
                    "items": ["Saltmarsh lookout", "Driftwood cartographer"]}}},
                {"kind": {"type": "table", "value": {"rows": [
                    {"cells": [cell("Watch", true), cell("Swell", true)]},
                    {"cells": [cell("Morning", false), cell("1.4 m", false)]},
                    {"cells": [cell("Evening", false), cell("2.1 m", false)]},
                ]}}},
                {"kind": {"type": "paragraph", "value": "Ledger closed at slack water."}},
            ]}]},
        })
    );
}

#[laravel::test]
async fn block_text_is_plain_and_keeps_literal_markup() {
    let lines = [
        show(
            "F1",
            12,
            72,
            700,
            "Rates a*b and _tide_ and <u>x</u> were noted by an architec-",
        ),
        show("F1", 12, 72, 686, "tural office. The well-"),
        show("F1", 12, 72, 672, "Known keeper signed"),
        show("F2", 12, 190, 672, "in bold"),
        show("F1", 12, 72, 620, "1. First berth"),
        show("F1", 12, 72, 604, "2. Second"),
        show("F2", 12, 131, 604, "berth *"),
        show("F1", 12, 72, 560, "- Copper lamp"),
    ];
    let document = document(pdf(&[Page::Drawn("", lines.concat())]))
        .await
        .unwrap();
    let kinds: Vec<_> = pages(&document)[0].iter().map(|b| b.kind.clone()).collect();
    assert_eq!(
        serde_json::to_value(kinds).unwrap(),
        json!([
            {"type": "paragraph", "value": "Rates a*b and _tide_ and <u>x</u> were noted by \
                an architectural office. The well-Known keeper signed in bold"},
            {"type": "list", "value": {"ordered": true, "items": ["First berth", "Second berth *"]}},
            {"type": "list", "value": {"ordered": false, "items": ["Copper lamp"]}},
        ])
    );
    // The PDF declares no metadata.
    assert_eq!(
        (document.title, document.author, document.subject),
        (None, None, None)
    );
}

#[laravel::test]
async fn columns_are_read_one_after_the_other() {
    // The PDF itself draws the columns side by side, a line at a time.
    let port = [
        "The port side keeps",
        "its lamps lit until",
        "every boat is home.",
    ];
    let starboard = [
        "The starboard side",
        "sleeps early and is",
        "dark before supper.",
    ];
    let lines: String = (700..)
        .step_by(14)
        .zip(port.iter().rev().zip(starboard.iter().rev()))
        .map(|(y, (left, right))| show("F1", 12, 72, y, left) + &show("F1", 12, 330, y, right))
        .collect();
    let document = document(pdf(&[Page::Drawn("", lines)])).await.unwrap();
    assert_eq!(
        texts(pages(&document)[0]),
        [port.join(" "), starboard.join(" ")]
    );
}

/// A ruled table with a row that spans every column, drawn from the top
/// left corner at (72, 700). The last cell is underlined.
fn ruled_table() -> String {
    let mut content = "0.5 w\n".to_owned();
    for (from, to) in [
        // Rows, then the outer edges.
        ((72, 700), (432, 700)),
        ((72, 678), (432, 678)),
        ((72, 656), (432, 656)),
        ((72, 634), (432, 634)),
        ((72, 612), (432, 612)),
        ((72, 700), (72, 612)),
        ((432, 700), (432, 612)),
        // No column rules cross the spanning row.
        ((192, 700), (192, 656)),
        ((312, 700), (312, 656)),
        ((192, 634), (192, 612)),
        ((312, 634), (312, 612)),
        ((318, 617), (336, 617)),
    ] {
        content += &format!("{} {} m {} {} l S\n", from.0, from.1, to.0, to.1);
    }
    for (font, x, y, text) in [
        ("F2", 78, 685, "Berth"),
        ("F2", 198, 685, "Vessel"),
        ("F2", 318, 685, "Draught"),
        ("F1", 78, 663, "A1"),
        ("F1", 198, 663, "Copper tern"),
        ("F1", 318, 663, "2.5"),
        (
            "F1",
            78,
            641,
            "Outer wall, closed to every visitor in winter",
        ),
        ("F1", 78, 619, "B1"),
        ("F1", 318, 619, "3.1"),
    ] {
        content += &show(font, 10, x, y, text);
    }
    content
}

#[laravel::test]
async fn a_table_keeps_spans_headers_and_empty_cells() {
    let document = document(pdf(&[Page::Drawn("", ruled_table())]))
        .await
        .unwrap();
    let [block] = pages(&document)[0] else {
        panic!("one table: {:?}", document.content);
    };
    let BlockKind::Table(table) = &block.kind else {
        panic!("{block:?}");
    };
    let rows: Vec<Vec<_>> = table
        .rows
        .iter()
        .map(|row| {
            row.cells
                .iter()
                .map(|cell| {
                    assert_eq!(cell.row_span, 1);
                    (cell.text.as_str(), cell.column_span, cell.is_header)
                })
                .collect()
        })
        .collect();
    let [header, body] = [Some(true), Some(false)];
    assert_eq!(
        rows,
        [
            vec![
                ("Berth", 1, header),
                ("Vessel", 1, header),
                ("Draught", 1, header)
            ],
            vec![("A1", 1, body), ("Copper tern", 1, body), ("2.5", 1, body)],
            vec![("Outer wall, closed to every visitor in winter", 3, body)],
            vec![("B1", 1, body), ("", 1, body), ("3.1", 1, body)],
        ]
    );
}

/// Each block's text, for pages without lists or tables.
fn texts(blocks: &[Block]) -> Vec<&str> {
    blocks
        .iter()
        .map(|block| match &block.kind {
            BlockKind::Heading { text, .. }
            | BlockKind::Paragraph(text)
            | BlockKind::Text(text) => text.as_str(),
            kind => panic!("{kind:?}"),
        })
        .collect()
}

#[laravel::test]
async fn typewritten_paragraphs_keep_their_text_without_a_shared_position() {
    // The engine gives each of these paragraphs the outline of all of them.
    let lines = [
        show(
            "F3",
            12,
            72,
            700,
            "The harbour closed at noon because of fog.",
        ),
        show(
            "F3",
            12,
            72,
            686,
            "Boats waited outside until the lamp was lit.",
        ),
        show(
            "F3",
            12,
            72,
            672,
            "Every keeper wrote a_note in the *ledger* that",
        ),
        show("F3", 12, 72, 658, "evening before the tide turned again."),
    ];
    let document = document(pdf(&[Page::Drawn("", lines.concat())]))
        .await
        .unwrap();
    let blocks = pages(&document)[0];
    assert_eq!(
        texts(blocks),
        [
            "The harbour closed at noon because of fog.",
            "Boats waited outside until the lamp was lit.",
            "Every keeper wrote a_note in the *ledger* that evening before the tide turned again.",
        ]
    );
    assert!(blocks.iter().all(|block| block.bounding_box.is_none()));
}

/// Courier lines the engine reads as one paragraph, 14 points apart from 720
/// points up the page.
fn typewritten_lines() -> (String, String) {
    let lines = [
        "The harbour closed at noon because of heavy fog and",
        "boats waited outside until the old lamp was lit and",
        "nobody on the quay could tell one hull from another",
        "while the bell kept ringing from the end of the pier",
        "so the keeper wrote down each sound and its bearing",
        "until the evening tide had turned and the air cleared",
        "and every master could find the channel once again",
        "without a pilot or a second lantern in the bows.",
    ];
    let content = lines
        .iter()
        .zip(0..)
        .map(|(line, index)| show("F3", 12, 72, 720 - 14 * index, line))
        .collect();
    (content, lines.join(" "))
}

#[laravel::test]
async fn typewritten_text_running_off_the_page_appears_once() {
    let line = "and the ledger says the lamp was lit before the tide rose over the lower steps";
    let content = [
        show("F3", 12, 72, 700, "Moored inside the old harbour wall"),
        show("F3", 12, 360, 686, line),
    ];
    let document = document(pdf(&[Page::Drawn("", content.concat())]))
        .await
        .unwrap();
    assert_eq!(
        texts(pages(&document)[0]),
        [format!("Moored inside the old harbour wall {line}")]
    );
}

#[laravel::test]
async fn a_watermark_across_typewritten_text_is_kept() {
    let (typed, paragraph) = typewritten_lines();
    let watermark = "BT /F1 40 Tf 0.707 0.707 -0.707 0.707 150 600 Tm (CONFIDENTIAL) Tj ET\n";
    let document = document(pdf(&[Page::Drawn("", typed + watermark)]))
        .await
        .unwrap();
    assert_eq!(
        texts(pages(&document)[0]),
        ["CONFIDENTIAL", paragraph.as_str()]
    );
}

#[laravel::test]
async fn a_margin_note_on_a_typewritten_row_does_not_repeat_the_row() {
    // The engine puts the note on the same line as the row it touches, once
    // a longer row further down reaches under it.
    let row = "The harbour closed at noon because of heavy fog outside";
    let below = "The harbour master signed this page on the evening of that same day";
    let mut content: String = (0..12)
        .map(|index| show("F3", 12, 72, 720 - 14 * index, row))
        .collect();
    content += "BT /F1 9 Tf 0 1 -1 0 520 600 Tm (Seen by auditor) Tj ET\n";
    content += &show("F3", 12, 72, 540, below);
    let document = document(pdf(&[Page::Drawn("", content)])).await.unwrap();
    let blocks = pages(&document)[0];
    assert_eq!(
        texts(blocks),
        [&[row; 12].join(" "), "Seen by auditor", below]
    );
    // It runs up the page from (520, 600), beside the rows and not over them.
    let position = blocks[1].bounding_box.expect("a position");
    assert!(position.x() > 0.8);
}

fn assert_position(block: &Block, [x, y, width, height]: [f64; 4]) {
    let position = block.bounding_box.expect("a position");
    for (actual, expected) in [
        (position.x(), x),
        (position.y(), y),
        (position.width(), width),
        (position.height(), height),
    ] {
        assert!((actual - expected).abs() < 1e-6, "{position:?}");
    }
}

#[laravel::test]
async fn positions_follow_the_page_as_displayed() {
    // The table spans 72 to 432 points across and 612 to 700 points up.
    let document = document(pdf(&[
        Page::Drawn("", ruled_table()),
        Page::Drawn("/Rotate 90", ruled_table()),
        Page::Drawn("/CropBox [36 396 486 756]", ruled_table()),
        Page::Drawn("/UserUnit 2", ruled_table()),
    ]))
    .await
    .unwrap();
    let pages = pages(&document);
    let upright = [72.0 / 612.0, 92.0 / 792.0, 360.0 / 612.0, 88.0 / 792.0];
    let turned = [612.0 / 792.0, 72.0 / 612.0, 88.0 / 792.0, 360.0 / 612.0];
    let cropped = [36.0 / 450.0, 56.0 / 360.0, 360.0 / 450.0, 88.0 / 360.0];
    for (blocks, expected) in pages.iter().zip([upright, turned, cropped, upright]) {
        assert!(matches!(blocks[0].kind, BlockKind::Table(_)));
        assert_position(&blocks[0], expected);
    }
}

#[laravel::test]
async fn text_mostly_outside_the_page_has_no_position() {
    let lines = [
        show("F1", 12, 72, 700, "Moored inside"),
        show("F1", 12, 580, 400, "Drifting far beyond the edge"),
    ];
    let document = document(pdf(&[Page::Drawn("", lines.concat())]))
        .await
        .unwrap();
    let blocks = pages(&document)[0];
    assert_eq!(
        texts(blocks),
        ["Moored inside", "Drifting far beyond the edge"]
    );
    assert!(blocks[0].bounding_box.is_some());
    assert_eq!(blocks[1].bounding_box, None);
}

#[laravel::test]
async fn a_table_reaching_the_page_edge_keeps_its_position() {
    for shift in ["180.1", "180.2", "180.3", "180.4", "180.7"] {
        let content = format!("1 0 0 1 {shift} 0 cm\n{}", ruled_table());
        let document = document(pdf(&[Page::Drawn("", content)])).await.unwrap();
        let block = &pages(&document)[0][0];
        assert!(matches!(block.kind, BlockKind::Table(_)));
        let position = block.bounding_box.expect(shift);
        assert!((position.x() + position.width() - 1.0).abs() < 1e-6);
    }
}

#[laravel::test]
async fn sideways_text_beside_upright_text_is_kept_as_unclassified_text() {
    // The engine leaves a margin note out of the blocks it reports.
    let content = [
        show(
            "F1",
            12,
            72,
            700,
            "The tide turned before the last boat left.",
        ),
        show("F1", 12, 72, 686, "Nobody on the quay had seen it go."),
        "BT /F1 12 Tf 0 1 -1 0 40 300 Tm (Filed in the margin) Tj ET\n".to_owned(),
        show("F1", 12, 72, 200, "Signed by the harbour master."),
    ]
    .concat();
    let document = document(pdf(&[Page::Drawn("", content)])).await.unwrap();
    let blocks = pages(&document)[0];
    assert_eq!(
        texts(blocks),
        [
            "Filed in the margin",
            "The tide turned before the last boat left. Nobody on the quay had seen it go.",
            "Signed by the harbour master.",
        ]
    );
    let note = &blocks[0];
    assert!(matches!(note.kind, BlockKind::Text(_)), "{note:?}");
    // It runs up the page from (40, 300), so its box is tall and narrow.
    let position = note.bounding_box.expect("a position");
    assert!((position.y() + position.height() - 492.0 / 792.0).abs() < 1e-3);
    assert!(position.height() > position.width() * 4.0);
    assert!((position.x()..=position.x() + position.width()).contains(&(40.0 / 612.0)));
}

#[laravel::test]
async fn a_blank_pdf_has_no_extractable_text() {
    for pages in [vec![Page::Blank], vec![Page::Blank, Page::Blank]] {
        let count = pages.len();
        for error in failures(pdf(&pages)).await {
            assert!(
                matches!(error, PaperMuxError::NoExtractableText),
                "{count} pages: {error:?}"
            );
        }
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
async fn marks_that_render_as_nothing_never_succeed_with_an_empty_result() {
    for mark in ["   ", "-"] {
        for error in failures(pdf(&[Page::Text(mark)])).await {
            assert!(
                matches!(error, PaperMuxError::NoExtractableText),
                "{mark:?}: {error:?}"
            );
        }
    }
}

#[laravel::test]
async fn a_scanned_permit_has_no_extractable_text_rather_than_needing_ocr() {
    let permit = include_bytes!("fixtures/scanned-permit.pdf");
    for error in failures(permit.to_vec()).await {
        assert!(
            matches!(error, PaperMuxError::NoExtractableText),
            "{error:?}"
        );
        assert_eq!(error.to_string(), "The document has no extractable text.");
    }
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
    let markdown = markdown(mixed_pdf()).await.unwrap();
    assert_eq!(markdown, "Alpha tern\n\nOmega gull");
}

fn mixed_pdf() -> Vec<u8> {
    pdf(&[
        Page::Scan,
        Page::Text("Alpha tern"),
        Page::Blank,
        Page::Figure,
        Page::Text("Omega gull"),
        Page::Scan,
    ])
}

#[laravel::test]
async fn a_mixed_pdf_keeps_its_empty_pages_at_their_numbers() {
    let document = document(mixed_pdf()).await.unwrap();
    let texts: Vec<_> = pages(&document).into_iter().map(texts).collect();
    assert_eq!(
        texts,
        [
            vec![],
            vec!["Alpha tern"],
            vec![],
            vec![],
            vec!["Omega gull"],
            vec![]
        ]
    );
}

#[laravel::test]
async fn text_repeated_on_every_page_is_kept() {
    let source = pdf(&[const { Page::Text("Harbour closed") }; 4]);
    let markdown = markdown(source.clone()).await.unwrap();
    assert_eq!(markdown.matches("Harbour closed").count(), 4, "{markdown}");
    let document = document(source).await.unwrap();
    for blocks in pages(&document) {
        assert_eq!(texts(blocks), ["Harbour closed"]);
    }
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
        assert_failed(pdf(&pages)).await;
    }
}

#[laravel::test]
async fn a_pdf_without_pages_is_not_a_complete_extraction() {
    assert_failed(pdf(&[])).await;
}

#[laravel::test]
async fn a_pdf_at_the_engine_page_cap_is_complete() {
    let mut pages: Vec<_> = (0..999).map(|_| Page::Blank).collect();
    pages.push(Page::Text("Thousandth tern"));
    let source = pdf(&pages);
    let document = document(source.clone()).await.unwrap();
    assert_eq!(document.page_count(), Some(1000));
    assert_eq!(texts(self::pages(&document)[999]), ["Thousandth tern"]);
    assert_eq!(markdown(source).await.unwrap(), "Thousandth tern");
}

#[laravel::test]
async fn a_pdf_beyond_the_engine_page_cap_is_rejected_rather_than_truncated() {
    let with_text: Vec<_> = (0..1001).map(|_| Page::Text(SENTINEL)).collect();
    assert_failed(pdf(&with_text)).await;

    // The dropped page is the only one with text, so the pages that were
    // processed look like a document without any.
    let mut text_last: Vec<_> = (0..1000).map(|_| Page::Blank).collect();
    text_last.push(Page::Text(SENTINEL));
    assert_failed(pdf(&text_last)).await;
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
        for error in failures(document).await {
            assert!(
                matches!(error, PaperMuxError::InvalidDocument),
                "{name}: {error:?}"
            );
            assert_sanitized(&error);
        }
    }
}

async fn assert_failed(source: Vec<u8>) {
    for error in failures(source).await {
        assert!(
            matches!(error, PaperMuxError::ExtractionFailed),
            "{error:?}"
        );
        assert_sanitized(&error);
    }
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

    let document = service
        .bytes(LEDGER, InputFormat::Pdf)
        .driver("liteparse")
        .document()
        .await
        .unwrap();
    assert_ledger_document(&document);
    // AnyDoc still offers PDFs as Markdown only, and says so before reading.
    assert!(!service.supports(InputFormat::Pdf, Capability::Document));
    let unread = service.disk("absent", "ledger.pdf").document().await;
    assert!(
        matches!(unread, Err(PaperMuxError::UnsupportedCapability)),
        "{unread:?}"
    );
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
    let document = service
        .bytes(LEDGER, InputFormat::Pdf)
        .driver("liteparse")
        .document()
        .await;
    assert!(
        matches!(document, Err(PaperMuxError::DriverUnavailable)),
        "{document:?}"
    );
    assert!(
        service
            .bytes(LEDGER, InputFormat::Pdf)
            .markdown()
            .await
            .unwrap()
            .contains("copper buoy")
    );
}

/// These tests run in parallel and share the process's one LiteParse slot, so
/// they wait for it however many there are and however long that takes.
/// `liteparse_capacity.rs` covers the limits themselves.
fn application(driver: &'static str) -> Application {
    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_env("PAPERMUX_DRIVER", driver)
        .with_env("PAPERMUX_MAX_INPUT_BYTES", "26214400")
        .with_env("PAPERMUX_TIMEOUT_SECONDS", "600")
        .with_env("PAPERMUX_ANYDOC_SLOTS", "2")
        .with_env("PAPERMUX_MAX_WAITING", "1000")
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

/// The same process then fails to boot the real driver, so PDFium really was
/// out of reach while the fake answered.
#[laravel::test]
#[ignore = "run in a separate process without PDFium on any loader path"]
async fn missing_pdfium_leaves_the_strict_fake_working() {
    let app = application("liteparse");
    let fake = app.swap(PaperMux::fake());
    app.boot().await.expect("the fake needs no engine");
    fake.with_document_driver("liteparse", [InputFormat::Pdf], [InputFormat::Pdf]);
    let expected = ExpectedExtraction::file("absent/ledger.pdf");
    let scoped = expected.clone().driver("liteparse");
    let programmed = Document::new(
        InputFormat::Pdf,
        Content::Paginated(vec![DocumentPage {
            number: 1,
            blocks: vec![Block::new(BlockKind::Text("Programmed".into()))],
        }]),
    );
    fake.returns(expected.clone(), "# Programmed")
        .returns_document(scoped.clone(), programmed.clone())
        .fails(scoped.clone(), PaperMuxError::NoExtractableText);

    let request = || fake.file("absent/ledger.pdf");
    assert_eq!(request().markdown().await.unwrap(), "# Programmed");
    // Still strict: the wrong operation fails and uses up no response.
    let wrong = tokio::spawn(request().document()).await;
    assert!(wrong.unwrap_err().is_panic());
    assert_eq!(
        request().driver("liteparse").document().await.unwrap(),
        programmed
    );
    let failed = request().driver("liteparse").markdown().await;
    assert!(
        matches!(failed, Err(PaperMuxError::NoExtractableText)),
        "{failed:?}"
    );
    fake.assert_extracted(expected)
        .assert_extracted(scoped)
        .assert_extracted_count(4);
    // A strict fake reports the unexpected request again when dropped.
    let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop((fake, app))));
    assert!(dropped.is_err());

    let error = application("liteparse").boot().await.unwrap_err();
    assert!(
        matches!(
            error.downcast_ref::<PaperMuxError>(),
            Some(PaperMuxError::DriverUnavailable)
        ),
        "{error:#}"
    );
}
