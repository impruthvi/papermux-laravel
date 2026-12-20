use papermux_laravel::{
    Block, BlockKind, BoundingBox, Cell, Content, Document, InputFormat, Page, Row, Table,
};
use serde_json::json;

#[test]
fn debug_omits_metadata_and_plain_text_even_for_nested_values() {
    let cell = Cell {
        text: "private cell".into(),
        row_span: 1,
        column_span: 1,
        is_header: None,
    };
    let content = Content::Continuous(vec![Block::new(BlockKind::Text("private text".into()))]);
    let mut document = Document::new(InputFormat::Csv, content);
    document.author = Some("private author".into());
    assert!(!format!("{document:?} {:?} {cell:?}", document.content).contains("private"));
}

#[test]
fn paginated_content_preserves_layout_and_plain_text() {
    let mut heading = Block::new(BlockKind::Heading {
        level: Some(2),
        text: "Tides".into(),
    });
    heading.bounding_box = BoundingBox::new(0.25, 0.0, 0.5, 0.125);
    let blocks = vec![
        heading,
        Block::new(BlockKind::Paragraph("Morning".into())),
        Block::new(BlockKind::List {
            ordered: true,
            items: vec!["Low".into(), "High".into()],
        }),
        Block::new(BlockKind::Table(Table {
            rows: vec![Row {
                cells: vec![Cell {
                    text: "Meters".into(),
                    row_span: 2,
                    column_span: 3,
                    is_header: Some(true),
                }],
            }],
        })),
        Block::new(BlockKind::Heading {
            level: None,
            text: "Notes".into(),
        }),
        Block::new(BlockKind::List {
            ordered: false,
            items: vec!["West".into()],
        }),
    ];
    let mut document = Document::new(
        InputFormat::Pdf,
        Content::Paginated(vec![
            Page {
                number: 1,
                blocks: vec![],
            },
            Page { number: 2, blocks },
        ]),
    );
    document.title = Some("Ledger".into());
    document.author = Some("Sam".into());
    document.subject = Some("Water".into());
    assert_eq!(document.page_count(), Some(2));
    let value = serde_json::to_value(document).unwrap();
    assert_eq!(value["title"], "Ledger");
    assert_eq!(value["author"], "Sam");
    assert_eq!(value["subject"], "Water");
    assert_eq!(value["content"]["type"], "paginated");
    let pages = &value["content"]["items"];
    assert_eq!(pages[0], json!({"number":1,"blocks":[]}));
    assert_eq!(pages[1]["number"], 2);
    let blocks = &pages[1]["blocks"];
    assert_eq!(
        blocks[0]["bounding_box"],
        json!({"x":0.25,"y":0.0,"width":0.5,"height":0.125})
    );
    assert_eq!(
        blocks[0]["kind"],
        json!({"type":"heading","value":{"level":2,"text":"Tides"}})
    );
    assert_eq!(blocks[1]["kind"]["value"], "Morning");
    assert_eq!(
        blocks[2]["kind"]["value"],
        json!({"ordered":true,"items":["Low","High"]})
    );
    assert_eq!(
        blocks[3]["kind"]["value"]["rows"][0]["cells"][0],
        json!({"text":"Meters","row_span":2,"column_span":3,"is_header":true})
    );
    assert_eq!(blocks[4]["kind"]["value"], json!({"text":"Notes"}));
    assert_eq!(blocks[5]["kind"]["value"]["ordered"], false);
    assert!(BoundingBox::new(0.9, 0.0, 0.2, 0.5).is_none());
    assert!(BoundingBox::new(0.0, f64::NAN, 0.2, 0.5).is_none());
}

#[test]
fn continuous_text_has_no_page_count_or_invented_metadata() {
    let document = Document::new(
        InputFormat::Docx,
        Content::Continuous(vec![Block::new(BlockKind::Text("A & B".into()))]),
    );
    assert_eq!(document.page_count(), None);
    assert_eq!(
        serde_json::to_value(document).unwrap(),
        serde_json::json!({
            "format":"docx", "content":{"type":"continuous", "items":[{"kind":{"type":"text","value":"A & B"}}]}
        })
    );
}
