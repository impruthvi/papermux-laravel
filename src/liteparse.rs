use crate::{
    Block, BlockKind, BoundingBox, Cell, Content, Document, DocumentDriver, Driver, Input,
    InputFormat, InvalidInputReason, Page, PaperMuxError, Row, Table,
};
use liteparse::conversion::guess_extension_from_data;
use liteparse::layout::{LayoutBlock, LayoutCell};
use liteparse::types::{ParsedPage, PdfInput, Rect, TextItem};
use liteparse::{LiteParseConfig, LiteParseError, OutputFormat, ParseResult, config::ImageMode};
use liteparse_pdfium::PdfiumError;

pub(crate) struct LiteParse;

pub(crate) fn ensure_ready() -> Result<(), PaperMuxError> {
    static READY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *READY.get_or_init(|| liteparse_pdfium::Library::try_init().map(drop).is_ok()) {
        Ok(())
    } else {
        Err(PaperMuxError::DriverUnavailable)
    }
}

impl Driver for LiteParse {
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        format == InputFormat::Pdf
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        extract(input, |input| {
            let config = LiteParseConfig {
                output_format: OutputFormat::Markdown,
                ..config()
            };
            // The engine's `text` also joins empty pages, with rules that the
            // document does not contain.
            let pages: Vec<_> = parse(input, config)?
                .into_iter()
                .filter(|page| has_text(&page.text))
                .map(|page| page.markdown)
                .filter(|markdown| !markdown.trim().is_empty())
                .collect();
            // A stray mark, such as a lone dash, renders as nothing.
            if pages.is_empty() {
                return Err(PaperMuxError::NoExtractableText);
            }
            Ok(pages.join("\n\n"))
        })
        .await
    }
}

impl DocumentDriver for LiteParse {
    fn supports_document(&self, format: InputFormat) -> bool {
        Driver::supports(self, format)
    }

    async fn document(&self, input: Input, (): &()) -> Result<Document, PaperMuxError> {
        extract(input, |input| {
            let format = input.format();
            let [title, author, subject] = metadata(input.bytes());
            let config = LiteParseConfig {
                output_format: OutputFormat::Text,
                extract_blocks: true,
                ..config()
            };
            let pages: Vec<_> = parse(input, config)?
                .iter()
                .map(|page| Page {
                    number: page.page_number,
                    blocks: page_blocks(page),
                })
                .collect();
            // As with Markdown, a stray mark leaves nothing to return.
            if pages.iter().all(|page| page.blocks.is_empty()) {
                return Err(PaperMuxError::NoExtractableText);
            }
            let mut document = Document::new(format, Content::Paginated(pages));
            document.title = title;
            document.author = author;
            document.subject = subject;
            Ok(document)
        })
        .await
    }
}

/// Runs one operation on a blocking thread, once the input is known to be a
/// PDF and the engine ready.
async fn extract<T: Send + 'static>(
    input: Input,
    operation: impl FnOnce(Input) -> Result<T, PaperMuxError> + Send + 'static,
) -> Result<T, PaperMuxError> {
    crate::extraction::spawn_blocking(move || {
        input.check_deadline()?;
        if guess_extension_from_data(input.bytes()).as_deref() != Some("pdf") {
            return Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatMismatch,
            });
        }
        ensure_ready()?;
        operation(input)
    })
    .await
    .unwrap_or_else(|error| match error.try_into_panic() {
        Ok(payload) => std::panic::resume_unwind(payload),
        Err(_) => Err(PaperMuxError::ExtractionFailed),
    })
}

/// The settings every operation shares.
fn config() -> LiteParseConfig {
    LiteParseConfig {
        ocr_enabled: false,
        ocr_server_url: None,
        table_model: None,
        num_workers: 1,
        // By default the engine drops lines that repeat across pages, even
        // when they are a page's only text, and adds references to images
        // that PaperMux does not return.
        keep_headers_footers: true,
        image_mode: ImageMode::Off,
        quiet: true,
        ..Default::default()
    }
}

fn parse(input: Input, config: LiteParseConfig) -> Result<Vec<ParsedPage>, PaperMuxError> {
    let parser = liteparse::LiteParse::new(config);
    input.check_deadline()?;
    complete_pages(
        tokio::runtime::Handle::current()
            .block_on(parser.parse_input(PdfInput::Bytes(input.into_bytes()))),
    )
}

/// The failure policy for every operation: returns all of the document's
/// pages, in order and including empty ones, or an error. It never returns
/// part of a document.
fn complete_pages(
    outcome: Result<ParseResult, LiteParseError>,
) -> Result<Vec<ParsedPage>, PaperMuxError> {
    let result = outcome.map_err(classify)?;
    // The engine reports success after dropping the pages beyond its
    // `max_pages`, 1,000 by default, but `total_pages` still counts them.
    let complete = result.page_errors.is_empty()
        && result.total_pages > 0
        && result
            .pages
            .iter()
            .map(|page| page.page_number)
            .eq(1..=result.total_pages as usize);
    // Only a complete result can show that the document has no text.
    if !complete {
        return Err(PaperMuxError::ExtractionFailed);
    }
    if !result.pages.iter().any(|page| has_text(&page.text)) {
        return Err(PaperMuxError::NoExtractableText);
    }
    Ok(result.pages)
}

/// Maps LiteParse's typed failure onto PaperMux's by variant, discarding its
/// message, which can quote document parts.
fn classify(error: LiteParseError) -> PaperMuxError {
    match error {
        // PDFium reports these only when it cannot open the document. A page
        // that fails to load afterwards does not prove the input is damaged.
        LiteParseError::Pdf(
            PdfiumError::InvalidFormat
            | PdfiumError::PasswordRequired
            | PdfiumError::UnsupportedSecurity,
        ) => PaperMuxError::InvalidDocument,
        _ => PaperMuxError::ExtractionFailed,
    }
}

/// Whether text is meaningful. For a page, ask of its own text, since
/// assembled Markdown separates even empty pages with a rule.
fn has_text(text: &str) -> bool {
    text.chars()
        .any(|character| !character.is_whitespace() && !character.is_control())
}

/// The title, author and subject the PDF declares. The parse result leaves
/// them out, so this opens the document without reading its pages. A document
/// that cannot be opened has none, and parsing it then reports why.
fn metadata(bytes: &[u8]) -> [Option<String>; 3] {
    let Ok(library) = liteparse_pdfium::Library::try_init() else {
        return Default::default();
    };
    let Ok(document) = library.load_document_from_bytes(bytes, None) else {
        return Default::default();
    };
    ["Title", "Author", "Subject"].map(|name| {
        document
            .meta_text(name)
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    })
}

/// Maps the page's native layout blocks, which are in reading order, and
/// puts back the lines the engine left out of them.
fn page_blocks(page: &ParsedPage) -> Vec<Block> {
    let natives = page.blocks.as_deref().unwrap_or_default();
    let mut left_out = left_out_lines(page, natives).into_iter().peekable();
    let mut blocks: Vec<Block> = Vec::new();
    for (index, native) in natives.iter().enumerate() {
        let continues_list = index > 0
            && native.kind == "list_item"
            && natives[index - 1].kind == "list_item"
            && left_out.peek().is_none_or(|(before, _)| *before > index);
        while let Some((_, line)) = left_out.next_if(|(before, _)| *before <= index) {
            blocks.push(line);
        }
        let Some(block) = map_block(page, native) else {
            continue;
        };
        let separate = match blocks.last_mut() {
            Some(list) if continues_list => join_list(list, block),
            _ => Some(block),
        };
        blocks.extend(separate);
    }
    blocks.extend(left_out.map(|(_, line)| line));
    blocks
}

/// The readable text that no native block accounts for, such as a sideways
/// note in the margin, line by line, each with the index of the block it goes
/// before.
fn left_out_lines(page: &ParsedPage, natives: &[LayoutBlock]) -> Vec<(usize, Block)> {
    let lines = &page.projected_lines;
    let mut typewritten = Typewritten::new(natives);
    let mut owners: Vec<Option<usize>> = lines
        .iter()
        .map(|line| {
            natives.iter().rposition(|native| {
                let known = &native.text_item_indices;
                let from_block = |item: &usize| known.binary_search(item).is_ok();
                line.span_item_indices.iter().any(from_block)
            })
        })
        .collect();
    // Longest first, so that a short line cannot take part of a longer one.
    let mut unowned: Vec<_> = (0..lines.len())
        .filter(|&line| owners[line].is_none())
        .collect();
    unowned.sort_by_key(|&line| std::cmp::Reverse(lines[line].text.len()));
    for line in unowned {
        owners[line] = typewritten.take(&lines[line].text);
    }

    let mut next = 0;
    let mut left_out = Vec::new();
    for (line, mut owner) in lines.iter().zip(owners) {
        let mut items = Vec::new();
        if owner.is_none() {
            // The engine can put a sideways note on the row it touches, which
            // leaves only a part of the line without a block.
            for &item in &line.span_item_indices {
                let text = page.text_items.get(item).map(|item| item.text.as_str());
                match typewritten.take(text.unwrap_or_default()) {
                    Some(taken) => owner = owner.max(Some(taken)),
                    None => items.push(item),
                }
            }
        }
        if let Some(owner) = owner {
            next = next.max(owner + 1);
        }
        let text = if owner.is_none() {
            collapse(&line.text)
        } else {
            let texts: Vec<_> = source_items(page, &items)
                .map(|item| item.text.as_str())
                .collect();
            collapse(&texts.join(" "))
        };
        if text.contains(char::is_alphanumeric) {
            let mut bounds = None;
            for item in source_items(page, &items) {
                let bounds_of_item = Rect {
                    x: item.x,
                    y: item.y,
                    width: item.width,
                    height: item.height,
                };
                Rect::extend(&mut bounds, &bounds_of_item);
            }
            left_out.push((
                next,
                Block {
                    kind: BlockKind::Text(text),
                    bounding_box: bounds.and_then(|bounds| position(page, &bounds, &items)),
                },
            ));
        }
    }
    left_out
}

/// The text of the typewritten paragraphs, by block, that no line has claimed
/// yet. These paragraphs do not name their source text, and their outline can
/// also hold text that is not theirs, but they repeat their lines exactly.
struct Typewritten(Vec<(usize, String)>);

impl Typewritten {
    fn new(natives: &[LayoutBlock]) -> Self {
        let paragraphs = natives.iter().enumerate().filter(|(_, native)| {
            native.kind == "paragraph" && native.text_item_indices.is_empty()
        });
        Self(
            paragraphs
                .map(|(index, native)| {
                    let text = unescape(native.text.as_deref().unwrap_or_default());
                    (index, without_spaces(&text))
                })
                .collect(),
        )
    }

    /// Claims one occurrence of the text and returns the block that has it.
    fn take(&mut self, text: &str) -> Option<usize> {
        let text = without_spaces(text);
        if text.is_empty() {
            return None;
        }
        self.0.iter_mut().find_map(|(index, unclaimed)| {
            let start = unclaimed.find(&text)?;
            // The space keeps the text on either side from reading as one.
            unclaimed.replace_range(start..start + text.len(), " ");
            Some(*index)
        })
    }
}

fn without_spaces(text: &str) -> String {
    text.split_whitespace().collect()
}

fn source_items<'a>(
    page: &'a ParsedPage,
    items: &'a [usize],
) -> impl Iterator<Item = &'a TextItem> {
    items.iter().filter_map(|&item| page.text_items.get(item))
}

/// Single spaces instead of the padding that lines up the engine's columns.
fn collapse(line: &str) -> String {
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The engine reports list items one by one. Adds an item to the list before
/// it, or returns it when it starts a list of the other kind.
fn join_list(list: &mut Block, item: Block) -> Option<Block> {
    match (&mut list.kind, item.kind) {
        (
            BlockKind::List { ordered, items },
            BlockKind::List {
                ordered: item_ordered,
                items: item_texts,
            },
        ) if *ordered == item_ordered => {
            items.extend(item_texts);
            list.bounding_box = list
                .bounding_box
                .zip(item.bounding_box)
                .and_then(|(list, item)| union(list, item));
            None
        }
        (_, kind) => Some(Block { kind, ..item }),
    }
}

fn union(a: BoundingBox, b: BoundingBox) -> Option<BoundingBox> {
    let (x, y) = (a.x().min(b.x()), a.y().min(b.y()));
    let right = (a.x() + a.width()).max(b.x() + b.width());
    let bottom = (a.y() + a.height()).max(b.y() + b.height());
    BoundingBox::new(x, y, right - x, bottom - y)
}

/// Maps one native block, or `None` for one without readable content, such
/// as a rule.
fn map_block(page: &ParsedPage, native: &LayoutBlock) -> Option<Block> {
    let kind = match native.kind.as_str() {
        "rule" | "figure" => return None,
        "table" | "merged_table" => BlockKind::Table(map_table(page, native)),
        kind => {
            let text = match &native.lines {
                Some(lines) => lines.join("\n"),
                None => plain_text(page, native),
            };
            if !has_text(&text) {
                return None;
            }
            match kind {
                "heading" => BlockKind::Heading {
                    text,
                    level: native.level,
                },
                "paragraph" => BlockKind::Paragraph(text),
                "list_item" => BlockKind::List {
                    ordered: native.ordered.unwrap_or_default(),
                    items: vec![text],
                },
                // Code and grids the engine could not read as tables.
                _ => BlockKind::Text(text),
            }
        }
    };
    Some(Block {
        kind,
        bounding_box: native
            .bbox
            .as_ref()
            .and_then(|bounds| position(page, bounds, &native.text_item_indices)),
    })
}

/// The block's text as the page has it. The engine's own `text` is Markdown,
/// with emphasis and escapes, so this reads the lines it came from. Only
/// typewritten paragraphs do not say which lines those are, and their text
/// is escaped but never styled.
fn plain_text(page: &ParsedPage, native: &LayoutBlock) -> String {
    if native.text_item_indices.is_empty() {
        return unescape(native.text.as_deref().unwrap_or_default());
    }
    let mut text = String::new();
    for line in &page.projected_lines {
        let from_block = |item: &usize| native.text_item_indices.binary_search(item).is_ok();
        if line.span_item_indices.iter().any(from_block) {
            append_line(&mut text, &collapse(&line.text));
        }
    }
    match &native.marker {
        Some(marker) => text
            .strip_prefix(marker.as_str())
            .map_or(text.as_str(), str::trim_start)
            .to_owned(),
        None => text,
    }
}

/// Reverts the only escapes the engine writes: a backslash before `*`, `_`
/// or another backslash.
fn unescape(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        let escaped = characters.next_if(|next| character == '\\' && "\\*_".contains(*next));
        plain.push(escaped.unwrap_or(character));
    }
    plain
}

/// Continues text on the next line, joining a word the line break split as
/// the engine does: a hyphen before a lowercase letter goes, any other keeps
/// the token together.
fn append_line(text: &mut String, line: &str) {
    let mut before = text.chars().rev();
    let hyphenated = before.next() == Some('-');
    let stem = before.next().filter(|_| hyphenated);
    if stem.is_some_and(char::is_alphabetic) && line.starts_with(char::is_lowercase) {
        text.pop();
    } else if !text.is_empty() && !stem.is_some_and(char::is_alphanumeric) {
        text.push(' ');
    }
    text.push_str(line);
}

fn map_table(page: &ParsedPage, native: &LayoutBlock) -> Table {
    // The engine leads with header rows when it recognizes any.
    let header_rows = native
        .header_rows
        .unwrap_or(usize::from(native.header.is_some()));
    let rows = native.header.iter().chain(native.rows.iter().flatten());
    Table {
        rows: rows
            .enumerate()
            .map(|(index, cells)| Row {
                cells: cells
                    .iter()
                    .map(|cell| Cell {
                        text: cell_text(page, cell),
                        row_span: cell.rowspan.unwrap_or(1).into(),
                        column_span: cell.colspan.unwrap_or(1).into(),
                        is_header: (header_rows > 0).then_some(index < header_rows),
                    })
                    .collect(),
            })
            .collect(),
    }
}

/// The cell's text without the markers the engine adds for underlined and
/// struck text. A marker the page itself shows stays. Cells can split a line
/// between them, so unlike [`plain_text`] this cannot start from the lines.
fn cell_text(page: &ParsedPage, native: &LayoutCell) -> String {
    let mut text = native.text.trim().to_owned();
    for marker in ["<u>", "</u>", "~~"] {
        let literal =
            source_items(page, &native.text_item_indices).any(|item| item.text.contains(marker));
        if !literal {
            text = text.replace(marker, "");
        }
    }
    text
}

/// The bounds as fractions of the page. The engine measures in points from
/// the top left of the page as displayed, after any crop box, rotation and
/// user unit.
///
/// A position is dropped unless it holds the text it stands for. The engine
/// clips text outside the page to a sliver at its edge, and gives typewritten
/// paragraphs, which name no source text, a shared outline.
fn position(page: &ParsedPage, bounds: &Rect, items: &[usize]) -> Option<BoundingBox> {
    let (left, top) = (bounds.x.max(0.0), bounds.y.max(0.0));
    let right = (bounds.x + bounds.width).min(page.page_width);
    let bottom = (bounds.y + bounds.height).min(page.page_height);
    // The middle of each piece of text, allowing for rounding to a point.
    let holds = |item: &TextItem| {
        (left - 1.0..=right + 1.0).contains(&(item.x + item.width / 2.0))
            && (top - 1.0..=bottom + 1.0).contains(&(item.y + item.height / 2.0))
    };
    if items.is_empty() || !source_items(page, items).all(holds) {
        return None;
    }
    let across = |x: f32| f64::from(x) / f64::from(page.page_width);
    let down = |y: f32| f64::from(y) / f64::from(page.page_height);
    BoundingBox::new(
        across(left),
        down(top),
        across(right) - across(left),
        down(bottom) - down(top),
    )
}
