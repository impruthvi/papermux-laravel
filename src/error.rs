use std::fmt;

use laravel::errors::Status;

use crate::driver::built_in;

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
    /// file was removed or cannot be opened, a storage key the disk rejects,
    /// such as one leaving its root, and a storage stream that fails partway.
    /// Only the I/O error kind is kept, never the storage error's message.
    #[error("The document source could not be read.")]
    SourceUnreadable {
        /// The kind of I/O failure.
        kind: std::io::ErrorKind,
    },

    /// The named storage disk is not configured, or its configuration is
    /// invalid, such as an S3 disk in a build without Laravel's `s3` feature,
    /// or the extraction runs outside the [application
    /// context](crate#application-context), where no disk can be resolved.
    /// PaperMux never falls back to another disk.
    #[error("The storage disk is not available.")]
    DiskUnavailable,

    /// The source has more bytes than the input size limit allows.
    #[error("The document exceeds the input size limit of {limit} bytes.")]
    #[status(413)]
    InputTooLarge {
        /// The limit in effect for the extraction, in bytes.
        limit: u64,
    },

    /// The input format is not one the extraction supports: a file whose
    /// extension names no [`InputFormat`](crate::InputFormat), or a format
    /// the selected driver does not extract as Markdown, as
    /// [`PaperMux::supports`](crate::PaperMux::supports) reports. Nothing is
    /// read and no parser runs.
    #[error("The document format is not supported.")]
    #[status(415)]
    UnsupportedFormat,

    /// The driver reads this format but does not offer the requested operation.
    #[error("The requested operation is not supported for this document format.")]
    #[status(415)]
    UnsupportedCapability,

    /// The input was rejected before parsing, such as content that
    /// contradicts its format hint.
    #[error("The document input is invalid: {reason}.")]
    #[status(422)]
    InvalidInput {
        /// What is wrong with the input.
        reason: InvalidInputReason,
    },

    /// The extraction's driver options were rejected before the source was
    /// read, so no parser ran. Only the problem is reported, never the
    /// options' values.
    #[error("The extraction options are invalid: {problem}.")]
    #[status(422)]
    InvalidOptions {
        /// What is wrong with the options.
        problem: OptionsProblem,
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

    /// The engine processed every page of a PDF and found no meaningful text.
    ///
    /// The document may be blank or scanned: the engine cannot tell which, so
    /// this never means that OCR is required and names no pages. PaperMux
    /// does not retry, switch drivers or run OCR in response. An engine that
    /// identifies pages needing OCR reports [`NeedsOcr`](Self::NeedsOcr).
    #[error("The document has no extractable text.")]
    #[status(422)]
    NoExtractableText,

    /// The built-in driver is disabled or its native dependency is unavailable.
    /// PaperMux never substitutes another driver.
    #[cfg_attr(
        not(feature = "liteparse"),
        error("The extraction driver is not available in this build.")
    )]
    #[cfg_attr(
        feature = "liteparse",
        error(
            "The extraction driver is unavailable. Check its Cargo feature. For LiteParse, install target-matched PDFium beside the executable or set PDFIUM_LIB_PATH to its directory."
        )
    )]
    #[status(503)]
    DriverUnavailable,

    /// The extraction named a driver that is not registered. Nothing is read.
    #[error("The extraction driver is not registered.")]
    UnknownDriver,

    /// PaperMux's configuration was rejected when the application booted,
    /// so the application does not start.
    #[error("PaperMux is misconfigured: {problem}.")]
    InvalidConfiguration {
        /// What is wrong with the configuration.
        problem: ConfigurationProblem,
    },

    /// The engine could not extract the whole document for another reason,
    /// such as one of its safety limits, a page that failed or was skipped,
    /// or a PDF for which AnyDoc reports neither text nor pages needing OCR.
    /// Partial output is never returned in its place.
    #[error("The document could not be extracted.")]
    #[status(422)]
    ExtractionFailed,

    /// The selected driver's extraction slots were all busy and its line of
    /// waiting requests was full, so the request was rejected at once.
    /// Nothing was read and no parser ran. It responds with a `503`.
    ///
    /// PaperMux never retries it. The application can ask the caller to try
    /// again later, or queue the work elsewhere. It is not a timeout: the
    /// request never waited. See [Capacity](crate#capacity).
    #[error("PaperMux is busy: too many extractions are running or waiting.")]
    #[status(503)]
    Overloaded,

    /// The caller stopped waiting. Active work may still hold its slot.
    #[error("The PaperMux extraction deadline expired.")]
    #[status(504)]
    Timeout,

    /// The driver panicked while extracting the document, and the panic
    /// unwound. The panic's payload is discarded unread, so neither this
    /// error nor anything PaperMux reports about it shows the payload. It
    /// responds with a `500` and is reported as a server failure.
    ///
    /// The application keeps running and later extractions are unaffected.
    /// See [Panics](crate#panics) for what this does and does not contain.
    #[error("The extraction driver failed unexpectedly.")]
    #[status(500)]
    ParserPanicked,
}

impl PaperMuxError {
    /// Classifies a failure to read a source.
    pub(crate) fn from_io(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::NotFound => Self::SourceMissing,
            kind => Self::SourceUnreadable { kind },
        }
    }

    /// Classifies a failure to open a storage object.
    pub(crate) fn from_storage(error: laravel::Error) -> Self {
        if error.is::<laravel::storage::NotFound>() {
            return Self::SourceMissing;
        }
        // A key the disk refuses, such as one leaving its root, names no
        // object that could be read.
        if error.is::<laravel::storage::InvalidPath>() {
            return Self::SourceUnreadable {
                kind: std::io::ErrorKind::InvalidInput,
            };
        }
        Self::from_stream(error)
    }

    /// Classifies a failure while reading a storage object's stream. Only the
    /// I/O error kind is kept: storage messages can name buckets, keys and
    /// local paths.
    pub(crate) fn from_stream(error: laravel::Error) -> Self {
        let kind = error
            .downcast_ref::<std::io::Error>()
            .map_or(std::io::ErrorKind::Other, std::io::Error::kind);
        Self::SourceUnreadable { kind }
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

/// Why an extraction's driver options were rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OptionsProblem {
    /// The options are not the selected driver's
    /// [`Options`](crate::Driver::Options) type, such as options meant for
    /// another driver.
    Mismatched,

    /// The selected driver rejected an option's value, or the option does
    /// not apply to the input format.
    InvalidValue {
        /// The option's name, as the driver documents it. Never its value.
        option: &'static str,
    },
}

impl fmt::Display for OptionsProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mismatched => f.write_str("they are not the selected driver's options type"),
            Self::InvalidValue { option } => {
                write!(f, "the `{option}` option has an invalid value")
            }
        }
    }
}

/// Why PaperMux's configuration was rejected at boot.
///
/// Names are the application's own driver names, never configuration values
/// such as credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigurationProblem {
    /// A driver was registered under an empty or malformed name.
    InvalidDriverName {
        /// The rejected name.
        name: String,
    },

    /// A driver was registered under a built-in driver's name.
    ReservedDriverName {
        /// The reserved name.
        name: String,
    },

    /// Two drivers were registered under the same name.
    DuplicateDriver {
        /// The name registered more than once.
        name: String,
    },

    /// The configured default driver is not registered.
    UnknownDefaultDriver {
        /// The configured name.
        name: String,
    },

    /// The configured default driver is a built-in driver whose Cargo
    /// feature is not enabled.
    UnavailableDefaultDriver {
        /// The configured name.
        name: String,
    },

    /// The application's input size limit is zero.
    InvalidInputSizeLimit,

    /// The extraction timeout is zero or cannot be represented.
    InvalidTimeout,

    /// A driver is configured with zero extraction slots, so it could never
    /// extract anything.
    InvalidSlots {
        /// The driver's name.
        driver: String,
    },

    /// Extraction slots are configured for a name that is not a registered
    /// custom driver, such as a misspelling or `anydoc`, which has its own
    /// setting.
    UnknownSlotsDriver {
        /// The configured name.
        name: String,
    },
}

impl fmt::Display for ConfigurationProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDriverName { name } => write!(
                f,
                "the driver name {name:?} is invalid; use 1 to 64 lowercase ASCII letters, \
                 digits, `-` and `_`, starting with a letter or digit"
            ),
            Self::ReservedDriverName { name } => write!(
                f,
                "the driver name `{name}` is reserved for a built-in driver; register the \
                 driver under another name"
            ),
            Self::DuplicateDriver { name } => {
                write!(f, "the driver `{name}` is registered more than once")
            }
            Self::UnknownDefaultDriver { name } => write!(
                f,
                "the default driver `{name}` (PAPERMUX_DRIVER) is not registered; register it \
                 with `papermux_drivers().add(..)` or configure a registered driver"
            ),
            Self::UnavailableDefaultDriver { name } => write!(
                f,
                "the default driver `{name}` (PAPERMUX_DRIVER) is not compiled in; enable its \
                 Cargo feature or configure a registered driver"
            ),
            Self::InvalidTimeout => f.write_str("the extraction timeout (PAPERMUX_TIMEOUT_SECONDS) must be a positive, representable number of seconds"),
            Self::InvalidInputSizeLimit => f.write_str(
                "the input size limit (PAPERMUX_MAX_INPUT_BYTES) must be at least 1 byte",
            ),
            Self::InvalidSlots { driver } => write!(
                f,
                "the `{driver}` driver's extraction slots ({}) must be at least 1",
                built_in(driver).and_then(|policy| policy.slots_setting).map_or("`driver_slots`", |(env, _)| env)
            ),
            Self::UnknownSlotsDriver { name } => {
                write!(f, "extraction slots are configured for `{name}` in `driver_slots`")?;
                match built_in(name) {
                    Some(policy) => match policy.slots_setting {
                        Some((env, field)) => write!(f, "; set {env} (`{field}`) instead"),
                        None => f.write_str("; this driver has fixed capacity, remove the override"),
                    },
                    None => f.write_str(", which is not a registered custom driver"),
                }
            }
        }
    }
}
