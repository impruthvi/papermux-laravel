use std::fmt;
use std::path::PathBuf;

use crate::driver;
use crate::source::Source;
use crate::{InputFormat, PaperMuxError};

/// The injectable extraction service.
///
/// Resolve it with `Inject<PaperMux>` after registering
/// [`PaperMuxServiceProvider`](crate::PaperMuxServiceProvider).
#[derive(Debug, Clone)]
pub struct PaperMux {
    input_size_limit: u64,
}

impl PaperMux {
    /// The application's default input size limit: 25 MiB of source bytes.
    ///
    /// This is a limit on input, not a memory budget: it does not bound
    /// decompression or parser memory.
    pub const DEFAULT_INPUT_SIZE_LIMIT: u64 = 25 * 1024 * 1024;

    pub(crate) fn new() -> Self {
        Self {
            input_size_limit: Self::DEFAULT_INPUT_SIZE_LIMIT,
        }
    }

    /// Starts an extraction from a local file. Nothing is read until an
    /// output is requested.
    pub fn file(&self, path: impl Into<PathBuf>) -> Extraction {
        self.extraction(Source::File(path.into()), None)
    }

    /// Starts an extraction from a document already in memory. Bytes carry
    /// no filename, so the format must be named.
    pub fn bytes(&self, bytes: impl Into<Vec<u8>>, format: InputFormat) -> Extraction {
        self.extraction(Source::Bytes(bytes.into()), Some(format))
    }

    fn extraction(&self, source: Source, format: Option<InputFormat>) -> Extraction {
        Extraction {
            source,
            format,
            input_size_limit: self.input_size_limit,
        }
    }
}

/// A request for output from one document.
///
/// Building, cloning or dropping a request performs no I/O. When an output is
/// requested, the source is read with the input size limit enforced against
/// the bytes actually read, so an oversized source is rejected without being
/// buffered in full and nothing partial or oversized reaches the engine.
///
/// The input size limit counts source bytes only. It does not bound
/// decompression or the memory an engine uses while parsing; a small
/// compressed document can expand well beyond it.
#[derive(Clone)]
#[must_use = "an extraction does nothing until an output such as `markdown()` is awaited"]
pub struct Extraction {
    source: Source,
    format: Option<InputFormat>,
    input_size_limit: u64,
}

/// Shows the request's shape, never the source's location or contents.
impl fmt::Debug for Extraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Extraction")
            .field("source", &self.source.kind())
            .field("format", &self.format)
            .field("input_size_limit", &self.input_size_limit)
            .finish()
    }
}

impl Extraction {
    /// Names the input format instead of inferring it from the filename, for
    /// example for an object stored under an opaque key. The hint is not
    /// trusted: content that detectably contradicts it is rejected.
    pub fn format(mut self, format: InputFormat) -> Self {
        self.format = Some(format);
        self
    }

    /// Lowers the input size limit for this extraction only.
    ///
    /// The application's limit still applies, so a larger value has no
    /// effect. Input exactly at the limit is accepted.
    pub fn max_input_bytes(mut self, limit: u64) -> Self {
        self.input_size_limit = self.input_size_limit.min(limit);
        self
    }

    /// Extracts the document as Markdown.
    pub async fn markdown(self) -> Result<String, PaperMuxError> {
        driver::ensure_available()?;
        let input = self
            .source
            .resolve(self.format, self.input_size_limit)
            .await?;
        driver::markdown(input).await
    }
}
