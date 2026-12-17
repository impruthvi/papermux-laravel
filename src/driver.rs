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

    let format = match input.format {
        InputFormat::Docx => anydoc::Format::Docx,
    };
    laravel::task::spawn_blocking(move || {
        // AnyDoc identifies packages by their declared identity (OPC content
        // types, ODF/EPUB `mimetype`), which catches an EPUB or XLSX that
        // passed the container signature check. Unidentifiable content is
        // left to the parser.
        if anydoc::Format::from_bytes(&input.bytes).is_some_and(|detected| detected != format) {
            return Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatMismatch,
            });
        }
        // The format is named, so AnyDoc selects its parser without sniffing
        // the content again; it reads nothing beyond these bytes.
        anydoc::to_markdown_bytes(&input.bytes, format).map_err(|_| PaperMuxError::ExtractionFailed)
    })
    .await
    .map_err(|_| PaperMuxError::ExtractionFailed)?
}

#[cfg(not(feature = "anydoc"))]
pub(crate) async fn markdown(_input: Input) -> Result<String, PaperMuxError> {
    Err(PaperMuxError::DriverUnavailable)
}
