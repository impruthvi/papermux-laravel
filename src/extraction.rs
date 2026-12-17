use std::path::PathBuf;

use crate::PaperMuxError;

/// The injectable extraction service.
///
/// Resolve it with `Inject<PaperMux>` after registering
/// [`PaperMuxServiceProvider`](crate::PaperMuxServiceProvider).
#[derive(Debug, Clone)]
pub struct PaperMux {
    _private: (),
}

impl PaperMux {
    pub(crate) fn new() -> Self {
        Self { _private: () }
    }

    /// Starts an extraction from a local file. Nothing is read until an
    /// output is requested.
    pub fn file(&self, path: impl Into<PathBuf>) -> Extraction {
        Extraction { path: path.into() }
    }
}

/// A request for output from one document.
#[derive(Debug, Clone)]
#[must_use = "an extraction does nothing until an output such as `markdown()` is awaited"]
pub struct Extraction {
    path: PathBuf,
}

impl Extraction {
    /// Extracts the document as Markdown.
    pub async fn markdown(self) -> Result<String, PaperMuxError> {
        markdown(self.path).await
    }
}

#[cfg(feature = "anydoc")]
async fn markdown(path: PathBuf) -> Result<String, PaperMuxError> {
    laravel::task::spawn_blocking(move || anydoc::to_markdown(path))
        .await
        .map_err(|_| PaperMuxError::ExtractionFailed)?
        .map_err(PaperMuxError::from_anydoc)
}

#[cfg(not(feature = "anydoc"))]
async fn markdown(_path: PathBuf) -> Result<String, PaperMuxError> {
    Err(PaperMuxError::DriverUnavailable)
}
