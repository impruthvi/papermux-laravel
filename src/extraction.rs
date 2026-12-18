use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use laravel::http::UploadedFile;

use crate::driver::{Registered, Unselectable};
use crate::options::ExtractionOptions;
use crate::source::Source;
use crate::{
    Capability, ConfigurationProblem, Drivers, InputFormat, PaperMuxConfig, PaperMuxError,
};

/// The injectable extraction service.
///
/// Resolve it with `Inject<PaperMux>` after registering
/// [`PaperMuxServiceProvider`](crate::PaperMuxServiceProvider).
///
/// The service is immutable and cheap to clone. Choosing a driver or a lower
/// limit for one extraction changes only that [`Extraction`], never the
/// service, so concurrent extractions keep their own choices.
#[derive(Clone)]
pub struct PaperMux {
    drivers: Arc<Drivers>,
    default_driver: Arc<Registered>,
    input_size_limit: u64,
}

/// Shows the default driver's name and the limit, never the drivers' state.
impl fmt::Debug for PaperMux {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaperMux")
            .field("default_driver", &self.default_driver.name())
            .field("input_size_limit", &self.input_size_limit)
            .finish_non_exhaustive()
    }
}

impl PaperMux {
    /// The application's default input size limit: 25 MiB of source bytes.
    ///
    /// This is a limit on input, not a memory budget: it does not bound
    /// decompression or parser memory.
    pub const DEFAULT_INPUT_SIZE_LIMIT: u64 = 25 * 1024 * 1024;

    /// Builds the service from the completed configuration and registry,
    /// rejecting either rather than substituting a driver or a limit.
    pub(crate) fn configure(
        config: &PaperMuxConfig,
        drivers: Arc<Drivers>,
    ) -> Result<Self, PaperMuxError> {
        let invalid = |problem| PaperMuxError::InvalidConfiguration { problem };
        if let Some(problem) = drivers.problem() {
            return Err(invalid(problem.clone()));
        }
        if config.max_input_bytes == 0 {
            return Err(invalid(ConfigurationProblem::InvalidInputSizeLimit));
        }
        let default_driver = drivers.select(&config.driver).map_err(|reason| {
            let name = config.driver.clone();
            invalid(match reason {
                Unselectable::Unknown => ConfigurationProblem::UnknownDefaultDriver { name },
                Unselectable::Unavailable => {
                    ConfigurationProblem::UnavailableDefaultDriver { name }
                }
            })
        })?;
        Ok(Self {
            drivers,
            default_driver,
            input_size_limit: config.max_input_bytes,
        })
    }

    /// Whether the default driver offers the capability for the format.
    ///
    /// Ask before offering a choice to a user or accepting a document.
    /// Discovery reads no document and runs no parser: it asks the driver's
    /// own declaration, the same one every extraction is checked against
    /// before its source is read. An extraction PaperMux reports unsupported
    /// fails with [`UnsupportedFormat`](PaperMuxError::UnsupportedFormat)
    /// instead of reaching the driver.
    ///
    /// ```no_run
    /// # use papermux_laravel::{Capability, InputFormat, PaperMux, PaperMuxError};
    /// # async fn example(papermux: &PaperMux, document: Vec<u8>) -> Result<(), PaperMuxError> {
    /// if papermux.supports(InputFormat::Pdf, Capability::Markdown) {
    ///     let markdown = papermux.bytes(document, InputFormat::Pdf).markdown().await?;
    /// #   let _ = markdown;
    /// }
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Support says nothing about a particular document: a supported
    /// extraction can still fail, for example because the document is
    /// damaged.
    pub fn supports(&self, format: InputFormat, capability: Capability) -> bool {
        self.default_driver.supports(format, capability)
    }

    /// Whether the named driver offers the capability for the format, for
    /// an extraction that selects it with [`Extraction::driver`].
    ///
    /// The name is resolved as an extraction resolves it: an unregistered
    /// name fails with [`UnknownDriver`](PaperMuxError::UnknownDriver), and a
    /// built-in driver whose Cargo feature is not enabled with
    /// [`DriverUnavailable`](PaperMuxError::DriverUnavailable). Like
    /// [`supports`](Self::supports), it reads no document and runs no
    /// parser.
    ///
    /// ```no_run
    /// # use papermux_laravel::{Capability, InputFormat, PaperMux, PaperMuxError};
    /// # fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
    /// let pdfs = papermux.driver_supports("scanner", InputFormat::Pdf, Capability::Markdown)?;
    /// # let _ = pdfs;
    /// # Ok(())
    /// # }
    /// ```
    pub fn driver_supports(
        &self,
        driver: &str,
        format: InputFormat,
        capability: Capability,
    ) -> Result<bool, PaperMuxError> {
        Ok(self.drivers.select(driver)?.supports(format, capability))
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
            driver: Ok(Arc::clone(&self.default_driver)),
            drivers: Arc::clone(&self.drivers),
            options: None,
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
    /// The selected driver, or why the selected name has none. A failed
    /// selection is reported when an output is requested, before any I/O.
    driver: Result<Arc<Registered>, Unselectable>,
    drivers: Arc<Drivers>,
    /// Options for the selected driver, if the caller gave any.
    options: Option<ExtractionOptions>,
}

/// Shows the request's shape, never the source's location or contents.
impl fmt::Debug for Extraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Extraction")
            .field("source", &self.source.kind())
            .field("driver", &self.driver.as_ref().map(|driver| driver.name()))
            .field("format", &self.format)
            .field("input_size_limit", &self.input_size_limit)
            .field(
                "options",
                &self.options.as_ref().map(ExtractionOptions::type_name),
            )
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

    /// Selects a registered driver by name for this extraction only,
    /// instead of the application's default driver. The service and its
    /// default are unchanged, so later extractions use the default again.
    ///
    /// An unregistered name fails with
    /// [`UnknownDriver`](PaperMuxError::UnknownDriver), and a built-in driver
    /// whose Cargo feature is not enabled with
    /// [`DriverUnavailable`](PaperMuxError::DriverUnavailable). Either is
    /// reported when an output is requested, before the source is read.
    /// PaperMux never falls back to another driver.
    pub fn driver(mut self, name: &str) -> Self {
        self.driver = self.drivers.select(name);
        self
    }

    /// Gives the selected driver typed options for this extraction only.
    ///
    /// `options` is the selected driver's [`Options`](crate::Driver::Options)
    /// type, such as a struct its package exports. They are checked when an
    /// output is requested, against whichever driver is selected by then,
    /// before the source is read: options of another type, such as another
    /// driver's, fail with
    /// [`InvalidOptions`](PaperMuxError::InvalidOptions) and
    /// [`Mismatched`](crate::OptionsProblem::Mismatched), and values the
    /// driver rejects with
    /// [`InvalidValue`](crate::OptionsProblem::InvalidValue). Options are
    /// never ignored, and never passed to another driver.
    ///
    /// ```no_run
    /// # use papermux_laravel::{PaperMux, PaperMuxError};
    /// # #[derive(Default)] struct RowOptions { delimiter: Option<char> }
    /// # async fn example(papermux: &PaperMux) -> Result<(), PaperMuxError> {
    /// let markdown = papermux
    ///     .file("storage/app/manifest.csv")
    ///     .driver("csv-rows")
    ///     .options(RowOptions { delimiter: Some(';') })
    ///     .markdown()
    ///     .await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// Without options the driver gets its default options. Options belong
    /// to this extraction alone; the service, concurrent extractions and
    /// later extractions never see them. Calling this again replaces them.
    /// Common settings, such as [`format`](Self::format) and
    /// [`max_input_bytes`](Self::max_input_bytes), are separate and apply
    /// whatever the options say.
    pub fn options<O: Send + Sync + 'static>(mut self, options: O) -> Self {
        self.options = Some(ExtractionOptions::new(options));
        self
    }

    /// Extracts the document as Markdown with the selected driver.
    ///
    /// Everything that can be known without the document is checked first,
    /// in this order, so a rejected request reads nothing and runs no
    /// parser:
    ///
    /// 1. the selected driver exists
    ///    ([`UnknownDriver`](PaperMuxError::UnknownDriver),
    ///    [`DriverUnavailable`](PaperMuxError::DriverUnavailable));
    /// 2. the format resolves from its hint or the filename
    ///    ([`UnsupportedFormat`](PaperMuxError::UnsupportedFormat),
    ///    [`InvalidInput`](PaperMuxError::InvalidInput));
    /// 3. the driver supports Markdown for that format
    ///    ([`UnsupportedFormat`](PaperMuxError::UnsupportedFormat));
    /// 4. the options are the driver's and it accepts them
    ///    ([`InvalidOptions`](PaperMuxError::InvalidOptions)).
    ///
    /// Only then is the source read, within the input size limit, and checked
    /// against the format, before the selected driver alone is called once.
    /// PaperMux never retries, switches drivers or returns another output.
    pub async fn markdown(self) -> Result<String, PaperMuxError> {
        let driver = self.driver?;
        let format = self.source.format(self.format)?;
        if !driver.supports(format, Capability::Markdown) {
            return Err(PaperMuxError::UnsupportedFormat);
        }
        driver.check_options(self.options.as_ref(), format)?;
        let input = self.source.read(format, self.input_size_limit).await?;
        driver.markdown(input, self.options).await
    }
}
