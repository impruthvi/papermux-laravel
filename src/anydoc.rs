//! The built-in AnyDoc driver. It may reject further mismatches its engine
//! can identify, but always before parsing.

use crate::{Driver, Input, InputFormat, InvalidInputReason, PaperMuxError};

/// Extracts Markdown in process with the AnyDoc library.
pub(crate) struct AnyDoc;

impl Driver for AnyDoc {
    async fn markdown(&self, input: Input) -> Result<String, PaperMuxError> {
        let resolved = input.format();
        // XLSX and XLS share AnyDoc's Excel parser; their different containers
        // were already told apart by signature.
        let format = match resolved {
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
        };
        let bytes = input.into_bytes();
        laravel::task::spawn_blocking(move || {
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
                && anydoc::Format::from_bytes(&bytes).is_some_and(|detected| detected != format)
            {
                return Err(PaperMuxError::InvalidInput {
                    reason: InvalidInputReason::FormatMismatch,
                });
            }
            // The format is named, so AnyDoc selects its parser without
            // sniffing the content again; it reads nothing beyond these bytes.
            anydoc::to_markdown_bytes(&bytes, format).map_err(classify)
        })
        .await
        .map_err(|_| PaperMuxError::ExtractionFailed)?
    }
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
