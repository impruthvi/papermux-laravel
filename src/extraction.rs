use std::fmt;
use std::path::PathBuf;

use laravel::http::UploadedFile;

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

    /// Starts an extraction from an uploaded file, without storing it first.
    ///
    /// Laravel streams each upload to a temporary file. The extraction takes
    /// a handle to that file, a cheap clone that shares it rather than
    /// copying its bytes, and reads it only when an output is requested.
    /// While the extraction holds the handle, the file stays in place, even
    /// after the request's own handles are dropped. Laravel deletes it once
    /// the last handle is gone, so nothing is left in application storage.
    ///
    /// The format hint is inferred from the extension of the name the client
    /// sent. Use [`format`](Extraction::format) for uploads without a usable
    /// extension. The client's name and content type are hints the client
    /// controls: the name is never used as a path, the content type is
    /// ignored, and content that detectably contradicts the format is
    /// rejected before parsing.
    ///
    /// The input size limit is enforced against the bytes read, not the
    /// upload's reported size. It is separate from Laravel's
    /// `LimitUploads`, which bounds the whole multipart form before the
    /// handler runs.
    ///
    /// Accepting an upload does not make it safe to extract: engines run in
    /// process, so only extract uploads from trusted or controlled sources.
    pub fn upload(&self, file: UploadedFile) -> Extraction {
        self.extraction(Source::Upload(file), None)
    }

    /// Starts an extraction from an object on a named Laravel storage disk,
    /// without downloading or storing it first.
    ///
    /// Only the names are kept until an output is requested. Then the disk is
    /// resolved from the application's storage configuration, the object is
    /// opened and its stream is read with the input size limit enforced, so an
    /// oversized object is rejected without being buffered in full. A disk
    /// that is not configured fails with
    /// [`DiskUnavailable`](PaperMuxError::DiskUnavailable): there is no
    /// fallback to the default disk.
    ///
    /// The format hint is inferred from the key's extension. Use
    /// [`format`](Extraction::format) for objects stored under opaque keys.
    /// The object's stored content type is ignored.
    pub fn disk(&self, disk: impl Into<String>, key: impl Into<String>) -> Extraction {
        self.extraction(
            Source::Disk {
                disk: disk.into(),
                key: key.into(),
            },
            None,
        )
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
    /// example for an object stored under an opaque key or an upload without
    /// an extension. The hint is not trusted: content that detectably
    /// contradicts it is rejected.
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
