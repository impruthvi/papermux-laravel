//! The built-in engine adapter. It receives only resolved input: bytes within
//! the input size limit and a format their container signature does not
//! contradict. It may reject further mismatches its engine can identify, but
//! always before parsing.

use crate::PaperMuxError;
use crate::source::Input;

/// Fails before any source I/O when no driver can perform the extraction.
pub(crate) fn ensure_available() -> Result<(), PaperMuxError> {
    if cfg!(feature = "anydoc") {
        Ok(())
    } else {
        Err(PaperMuxError::DriverUnavailable)
    }
}

#[cfg(feature = "anydoc")]
pub(crate) async fn markdown(input: Input) -> Result<String, PaperMuxError> {
    use crate::{InputFormat, InvalidInputReason};

    // XLSX and XLS share AnyDoc's Excel parser; their different containers
    // were already told apart by signature.
    let format = match input.format {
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
    laravel::task::spawn_blocking(move || {
        // Formats sharing a ZIP or OLE container are told apart by the
        // identity their specifications designate: a package's `mimetype` or
        // main-part content type, or a compound file's content stream. This
        // reads only that identity, not the document. Content without one,
        // such as a bare ZIP archive, is not assumed to be anything and is
        // left to the parser to reject.
        //
        // AnyDoc never identifies plain text, and its PDF detection accepts
        // a header anywhere in the first kilobyte, which ordinary text can
        // contain. Plain text has already been checked for an opening binary
        // signature, so it skips this step.
        if !input.format.is_plain_text()
            && anydoc::Format::from_bytes(&input.bytes).is_some_and(|detected| detected != format)
        {
            return Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatMismatch,
            });
        }
        // The format is named, so AnyDoc selects its parser without sniffing
        // the content again; it reads nothing beyond these bytes.
        anydoc::to_markdown_bytes(&input.bytes, format).map_err(classify)
    })
    .await
    .map_err(|_| PaperMuxError::ExtractionFailed)?
}

/// Maps AnyDoc's typed failure onto PaperMux's by variant, discarding its
/// message, which can quote document parts.
#[cfg(feature = "anydoc")]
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

#[cfg(not(feature = "anydoc"))]
pub(crate) async fn markdown(_input: Input) -> Result<String, PaperMuxError> {
    Err(PaperMuxError::DriverUnavailable)
}
