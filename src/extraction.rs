use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use laravel::http::UploadedFile;
use tokio::time::Instant;

use crate::driver::{BUILT_INS, Registered, Unselectable, built_in};
use crate::fake::{Fake, Request};
use crate::options::ExtractionOptions;
use crate::pool::{Pools, Slot};
use crate::source::Source;
use crate::{
    Capability, ConfigurationProblem, Document, Drivers, Input, InputFormat, PaperMuxConfig,
    PaperMuxError,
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
    pub(crate) service: Service,
}

/// What answers the service's extractions.
#[derive(Clone)]
pub(crate) enum Service {
    /// The application's configured drivers.
    Real {
        drivers: Arc<Drivers>,
        default_driver: Arc<Registered>,
        input_size_limit: u64,
        /// Every driver's extraction capacity. All clones share it, and
        /// every instance shares LiteParse's.
        pools: Arc<Pools>,
        timeout: Duration,
    },
    /// A strict fake from [`PaperMux::fake`], which never reads a source.
    Fake(Arc<Fake>),
}

/// Shows the default driver's name and the limit, never the drivers' state.
impl fmt::Debug for PaperMux {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.service {
            Service::Real {
                default_driver,
                input_size_limit,
                ..
            } => f
                .debug_struct("PaperMux")
                .field("default_driver", &default_driver.name())
                .field("input_size_limit", input_size_limit)
                .finish_non_exhaustive(),
            Service::Fake(fake) => fmt::Debug::fmt(fake, f),
        }
    }
}

impl PaperMux {
    pub(crate) async fn check_default_readiness(&self) -> Result<(), PaperMuxError> {
        if let Service::Real { default_driver, .. } = &self.service
            && let Some(check) = built_in(default_driver.name()).and_then(|policy| policy.readiness)
        {
            return spawn_blocking(check)
                .await
                .map_err(|_| PaperMuxError::DriverUnavailable)?;
        }
        Ok(())
    }

    /// The application's default input size limit: 25 MiB of source bytes.
    ///
    /// This is a limit on input, not a memory budget: it does not bound
    /// decompression or parser memory.
    pub const DEFAULT_INPUT_SIZE_LIMIT: u64 = 25 * 1024 * 1024;

    /// Default time to wait for an extraction, in seconds.
    pub const DEFAULT_TIMEOUT_SECONDS: u64 = 60;

    /// The default number of extraction slots for the built-in `anydoc`
    /// driver, per process.
    pub const DEFAULT_ANYDOC_SLOTS: u32 = 2;

    /// The default number of extraction slots for each registered custom
    /// driver, per process.
    pub const DEFAULT_DRIVER_SLOTS: u32 = 1;

    /// The default number of requests that may wait for each driver's
    /// extraction slots.
    pub const DEFAULT_MAX_WAITING: u32 = 16;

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
        let timeout = Duration::from_secs(config.timeout_seconds);
        // Tokio timers count milliseconds. Both that count and the absolute
        // instant must be representable.
        if timeout.is_zero()
            || u64::try_from(timeout.as_millis()).is_err()
            || Instant::now().checked_add(timeout).is_none()
        {
            return Err(invalid(ConfigurationProblem::InvalidTimeout));
        }
        for policy in BUILT_INS {
            if (policy.slots)(config) == 0 {
                return Err(invalid(ConfigurationProblem::InvalidSlots {
                    driver: policy.name.to_owned(),
                }));
            }
        }
        for (name, &slots) in &config.driver_slots {
            if built_in(name).is_some() || !drivers.names().any(|driver| driver == name) {
                return Err(invalid(ConfigurationProblem::UnknownSlotsDriver {
                    name: name.clone(),
                }));
            }
            if slots == 0 {
                return Err(invalid(ConfigurationProblem::InvalidSlots {
                    driver: name.clone(),
                }));
            }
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
        let pools = Pools::new(
            drivers.names().map(|name| (name, config.slots(name))),
            config.max_waiting,
        );
        Ok(Self {
            service: Service::Real {
                drivers,
                default_driver,
                input_size_limit: config.max_input_bytes,
                pools: Arc::new(pools),
                timeout,
            },
        })
    }

    /// Whether the default driver offers the capability for the format.
    ///
    /// Ask before offering a choice to a user or accepting a document.
    /// Discovery reads no document and runs no parser: it asks the driver's
    /// own declaration, the same one every extraction is checked against
    /// before its source is read. An extraction PaperMux reports unsupported
    /// fails with [`UnsupportedFormat`](PaperMuxError::UnsupportedFormat) or
    /// [`UnsupportedCapability`](PaperMuxError::UnsupportedCapability)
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
        match &self.service {
            Service::Real { default_driver, .. } => default_driver.supports(format, capability),
            Service::Fake(fake) => fake.supports(None, format, capability).unwrap_or(false),
        }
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
        match &self.service {
            Service::Real { drivers, .. } => {
                Ok(drivers.select(driver)?.supports(format, capability))
            }
            Service::Fake(fake) => fake.supports(Some(driver), format, capability),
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
    /// fallback to the default disk. Disks are resolved from the
    /// [application context](crate#application-context), so an extraction
    /// outside it fails the same way.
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
        let (input_size_limit, target) = match &self.service {
            Service::Real {
                drivers,
                default_driver,
                input_size_limit,
                pools,
                timeout,
            } => (
                *input_size_limit,
                Target::Real {
                    driver: Ok(Arc::clone(default_driver)),
                    drivers: Arc::clone(drivers),
                    pools: Arc::clone(pools),
                    timeout: *timeout,
                },
            ),
            Service::Fake(fake) => (
                Self::DEFAULT_INPUT_SIZE_LIMIT,
                Target::Fake {
                    driver: None,
                    fake: Arc::clone(fake),
                },
            ),
        };
        Extraction {
            source,
            format,
            input_size_limit,
            target,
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
    /// What answers the extraction, with its selected driver.
    target: Target,
    /// Options for the selected driver, if the caller gave any.
    options: Option<ExtractionOptions>,
}

/// What answers an extraction.
#[derive(Clone)]
enum Target {
    Real {
        /// The selected driver, or why the selected name has none. A failed
        /// selection is reported when an output is requested, before any I/O.
        driver: Result<Arc<Registered>, Unselectable>,
        drivers: Arc<Drivers>,
        pools: Arc<Pools>,
        timeout: Duration,
    },
    Fake {
        /// The driver named for this extraction, or `None` for the default.
        driver: Option<String>,
        fake: Arc<Fake>,
    },
}

/// Shows the request's shape, never the source's location or contents.
impl fmt::Debug for Extraction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let driver = match &self.target {
            Target::Real { driver, .. } => driver.as_ref().map(|driver| driver.name()),
            Target::Fake { driver, .. } => Ok(driver.as_deref().unwrap_or("default")),
        };
        f.debug_struct("Extraction")
            .field("source", &self.source.kind())
            .field("driver", &driver)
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
        match &mut self.target {
            Target::Real {
                driver, drivers, ..
            } => *driver = drivers.select(name),
            Target::Fake { driver, .. } => *driver = Some(name.to_owned()),
        }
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
    /// The [deadline](crate#deadlines) starts on first poll. Expiry returns
    /// [`PaperMuxError::Timeout`] even if a parser is still running.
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
    ///    ([`InvalidOptions`](PaperMuxError::InvalidOptions));
    /// 5. in-memory bytes fit the input size limit
    ///    ([`InputTooLarge`](PaperMuxError::InputTooLarge)).
    ///
    /// Then the request takes one of the driver's extraction slots, waiting
    /// behind earlier requests if they are all busy, or fails at once with
    /// [`Overloaded`](PaperMuxError::Overloaded) if too many already wait.
    /// Only with a slot is the source read, within the input size limit, and
    /// checked against the format, before the selected driver alone is
    /// called once. The slot is held until the parser ends, even if this
    /// future is dropped first; see [Capacity](crate#capacity). PaperMux
    /// never retries, switches drivers or returns another output.
    pub async fn markdown(self) -> Result<String, PaperMuxError> {
        self.extract(Capability::Markdown, Registered::markdown, Fake::markdown)
            .await
    }

    /// Extracts structured content independently of [`Self::markdown`], with
    /// the same source checks, limits, slots and deadline. A supported format
    /// without document support fails with [`PaperMuxError::UnsupportedCapability`]
    /// before options are checked or the source is read.
    pub async fn document(self) -> Result<Document, PaperMuxError> {
        self.extract(Capability::Document, Registered::document, Fake::document)
            .await
    }

    async fn extract<
        T: Send + 'static,
        F: Future<Output = Result<T, PaperMuxError>> + Send + 'static,
    >(
        self,
        capability: Capability,
        run: fn(Arc<Registered>, Input, Option<ExtractionOptions>) -> F,
        answer: fn(&Fake, Request) -> Result<T, PaperMuxError>,
    ) -> Result<T, PaperMuxError> {
        let (driver, pools, timeout) = match self.target {
            // Answered before the source is resolved, so nothing is read.
            Target::Fake { driver, fake } => {
                return answer(
                    &fake,
                    Request {
                        output: capability,
                        source: self.source,
                        driver,
                        format: self.format,
                        input_size_limit: self.input_size_limit,
                        options: self.options,
                    },
                );
            }
            Target::Real {
                driver,
                pools,
                timeout,
                ..
            } => (driver?, pools, timeout),
        };
        let deadline = Deadline::start(timeout)?;
        let format = self.source.format(self.format);
        deadline.check()?;
        let format = format?;
        let supported = driver.check_support(format, capability);
        deadline.check()?;
        supported?;
        let validation = driver.check_options(self.options.as_ref(), format);
        deadline.check()?;
        validation?;
        // Known without reading, so oversized bytes never take a place in line.
        self.source.check_known_size(self.input_size_limit)?;

        // Admission happens in the same poll as the checks above and the
        // first poll of the wait below, so arrival order is waiting order.
        let ticket = pools.admit(driver.name())?;
        // While waiting, the request is only this future: dropping it leaves
        // the line and nothing of the request has been read.
        let slot = deadline.wait(ticket.slot()).await?;

        // From here the work owns the slot. It runs as its own task, so a
        // caller that stops waiting detaches it without cancelling it: the
        // slot stays occupied until the read and the parser end or unwind,
        // and the abandoned result is dropped.
        let (source, limit, options) = (self.source, self.input_size_limit, self.options);
        let work = spawn(SLOT.scope(Arc::new(slot), async move {
            let input = source.read(format, limit, deadline).await?;
            deadline.check()?;
            run(driver, input.with_deadline(deadline), options).await
        }));
        match deadline.wait(work).await? {
            Ok(result) => result,
            Err(error) => match error.try_into_panic() {
                // A panic outside the driver's panic boundary, such as while
                // reading the source, reaches the caller as it did before.
                Ok(payload) => std::panic::resume_unwind(payload),
                // The runtime is shutting down.
                Err(_) => Err(PaperMuxError::ExtractionFailed),
            },
        }
    }
}

tokio::task_local! {
    /// The slot the current extraction's work owns.
    static SLOT: Arc<Slot>;
}

/// Spawns an extraction's work as its own task, in the caller's application
/// context when there is one, so storage disks and blocking reads resolve as
/// they would for the caller. Without one, the work runs without a context;
/// see [`spawn_blocking`].
fn spawn<F>(work: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    match laravel::context::Context::current() {
        Some(_) => laravel::task::spawn(work),
        None => tokio::spawn(work),
    }
}

/// Runs synchronous work on Tokio's blocking pool, in the caller's
/// application context when there is one.
///
/// Laravel's own `spawn_blocking` panics without a context. Reading a file,
/// an upload or bytes and running the built-in parser need nothing from the
/// application, so outside a context they run on Tokio's pool directly.
/// Storage disks do need the context and are rejected before this point.
///
/// Within an extraction, the work shares ownership of the slot. Its thread
/// cannot be stopped, but the task awaiting it is dropped if the runtime
/// shuts down, and another runtime in the process may be waiting for the slot.
pub(crate) fn spawn_blocking<F, T>(work: F) -> tokio::task::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let slot = SLOT.try_with(Arc::clone).ok();
    let work = move || {
        let _slot = slot;
        work()
    };
    match laravel::context::Context::current() {
        Some(_) => laravel::task::spawn_blocking(work),
        None => tokio::task::spawn_blocking(work),
    }
}

/// One monotonic cutoff shared by the caller and its independently owned work.
#[derive(Clone, Copy)]
pub(crate) struct Deadline(Instant);

impl Deadline {
    pub(crate) fn start(timeout: Duration) -> Result<Self, PaperMuxError> {
        Instant::now()
            .checked_add(timeout)
            .map(Self)
            .ok_or(PaperMuxError::InvalidConfiguration {
                problem: ConfigurationProblem::InvalidTimeout,
            })
    }

    pub(crate) fn check(self) -> Result<(), PaperMuxError> {
        if Instant::now() >= self.0 {
            Err(PaperMuxError::Timeout)
        } else {
            Ok(())
        }
    }

    async fn wait<F: Future>(self, future: F) -> Result<F::Output, PaperMuxError> {
        let output = tokio::time::timeout_at(self.0, future)
            .await
            .map_err(|_| PaperMuxError::Timeout)?;
        // Tokio polls the future first, even when the timer is also ready.
        self.check()?;
        Ok(output)
    }
}
