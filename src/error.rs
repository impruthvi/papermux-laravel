use laravel::errors::Status;

/// Why an extraction could not produce output.
///
/// Messages are fixed so diagnostics never include engine output, source
/// paths or document contents.
#[derive(Debug, thiserror::Error, Status)]
#[non_exhaustive]
pub enum PaperMuxError {
    /// The source could not be read.
    #[error("The document source could not be read.")]
    SourceUnreadable {
        /// The kind of I/O failure.
        kind: std::io::ErrorKind,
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

#[cfg(feature = "anydoc")]
impl PaperMuxError {
    pub(crate) fn from_anydoc(error: anydoc::ConvertError) -> Self {
        match error {
            anydoc::ConvertError::Io(error) => Self::SourceUnreadable { kind: error.kind() },
            _ => Self::ExtractionFailed,
        }
    }
}
