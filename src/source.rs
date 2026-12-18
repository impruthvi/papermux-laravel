use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use laravel::http::UploadedFile;
use laravel::storage::Bytes;
use laravel::stream::{Stream, StreamExt};

use crate::extraction::Deadline;
use crate::{Input, InputFormat, InvalidInputReason, PaperMuxError};

/// Where an extraction's document comes from.
#[derive(Clone)]
pub(crate) enum Source {
    File(PathBuf),
    Bytes(Vec<u8>),
    /// A handle to the framework's temporary copy of an upload. Holding it
    /// keeps that file alive; Laravel deletes it once every handle is gone.
    Upload(UploadedFile),
    /// An object on a named Laravel storage disk. Only names are held: the
    /// disk is resolved and the object opened when an output is requested.
    Disk {
        disk: String,
        key: String,
    },
}

impl Source {
    /// The source's name for diagnostics, which never include its location or
    /// contents.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::File(_) => "file",
            Self::Bytes(_) => "bytes",
            Self::Upload(_) => "upload",
            Self::Disk { .. } => "disk",
        }
    }

    /// Reads at most `limit` bytes of the source as the already resolved
    /// `format`.
    ///
    /// Every rejection of the content happens here, so a driver never sees
    /// partial, oversized or contradicted input.
    pub(crate) async fn read(
        self,
        format: InputFormat,
        limit: u64,
        deadline: Deadline,
    ) -> Result<Input, PaperMuxError> {
        deadline.check()?;
        let bytes = match self {
            Self::Bytes(bytes) if exceeds(bytes.len(), limit) => {
                return Err(PaperMuxError::InputTooLarge { limit });
            }
            Self::Bytes(bytes) => bytes,
            Self::File(path) => read_blocking(deadline, move || read(&path, limit)).await?,
            // The handle moves into the read, so the temporary file outlives
            // it even if the caller has dropped every other handle.
            Self::Upload(file) => {
                read_blocking(deadline, move || {
                    read(file.path(), limit).map_err(PaperMuxError::for_upload)
                })
                .await?
            }
            Self::Disk { disk, key } => read_object(disk, &key, limit, deadline).await?,
        };
        deadline.check()?;
        if format.contradicted_by(&bytes) {
            return Err(PaperMuxError::InvalidInput {
                reason: InvalidInputReason::FormatMismatch,
            });
        }
        Ok(Input::new(bytes, format))
    }

    /// Rejects a source already known to exceed `limit`, without any I/O.
    ///
    /// Only in-memory bytes have a size before they are read; every other
    /// source is checked as it is read.
    pub(crate) fn check_known_size(&self, limit: u64) -> Result<(), PaperMuxError> {
        match self {
            Self::Bytes(bytes) if exceeds(bytes.len(), limit) => {
                Err(PaperMuxError::InputTooLarge { limit })
            }
            _ => Ok(()),
        }
    }

    /// Resolves the format hint without touching the source.
    ///
    /// An explicit hint takes precedence, so a filename is consulted only
    /// without one.
    pub(crate) fn format(&self, hint: Option<InputFormat>) -> Result<InputFormat, PaperMuxError> {
        let format = match (hint, self) {
            (Some(hint), _) => Some(hint),
            (None, Self::File(path)) => InputFormat::from_path(path)?,
            (None, Self::Bytes(_)) => None,
            // Only the client name's extension is consulted, as a hint; the
            // name is never opened.
            (None, Self::Upload(file)) => InputFormat::from_path(Path::new(file.client_name()))?,
            // The key's extension is a hint; the object's stored content
            // type is ignored.
            (None, Self::Disk { key, .. }) => InputFormat::from_path(Path::new(key))?,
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

/// Reads an object from a named disk, rejecting it as soon as it is known to
/// exceed `limit`.
async fn read_object(
    disk: String,
    key: &str,
    limit: u64,
    deadline: Deadline,
) -> Result<Vec<u8>, PaperMuxError> {
    // Disks belong to the application: outside its context there is none to
    // resolve, and Laravel's registry would panic.
    if laravel::context::Context::current().is_none() {
        return Err(PaperMuxError::DiskUnavailable);
    }
    // Resolve the disk off the async worker. Its registry is synchronous,
    // and a saturated blocking executor must not leave a deferred open
    // in Laravel's hands before we can check expiry.
    let disk = read_blocking(deadline, move || {
        laravel::storage::disk(&disk).map_err(|_| PaperMuxError::DiskUnavailable)
    })
    .await?;
    deadline.check()?;
    let object = disk
        .read_stream(key)
        .await
        .map_err(PaperMuxError::from_storage)?;
    deadline.check()?;
    collect_bounded(deadline, Some(object.metadata.size), object.stream, limit).await
}

/// Collects a stream of chunks, rejecting it as soon as it is known to exceed
/// `limit`.
///
/// A reported size over the limit is rejected before the first chunk is
/// polled. The chunks themselves are what enforce the limit: each is checked
/// before it is copied, so the buffer never holds or reserves more than
/// `limit` bytes, and the stream is dropped, ending the read, as soon as it
/// overflows. A stream that fails partway yields no bytes at all.
async fn collect_bounded(
    deadline: Deadline,
    reported: Option<u64>,
    mut stream: impl Stream<Item = laravel::Result<Bytes>> + Unpin,
    limit: u64,
) -> Result<Vec<u8>, PaperMuxError> {
    if reported.is_some_and(|len| len > limit) {
        return Err(PaperMuxError::InputTooLarge { limit });
    }
    let capacity = reported.unwrap_or(0);
    let mut bytes = Vec::with_capacity(usize::try_from(capacity).unwrap_or(0));
    loop {
        deadline.check()?;
        let Some(chunk) = stream.next().await else {
            break;
        };
        deadline.check()?;
        let chunk = chunk.map_err(PaperMuxError::from_stream)?;
        let len = bytes.len().saturating_add(chunk.len());
        if exceeds(len, limit) {
            return Err(PaperMuxError::InputTooLarge { limit });
        }
        if len > bytes.capacity() {
            // Grow geometrically, but never past the limit, so a reported
            // size that is absent or too small cannot reserve beyond it.
            let target = len
                .max(bytes.capacity().saturating_mul(2))
                .min(usize::try_from(limit).unwrap_or(usize::MAX));
            bytes.reserve_exact(target - bytes.len());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Runs a blocking read off the async worker threads.
async fn read_blocking<T: Send + 'static>(
    deadline: Deadline,
    read: impl FnOnce() -> Result<T, PaperMuxError> + Send + 'static,
) -> Result<T, PaperMuxError> {
    crate::extraction::spawn_blocking(move || {
        deadline.check()?;
        read()
    })
    .await
    .map_err(|_| PaperMuxError::ExtractionFailed)?
}

fn exceeds(len: usize, limit: u64) -> bool {
    u64::try_from(len).map_or(true, |len| len > limit)
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::pin::pin;
    use std::task::{Context, Poll, Waker};

    use laravel::storage::Bytes;
    use laravel::stream::{Stream, StreamExt, iter, once};

    use super::{Deadline, collect_bounded};
    use crate::PaperMuxError;

    fn deadline() -> Deadline {
        Deadline::start(std::time::Duration::from_secs(60)).unwrap()
    }

    /// Runs a future made only of ready streams to completion.
    fn ready<T>(future: impl Future<Output = T>) -> T {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("controlled streams are always ready"),
        }
    }

    fn chunks(sizes: &[usize]) -> Vec<laravel::Result<Bytes>> {
        sizes
            .iter()
            .map(|&size| Ok(Bytes::from(vec![7; size])))
            .collect()
    }

    /// A stream of `sizes` that fails the test if read past its end, where a
    /// reader that has already established overflow must have stopped.
    fn then_untouched(sizes: &[usize]) -> impl Stream<Item = laravel::Result<Bytes>> + Unpin {
        Box::pin(iter(chunks(sizes)).chain(once(async {
            panic!("the stream was read after overflow was established")
        })))
    }

    fn is_too_large(result: &Result<Vec<u8>, PaperMuxError>, expected: u64) -> bool {
        matches!(result, Err(PaperMuxError::InputTooLarge { limit }) if *limit == expected)
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_storage_chunk_ends_the_read_before_the_next_chunk() {
        let late = once(async {
            tokio::time::advance(std::time::Duration::from_secs(61)).await;
            Ok(Bytes::from_static(b"late"))
        });
        let stream = Box::pin(late.chain(then_untouched(&[])));
        let result = collect_bounded(deadline(), None, stream, 10).await;
        assert!(matches!(result, Err(PaperMuxError::Timeout)));
    }

    #[test]
    fn a_reported_size_over_the_limit_is_rejected_before_reading() {
        let result = ready(collect_bounded(
            deadline(),
            Some(11),
            then_untouched(&[]),
            10,
        ));

        assert!(is_too_large(&result, 10), "{result:?}");
    }

    #[test]
    fn an_exact_limit_stream_is_accepted_whatever_its_reported_size() {
        for reported in [Some(10), Some(0), Some(3), None] {
            let bytes = ready(collect_bounded(
                deadline(),
                reported,
                iter(chunks(&[4, 4, 2])),
                10,
            ))
            .unwrap_or_else(|error| panic!("{reported:?}: {error:?}"));

            assert_eq!(bytes, vec![7; 10], "{reported:?}");
        }
    }

    #[test]
    fn an_understated_or_missing_size_still_stops_at_the_first_byte_over() {
        for reported in [Some(0), Some(10), None] {
            let result = ready(collect_bounded(
                deadline(),
                reported,
                then_untouched(&[4, 4, 3]),
                10,
            ));

            assert!(is_too_large(&result, 10), "{reported:?}: {result:?}");
        }
    }

    #[test]
    fn an_overstated_size_reserves_no_more_than_the_limit() {
        // A reported size within the limit is only a capacity hint.
        let bytes = ready(collect_bounded(
            deadline(),
            Some(10),
            iter(chunks(&[2])),
            10,
        ))
        .expect("within the limit");

        assert_eq!(bytes.len(), 2);
        assert!(bytes.capacity() <= 10, "{}", bytes.capacity());
    }

    #[test]
    fn growth_without_a_reported_size_never_reserves_past_the_limit() {
        let bytes = ready(collect_bounded(
            deadline(),
            None,
            iter(chunks(&[1; 1000])),
            1000,
        ))
        .expect("at the limit");

        assert_eq!(bytes.len(), 1000);
        assert!(bytes.capacity() <= 1000, "{}", bytes.capacity());
    }

    #[test]
    fn a_stream_that_fails_partway_is_unreadable_and_yields_nothing() {
        let failure: laravel::Result<Bytes> = Err(laravel::Error::from(io::Error::new(
            io::ErrorKind::ConnectionReset,
            "can't read `s3://tenant-bucket/token-sk_live_51H.docx?X-Amz-Signature=abc`",
        )));
        let stream = iter(chunks(&[4]).into_iter().chain([failure]));

        let error =
            ready(collect_bounded(deadline(), None, stream, 10)).expect_err("the read failed");

        assert!(
            matches!(
                error,
                PaperMuxError::SourceUnreadable {
                    kind: io::ErrorKind::ConnectionReset
                }
            ),
            "{error:?}"
        );
        for diagnostic in [format!("{error:?}"), error.to_string()] {
            assert!(!diagnostic.contains("tenant-bucket"), "{diagnostic}");
            assert!(!diagnostic.contains("sk_live"), "{diagnostic}");
            assert!(!diagnostic.contains("Signature"), "{diagnostic}");
        }
    }

    #[test]
    fn a_failure_without_an_io_cause_is_still_unreadable() {
        let failure: laravel::Result<Bytes> = Err(laravel::Error::msg("bucket `secret` refused"));

        let error = ready(collect_bounded(deadline(), None, iter([failure]), 10))
            .expect_err("the read failed");

        assert!(
            matches!(
                error,
                PaperMuxError::SourceUnreadable {
                    kind: io::ErrorKind::Other
                }
            ),
            "{error:?}"
        );
    }
}
