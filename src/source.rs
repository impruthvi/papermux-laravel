use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use laravel::http::UploadedFile;

use crate::{InputFormat, InvalidInputReason, PaperMuxError};

/// Where an extraction's document comes from.
#[derive(Clone)]
pub(crate) enum Source {
    File(PathBuf),
    Bytes(Vec<u8>),
    /// A handle to the framework's temporary copy of an upload. Holding it
    /// keeps that file alive; Laravel deletes it once every handle is gone.
    Upload(UploadedFile),
}

/// A document ready for a driver: bytes within the input size limit and a
/// format the content does not contradict.
#[cfg_attr(
    not(feature = "anydoc"),
    expect(dead_code, reason = "only built-in drivers read input so far")
)]
pub(crate) struct Input {
    pub(crate) bytes: Vec<u8>,
    pub(crate) format: InputFormat,
}

impl Source {
    /// The source's name for diagnostics, which never include its location or
    /// contents.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::File(_) => "file",
            Self::Bytes(_) => "bytes",
            Self::Upload(_) => "upload",
        }
    }

    /// Resolves the format, then reads at most `limit` bytes of the source.
    ///
    /// Every rejection happens here, so a driver never sees partial,
    /// oversized or contradicted input.
    pub(crate) async fn resolve(
        self,
        hint: Option<InputFormat>,
        limit: u64,
    ) -> Result<Input, PaperMuxError> {
        let format = self.format(hint)?;
        let bytes = match self {
            Self::Bytes(bytes) if exceeds(bytes.len(), limit) => {
                return Err(PaperMuxError::InputTooLarge { limit });
            }
            Self::Bytes(bytes) => bytes,
            Self::File(path) => read_blocking(move || read(&path, limit)).await?,
            // The handle moves into the read, so the temporary file outlives
            // it even if the caller has dropped every other handle.
            Self::Upload(file) => {
                read_blocking(move || read(file.path(), limit).map_err(PaperMuxError::for_upload))
                    .await?
            }
        };
        if format.contradicted_by(&bytes) {
            return Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatMismatch,
            });
        }
        Ok(Input { bytes, format })
    }

    /// Resolves the format hint without touching the source.
    ///
    /// An explicit hint takes precedence, so a filename is consulted only
    /// without one.
    fn format(&self, hint: Option<InputFormat>) -> Result<InputFormat, PaperMuxError> {
        let format = match (hint, self) {
            (Some(hint), _) => Some(hint),
            (None, Self::File(path)) => InputFormat::from_path(path)?,
            (None, Self::Bytes(_)) => None,
            // Only the client name's extension is consulted, as a hint; the
            // name is never opened.
            (None, Self::Upload(file)) => InputFormat::from_path(Path::new(file.client_name()))?,
        };
        format.ok_or(PaperMuxError::InvalidInput {
            reason: InvalidInputReason::FormatHintMissing,
        })
    }
}

/// Reads a file, rejecting it as soon as it is known to exceed `limit`.
///
/// A regular file's reported size is checked before reading, but the read
/// itself is what enforces the limit: at most `limit + 1` bytes are buffered,
/// whatever the metadata says.
fn read(path: &Path, limit: u64) -> Result<Vec<u8>, PaperMuxError> {
    let file = File::open(path).map_err(PaperMuxError::from_io)?;
    let reported = file
        .metadata()
        .ok()
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.len());
    if reported.is_some_and(|len| len > limit) {
        return Err(PaperMuxError::InputTooLarge { limit });
    }

    let capacity = reported.unwrap_or(0).min(limit);
    let mut bytes = Vec::with_capacity(usize::try_from(capacity).unwrap_or(0));
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(PaperMuxError::from_io)?;
    if exceeds(bytes.len(), limit) {
        return Err(PaperMuxError::InputTooLarge { limit });
    }
    Ok(bytes)
}

/// Runs a blocking read off the async worker threads.
async fn read_blocking(
    read: impl FnOnce() -> Result<Vec<u8>, PaperMuxError> + Send + 'static,
) -> Result<Vec<u8>, PaperMuxError> {
    laravel::task::spawn_blocking(read)
        .await
        .map_err(|_| PaperMuxError::ExtractionFailed)?
}

fn exceeds(len: usize, limit: u64) -> bool {
    u64::try_from(len).map_or(true, |len| len > limit)
}
