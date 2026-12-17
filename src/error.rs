use std::fmt;

use laravel::errors::Status;

/// Why an extraction could not produce output.
///
/// Messages are fixed so diagnostics never include engine output, source
/// paths or document contents.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum PaperMuxError {
    /// The source does not exist.
    #[error("The document source does not exist.")]
    SourceMissing,

    /// The source could not be read.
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

    /// The input cannot be extracted as supplied.
    #[error("The document input is invalid: {reason}.")]
    #[status(422)]
    InvalidInput {
        /// What is wrong with the input.
        reason: InvalidInputReason,
    },

    /// No driver is available to perform the extraction.
    #[error("No extraction driver is available.")]
    #[status(503)]
    DriverUnavailable,

    /// The engine could not extract the document.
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
