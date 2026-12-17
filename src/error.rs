use std::fmt;

use laravel::errors::Status;

/// Why an extraction could not produce output.
///
/// Messages are fixed so diagnostics never include engine output, source
/// paths or document contents.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum PaperMuxError {
    /// The source does not exist. An upload is never missing: if its
    /// temporary file is gone, the upload is
    /// [`SourceUnreadable`](Self::SourceUnreadable).
    #[error("The document source does not exist.")]
    SourceMissing,

    /// The source could not be read, including an upload whose temporary
    /// file was removed or cannot be opened.
    #[error("The document source could not be read.")]
    SourceUnreadable {
        /// The kind of I/O failure.
        kind: std::io::ErrorKind,
    },

    /// The source has more bytes than the input size limit allows.
    #[error("The document exceeds the input size limit of {limit} bytes.")]
    #[status(413)]
    InputTooLarge {
        /// The limit in effect for the extraction, in bytes.
        limit: u64,
    },

    /// The input format is not one the extraction supports, such as a file
    /// whose extension names an unsupported format. Nothing is read.
    #[error("The document format is not supported.")]
    #[status(415)]
    UnsupportedFormat,

    /// The input was rejected before parsing, such as content that
    /// contradicts its format hint.
    #[error("The document input is invalid: {reason}.")]
    #[status(422)]
    InvalidInput {
        /// What is wrong with the input.
        reason: InvalidInputReason,
    },

    /// The engine read the document as its format and found it damaged,
    /// incomplete or encrypted.
    #[error("The document is damaged or cannot be read.")]
    #[status(422)]
    InvalidDocument,

    /// Pages of a PDF are scanned or image-only, so their text can only be
    /// recovered by optical character recognition, which the driver does not
    /// perform. No Markdown is returned, so output missing those pages never
    /// passes as complete.
    ///
    /// PaperMux reports this only when the engine does, and does not retry,
    /// switch drivers or run OCR in response.
    #[error("The document has {} of {page_count} pages that need OCR.", pages.len())]
    #[status(422)]
    NeedsOcr {
        /// The 1-indexed pages that need OCR, in ascending order.
        pages: Vec<u32>,
        /// The number of pages in the document.
        page_count: u32,
    },

    /// No driver is available to perform the extraction.
    #[error("No extraction driver is available.")]
    #[status(503)]
    DriverUnavailable,

    /// The engine could not extract the document for another reason, such as
    /// one of its safety limits or a PDF without text that it does not report
    /// as needing OCR.
    #[error("The document could not be extracted.")]
    #[status(422)]
    ExtractionFailed,
}

impl PaperMuxError {
    /// Classifies a failure to read a source.
    pub(crate) fn from_io(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::SourceMissing,
            kind => Self::SourceUnreadable { kind },
        }
    }

    /// Reclassifies a failure to read an upload's temporary file. The upload
    /// itself always exists, so a missing temporary file, such as one removed
    /// by a cleaner, means the upload can no longer be read.
    pub(crate) fn for_upload(self) -> Self {
        match self {
            Self::SourceMissing => Self::SourceUnreadable {
                kind: std::io::ErrorKind::NotFound,
            },
            error => error,
        }
    }
}

/// Why an input was rejected before parsing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InvalidInputReason {
    /// No format hint was supplied and none could be inferred from a filename.
    FormatHintMissing,

    /// The content detectably contradicts the format hint.
    FormatMismatch,
}

impl fmt::Display for InvalidInputReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::FormatHintMissing => "no format hint was supplied or inferred",
            Self::FormatMismatch => "the content does not match the format hint",
        })
    }
}
