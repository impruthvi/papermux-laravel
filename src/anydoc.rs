//! The built-in AnyDoc driver. It may reject further mismatches its engine
//! can identify, but always before parsing.

use crate::{
    Block, BlockKind, Cell, Content, Document, DocumentDriver, Driver, Input, InputFormat,
    InvalidInputReason, PaperMuxError, Row, Table,
};
use anydoc::model::{self, CellSlot, Inline, inlines_to_plain_text};
use std::collections::HashMap;

/// Extracts Markdown or continuous documents in process with AnyDoc.
pub(crate) struct AnyDoc;

/// The engine format AnyDoc parses an input format as, or `None` for a
/// format it does not extract. This one mapping decides both what the
/// driver advertises and which parser runs, so the two cannot drift apart.
fn engine_format(format: InputFormat) -> Option<anydoc::Format> {
    // XLSX and XLS share AnyDoc's Excel parser; their different containers
    // were already told apart by signature.
    Some(match format {
        InputFormat::Docx => anydoc::Format::Docx,
        InputFormat::Doc => anydoc::Format::Doc,
        InputFormat::Odt => anydoc::Format::Odt,
        InputFormat::Rtf => anydoc::Format::Rtf,
        InputFormat::Epub => anydoc::Format::Epub,
        InputFormat::Pdf => anydoc::Format::Pdf,
        InputFormat::Xlsx | InputFormat::Xls => anydoc::Format::Excel,
        InputFormat::Ods => anydoc::Format::Ods,
        InputFormat::Csv => anydoc::Format::Csv,
        InputFormat::Pptx => anydoc::Format::Pptx,
        InputFormat::Ppt => anydoc::Format::Ppt,
        InputFormat::Odp => anydoc::Format::Odp,
    })
}

impl Driver for AnyDoc {
    /// AnyDoc's conversion takes nothing but the document and its format.
    type Options = ();

    fn supports(&self, format: InputFormat) -> bool {
        engine_format(format).is_some()
    }

    async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
        convert(input, |bytes, format| {
            anydoc::to_markdown_bytes(bytes, format)
        })
        .await
    }
}

impl DocumentDriver for AnyDoc {
    fn supports_document(&self, format: InputFormat) -> bool {
        format != InputFormat::Pdf
    }

    async fn document(&self, input: Input, (): &()) -> Result<Document, PaperMuxError> {
        let resolved = input.format();
        convert(input, move |bytes, format| {
            let mut native = anydoc::to_document(bytes, format)?;
            if native.notes.len() > 1 {
                let mut order = HashMap::new();
                note_order(&native.blocks, &mut order);
                native
                    .notes
                    .sort_by_key(|note| order.get(note.id.as_str()).copied().unwrap_or(usize::MAX));
            }
            let notes = native
                .notes
                .into_iter()
                .map(|note| BlockKind::Text(plain_text(note.blocks)));
            let blocks = native
                .blocks
                .into_iter()
                .filter_map(block_kind)
                .chain(notes)
                .map(Block::new)
                .collect();
            Ok(Document::new(resolved, Content::Continuous(blocks)))
        })
        .await
    }
}

fn note_order<'a>(blocks: &'a [model::Block], order: &mut HashMap<&'a str, usize>) {
    use model::Block as Native;
    for block in blocks {
        match block {
            Native::Heading { content, .. } | Native::Paragraph(content) => {
                inline_notes(content, order)
            }
            Native::BlockQuote(children) => note_order(children, order),
            Native::List(list) => {
                for item in &list.items {
                    note_order(&item.blocks, order);
                }
            }
            Native::Table(table) => {
                for slot in table.grid.iter().flatten() {
                    if let CellSlot::Origin(cell) = slot {
                        note_order(&cell.blocks, order);
                    }
                }
            }
            Native::Rule | Native::Math(_) | Native::CodeBlock { .. } => {}
        }
    }
}

fn inline_notes<'a>(content: &'a [Inline], order: &mut HashMap<&'a str, usize>) {
    for inline in content {
        match inline {
            Inline::NoteRef(id) => {
                let next = order.len();
                order.entry(id).or_insert(next);
            }
            Inline::Link { content, .. } => inline_notes(content, order),
            _ => {}
        }
    }
}

async fn convert<T: Send + 'static>(
    input: Input,
    parse: impl FnOnce(&[u8], anydoc::Format) -> Result<T, anydoc::ConvertError> + Send + 'static,
) -> Result<T, PaperMuxError> {
    let resolved = input.format();
    // PaperMux asks `supports` before reading, so this only fails for an
    // input built directly.
    let format = engine_format(resolved).ok_or(PaperMuxError::UnsupportedFormat)?;
    crate::extraction::spawn_blocking(move || {
        input.check_deadline()?;
        let bytes = input.bytes();
        // Formats sharing a ZIP or OLE container are told apart by the
        // identity their specifications designate: a package's `mimetype`
        // or main-part content type, or a compound file's content stream.
        // This reads only that identity, not the document. Content without
        // one, such as a bare ZIP archive, is not assumed to be anything
        // and is left to the parser to reject.
        //
        // AnyDoc never identifies plain text, and its PDF detection
        // accepts a header anywhere in the first kilobyte, which ordinary
        // text can contain. Plain text has already been checked for an
        // opening binary signature, so it skips this step.
        if !resolved.is_plain_text()
            && anydoc::Format::from_bytes(bytes).is_some_and(|detected| detected != format)
        {
            return Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatMismatch,
            });
        }
        // The format is named, so AnyDoc selects its parser without
        // sniffing the content again; it reads nothing beyond these bytes.
        input.check_deadline()?;
        parse(bytes, format).map_err(classify)
    })
    .await
    .unwrap_or_else(|error| match error.try_into_panic() {
        // A parser panic on the blocking thread is resumed here, inside
        // PaperMux's panic boundary, which turns it into
        // `ParserPanicked` without reading the payload. Resuming does
        // not run the panic hook again.
        Ok(payload) => std::panic::resume_unwind(payload),
        Err(_) => Err(PaperMuxError::ExtractionFailed),
    })
}

fn block_kind(block: model::Block) -> Option<BlockKind> {
    use model::Block as Native;
    Some(match block {
        Native::Heading { level, content, .. } => BlockKind::Heading {
            level: Some(level),
            text: inlines_to_plain_text(&content),
        },
        Native::Paragraph(content) => BlockKind::Paragraph(inlines_to_plain_text(&content)),
        Native::List(list) => BlockKind::List {
            ordered: list.ordered(),
            items: list
                .items
                .into_iter()
                .map(|item| plain_text(item.blocks))
                .collect(),
        },
        Native::Table(table) => BlockKind::Table(map_table(table)),
        Native::BlockQuote(blocks) => BlockKind::Text(plain_text(blocks)),
        Native::CodeBlock { text, .. } | Native::Math(text) => BlockKind::Text(text),
        Native::Rule => return None,
    })
}

fn map_table(table: model::Table) -> Table {
    let rows = table
        .grid
        .into_iter()
        .enumerate()
        .map(|(index, slots)| {
            let cells = slots
                .into_iter()
                .filter_map(|slot| {
                    let CellSlot::Origin(cell) = slot else {
                        return None;
                    };
                    Some(Cell {
                        text: plain_text(cell.blocks),
                        row_span: cell.row_span as usize,
                        column_span: cell.col_span as usize,
                        is_header: Some(index < table.header_rows),
                    })
                })
                .collect();
            Row { cells }
        })
        .collect();
    Table { rows }
}

fn plain_text(blocks: Vec<model::Block>) -> String {
    blocks
        .into_iter()
        .filter_map(block_kind)
        .map(|kind| match kind {
            BlockKind::Heading { text, .. }
            | BlockKind::Paragraph(text)
            | BlockKind::Text(text) => text,
            BlockKind::List { items, .. } => items.join("\n"),
            BlockKind::Table(table) => table
                .rows
                .into_iter()
                .map(|row| {
                    row.cells
                        .into_iter()
                        .map(|cell| cell.text)
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .collect::<Vec<_>>()
                .join("\n"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Maps AnyDoc's typed failure onto PaperMux's by variant, discarding its
/// message, which can quote document parts.
fn classify(error: anydoc::ConvertError) -> PaperMuxError {
    use anydoc::ConvertError;

    match error {
        ConvertError::NeedsOcr { pages, page_count } => {
            PaperMuxError::NeedsOcr { pages, page_count }
        }
        ConvertError::Malformed { .. }
        | ConvertError::MissingPart { .. }
        | ConvertError::Encrypted => PaperMuxError::InvalidDocument,
        // `Unsupported` cannot mean an unknown format here, since the format
        // is always named; AnyDoc uses it for a PDF that yields no text yet
        // reports no page needing OCR. That, `ResourceLimit`, `Io` and any
        // variant a later AnyDoc adds are failures of extraction, not
        // evidence that the input is damaged.
        _ => PaperMuxError::ExtractionFailed,
    }
}
