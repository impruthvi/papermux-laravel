use crate::{Driver, Input, InputFormat, InvalidInputReason, PaperMuxError};
use liteparse::conversion::guess_extension_from_data;
use liteparse::types::{ParsedPage, PdfInput};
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
        crate::extraction::spawn_blocking(move || {
            input.check_deadline()?;
            if guess_extension_from_data(input.bytes()).as_deref() != Some("pdf") {
                return Err(PaperMuxError::InvalidInput {
                    reason: InvalidInputReason::FormatMismatch,
                });
            }
            ensure_ready()?;
            let parser = liteparse::LiteParse::new(LiteParseConfig {
                output_format: OutputFormat::Markdown,
                ocr_enabled: false,
                ocr_server_url: None,
                table_model: None,
                num_workers: 1,
                // By default the engine drops lines that repeat across pages,
                // even when they are a page's only text, and adds references
                // to images that PaperMux does not return.
                keep_headers_footers: true,
                image_mode: ImageMode::Off,
                quiet: true,
                ..Default::default()
            });
            input.check_deadline()?;
            let outcome = tokio::runtime::Handle::current()
                .block_on(parser.parse_input(PdfInput::Bytes(input.into_bytes())));
            // The engine's `text` also joins empty pages, with rules that the
            // document does not contain.
            let pages: Vec<_> = complete_pages(outcome)?
                .into_iter()
                .filter(has_text)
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
        .unwrap_or_else(|error| match error.try_into_panic() {
            Ok(payload) => std::panic::resume_unwind(payload),
            Err(_) => Err(PaperMuxError::ExtractionFailed),
        })
    }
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
    if !result.pages.iter().any(has_text) {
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

/// Whether a page yielded meaningful text. This reads the page's own text,
/// since assembled Markdown separates even empty pages with a rule.
fn has_text(page: &ParsedPage) -> bool {
    page.text
        .chars()
        .any(|character| !character.is_whitespace() && !character.is_control())
}
