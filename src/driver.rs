//! The driver contract and the per-application registry of named drivers.
//!
//! Drivers receive only resolved input: bytes within the input size limit and
//! a format their container signature does not contradict. Sources, uploads,
//! storage disks and size limits are PaperMux's concern, never a driver's.

use std::fmt;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::task::{Context, Poll};

use laravel::container::Registrar;

use crate::options::ExtractionOptions;
use crate::pool::Pool;
use crate::{
    Capability, ConfigurationProblem, Document, InputFormat, OptionsProblem, PaperMuxConfig,
    PaperMuxError,
};

pub(crate) struct BuiltIn {
    pub name: &'static str,
    factory: Option<fn(String) -> Registered>,
    pub readiness: Option<fn() -> Result<(), PaperMuxError>>,
    pub slots: fn(&PaperMuxConfig) -> u32,
    pub slots_setting: Option<(&'static str, &'static str)>,
    /// The process's one pool, for a driver whose slots are not each
    /// application's own.
    pub shared_pool: Option<fn() -> Pool>,
}

const LITEPARSE_SLOTS: u32 = 1;

fn liteparse_pool() -> Pool {
    static POOL: LazyLock<Pool> = LazyLock::new(|| Pool::new(LITEPARSE_SLOTS));
    POOL.clone()
}

pub(crate) const DEFAULT_DRIVER: BuiltIn = BuiltIn {
    name: "anydoc",
    readiness: None,
    #[cfg(feature = "anydoc")]
    factory: Some(|name| Registered::with_documents(name, crate::anydoc::AnyDoc)),
    #[cfg(not(feature = "anydoc"))]
    factory: None,
    slots: |config| config.anydoc_slots,
    slots_setting: Some(("PAPERMUX_ANYDOC_SLOTS", "anydoc_slots")),
    shared_pool: None,
};

pub(crate) const BUILT_INS: &[BuiltIn] = &[
    DEFAULT_DRIVER,
    BuiltIn {
        name: "liteparse",
        #[cfg(feature = "liteparse")]
        readiness: Some(crate::liteparse::ensure_ready),
        #[cfg(not(feature = "liteparse"))]
        readiness: None,
        #[cfg(feature = "liteparse")]
        factory: Some(|name| Registered::with_documents(name, crate::liteparse::LiteParse)),
        #[cfg(not(feature = "liteparse"))]
        factory: None,
        slots: |_| LITEPARSE_SLOTS,
        slots_setting: None,
        shared_pool: Some(liteparse_pool),
    },
];

pub(crate) fn built_in(name: &str) -> Option<&'static BuiltIn> {
    BUILT_INS.iter().find(|policy| policy.name == name)
}

/// The longest driver name accepted, in bytes.
const MAX_NAME_LEN: usize = 64;

/// An adapter that makes an engine available through PaperMux.
///
/// Markdown is the one operation every driver offers, though not necessarily
/// for every [`InputFormat`]: [`supports`](Self::supports) declares which.
/// PaperMux asks it before reading the source, so a driver is only ever
/// called with a format it declared, and callers can ask the same question
/// with [`PaperMux::supports`](crate::PaperMux::supports) before extracting.
///
/// A driver is shared by every extraction in the application, possibly at
/// the same time, so it must be `Send + Sync` and should keep per-extraction
/// state on the stack. Implement `markdown` as an `async fn`:
///
/// ```
/// use papermux_laravel::{Driver, Input, InputFormat, PaperMuxError};
///
/// /// Renders plain-text CSV as a bullet per row.
/// struct CsvRows;
///
/// impl Driver for CsvRows {
///     type Options = ();
///
///     fn supports(&self, format: InputFormat) -> bool {
///         format == InputFormat::Csv
///     }
///
///     async fn markdown(&self, input: Input, (): &()) -> Result<String, PaperMuxError> {
///         let text = std::str::from_utf8(input.bytes())
///             .map_err(|_| PaperMuxError::InvalidDocument)?;
///         Ok(text.lines().map(|row| format!("- {row}\n")).collect())
///     }
/// }
/// ```
///
/// # Options
///
/// Settings every extraction has, such as the format hint and input size
/// limit, belong to PaperMux. Settings only one engine understands belong in
/// the driver's own [`Options`](Self::Options) type, a plain Rust struct
/// that callers pass with [`Extraction::options`](crate::Extraction::options).
/// [`validate`](Self::validate) can reject values, or options that do not
/// apply to the format, before the source is read:
///
/// ```
/// use papermux_laravel::{Driver, Input, InputFormat, OptionsProblem, PaperMuxError};
///
/// /// How `csv-rows` renders a row.
/// #[derive(Default)]
/// pub struct RowOptions {
///     /// The field separator; a comma unless set.
///     pub delimiter: Option<char>,
/// }
///
/// struct CsvRows;
///
/// impl Driver for CsvRows {
///     type Options = RowOptions;
///
///     fn supports(&self, format: InputFormat) -> bool {
///         format == InputFormat::Csv
///     }
///
///     fn validate(&self, options: &RowOptions, _: InputFormat) -> Result<(), OptionsProblem> {
///         match options.delimiter {
///             Some('"' | '\n' | '\r') => Err(OptionsProblem::InvalidValue { option: "delimiter" }),
///             _ => Ok(()),
///         }
///     }
///
///     async fn markdown(&self, input: Input, options: &RowOptions) -> Result<String, PaperMuxError> {
///         let delimiter = options.delimiter.unwrap_or(',');
///         let text = std::str::from_utf8(input.bytes())
///             .map_err(|_| PaperMuxError::InvalidDocument)?;
///         Ok(text
///             .lines()
///             .map(|row| format!("- {}\n", row.split(delimiter).collect::<Vec<_>>().join(" / ")))
///             .collect())
///     }
/// }
/// ```
///
/// An extraction that passes no options gives the driver
/// `Options::default()`. Options of any other type, such as another driver's,
/// are rejected with [`OptionsProblem::Mismatched`] rather than ignored.
///
/// # Running and failing
///
/// The future runs on an async worker thread. Move parsing that takes more
/// than a few microseconds onto a blocking thread with
/// [`laravel::task::spawn_blocking`]. Move the input into the closure and
/// call [`Input::check_deadline`] there before parsing, since the closure
/// may have waited for a blocking thread. Laravel's helper needs the
/// [application context](crate#application-context); a driver meant for
/// extractions outside it can use Tokio's `spawn_blocking` instead.
///
/// Each call holds one of the driver's extraction slots, one at a time
/// unless the application configures more, until its future completes,
/// even if the caller stops waiting for it. Await any blocking work rather
/// than detaching it, so the slot covers it; see [Capacity](crate#capacity).
///
/// Return PaperMux's typed errors, such as
/// [`InvalidDocument`](PaperMuxError::InvalidDocument) for damaged input or
/// [`ExtractionFailed`](PaperMuxError::ExtractionFailed) otherwise, and keep
/// engine messages, which can quote the document, out of them. PaperMux
/// never retries a failed extraction or hands it to another driver.
///
/// # Panics
///
/// An unwinding panic while PaperMux polls the driver's future, including
/// in `markdown` before it returns the future, ends the extraction with
/// [`ParserPanicked`](PaperMuxError::ParserPanicked). The payload is
/// discarded unread. A panic on a blocking thread comes back through its
/// join handle instead, so resume it to reach the same boundary:
///
/// ```no_run
/// # use papermux_laravel::{Input, PaperMuxError};
/// # fn parse(bytes: &[u8]) -> Result<String, PaperMuxError> { unimplemented!() }
/// # async fn markdown(input: Input) -> Result<String, PaperMuxError> {
/// match laravel::task::spawn_blocking(move || {
///     input.check_deadline()?;
///     parse(input.bytes())
/// }).await {
///     Ok(result) => result,
///     Err(error) => match error.try_into_panic() {
///         Ok(payload) => std::panic::resume_unwind(payload),
///         // Cancelled, such as by runtime shutdown, before it ran.
///         Err(_) => Err(PaperMuxError::ExtractionFailed),
///     },
/// }
/// # }
/// ```
///
/// A panic leaves the driver registered and later extractions proceed as
/// usual, so keep any state the driver shares between extractions valid
/// even if a parse stops partway. See [Panics](crate#panics) for what the
/// boundary does not contain.
pub trait Driver: Send + Sync + 'static {
    /// The options a caller can give one extraction with this driver: a
    /// typed struct of engine-specific settings, or `()` for a driver that
    /// takes none.
    ///
    /// Its `Default` is what the driver receives when an extraction passes
    /// no options, so it should describe the driver's ordinary behavior and
    /// be valid for every supported format.
    type Options: Default + Send + Sync + 'static;

    /// Whether the driver extracts Markdown from documents in this format.
    ///
    /// PaperMux calls this before reading the source, both for an
    /// extraction and for [`PaperMux::supports`](crate::PaperMux::supports),
    /// so the answer decides both what is advertised and what runs. Answer
    /// from the driver's own declaration: quickly, the same way every time,
    /// without I/O.
    fn supports(&self, format: InputFormat) -> bool;

    /// Checks the options a caller gave an extraction, for the resolved
    /// format, before the source is read. This runs synchronously on the
    /// caller, so return promptly without blocking or performing I/O.
    ///
    /// Reject a value the engine cannot use, or an option that does not
    /// apply to the format, with [`OptionsProblem::InvalidValue`] naming the
    /// option. Its value is never shown. The default accepts any options.
    ///
    /// Default options, used when an extraction passes none, are not
    /// validated, so make `Options::default()` valid for every format
    /// [`supports`](Self::supports) declares.
    fn validate(&self, options: &Self::Options, format: InputFormat) -> Result<(), OptionsProblem> {
        let _ = (options, format);
        Ok(())
    }

    /// Extracts the document as Markdown, with the extraction's options or
    /// their default.
    fn markdown(
        &self,
        input: Input,
        options: &Self::Options,
    ) -> impl Future<Output = Result<String, PaperMuxError>> + Send;
}

/// A [`Driver`] that also extracts structured documents.
///
/// Opt in through [`Drivers::add_document_driver`] to offer both operations;
/// see [the example](crate#structured-documents-from-custom-drivers).
pub trait DocumentDriver: Driver {
    /// Declare support without I/O, for formats accepted by [`Driver::supports`].
    fn supports_document(&self, format: InputFormat) -> bool;

    /// Return plain text in reading order, with one-based pages when available.
    fn document(
        &self,
        input: Input,
        options: &Self::Options,
    ) -> impl Future<Output = Result<Document, PaperMuxError>> + Send;
}

/// A document resolved for a driver.
///
/// By the time a driver sees it, the source has been read, the input size
/// limit enforced against the bytes actually read, and the format resolved
/// from its hint and checked against the content's container signature.
/// Formats that share a container, such as DOCX and XLSX, are not yet told
/// apart, and the content may still be damaged.
pub struct Input {
    deadline: Option<crate::extraction::Deadline>,
    bytes: Vec<u8>,
    format: InputFormat,
}

impl Input {
    /// Builds an input directly, for testing a driver without an
    /// application.
    ///
    /// ```
    /// use papermux_laravel::{Input, InputFormat};
    ///
    /// let input = Input::new(b"tide,height\n".to_vec(), InputFormat::Csv);
    /// assert_eq!(input.format(), InputFormat::Csv);
    /// ```
    ///
    /// PaperMux builds every input a driver receives in an application,
    /// after enforcing the input size limit and checking the format. This
    /// constructor does neither.
    #[must_use]
    pub fn new(bytes: Vec<u8>, format: InputFormat) -> Self {
        Self {
            bytes,
            format,
            deadline: None,
        }
    }

    pub(crate) fn with_deadline(mut self, deadline: crate::extraction::Deadline) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Returns [`PaperMuxError::Timeout`] if the extraction deadline has passed.
    ///
    /// Call this inside a blocking closure just before starting deferred
    /// parsing. PaperMux cannot see a custom driver's private work queue.
    /// Inputs built directly with [`Input::new`] have no deadline.
    pub fn check_deadline(&self) -> Result<(), PaperMuxError> {
        self.deadline.map_or(Ok(()), |deadline| deadline.check())
    }

    /// The resolved input format.
    #[must_use]
    pub fn format(&self) -> InputFormat {
        self.format
    }

    /// The document's bytes, within the input size limit.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Takes the document's bytes without copying them, for example to move
    /// them onto a blocking thread.
    #[must_use]
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Shows the input's shape, never its contents.
impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Input")
            .field("format", &self.format)
            .field("len", &self.bytes.len())
            .finish()
    }
}

type DriverFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, PaperMuxError>> + Send + 'a>>;

/// [`Driver`] in a form that can be stored behind a pointer.
trait AnyDriver: Send + Sync {
    fn supports(&self, format: InputFormat) -> bool;
    fn check_options(
        &self,
        options: Option<&ExtractionOptions>,
        format: InputFormat,
    ) -> Result<(), OptionsProblem>;
    fn markdown(
        &self,
        input: Input,
        options: Option<ExtractionOptions>,
    ) -> DriverFuture<'_, String>;
}

impl<D: Driver> AnyDriver for D {
    fn supports(&self, format: InputFormat) -> bool {
        Driver::supports(self, format)
    }

    fn check_options(
        &self,
        options: Option<&ExtractionOptions>,
        format: InputFormat,
    ) -> Result<(), OptionsProblem> {
        match options {
            None => Ok(()),
            Some(options) => {
                let options = options
                    .get::<D::Options>()
                    .ok_or(OptionsProblem::Mismatched)?;
                Driver::validate(self, options, format)
            }
        }
    }

    fn markdown(
        &self,
        input: Input,
        options: Option<ExtractionOptions>,
    ) -> DriverFuture<'_, String> {
        Box::pin(async move {
            let mut defaults = None;
            let options = typed_options(options.as_ref(), &mut defaults)?;
            input.check_deadline()?;
            Driver::markdown(self, input, options).await
        })
    }
}

trait AnyDocumentDriver: Send + Sync {
    fn supports_document(&self, format: InputFormat) -> bool;
    fn document(
        &self,
        input: Input,
        options: Option<ExtractionOptions>,
    ) -> DriverFuture<'_, Document>;
}

impl<D: DocumentDriver> AnyDocumentDriver for D {
    fn supports_document(&self, format: InputFormat) -> bool {
        DocumentDriver::supports_document(self, format)
    }
    fn document(
        &self,
        input: Input,
        options: Option<ExtractionOptions>,
    ) -> DriverFuture<'_, Document> {
        Box::pin(async move {
            let mut defaults = None;
            let options = typed_options(options.as_ref(), &mut defaults)?;
            input.check_deadline()?;
            DocumentDriver::document(self, input, options).await
        })
    }
}

fn typed_options<'a, O: Default + 'static>(
    options: Option<&'a ExtractionOptions>,
    defaults: &'a mut Option<O>,
) -> Result<&'a O, PaperMuxError> {
    match options {
        None => Ok(defaults.get_or_insert_with(O::default)),
        Some(options) => options.get().ok_or(PaperMuxError::InvalidOptions {
            problem: OptionsProblem::Mismatched,
        }),
    }
}

/// A driver registered under a name.
pub(crate) struct Registered {
    name: String,
    driver: Arc<dyn AnyDriver>,
    documents: Option<Arc<dyn AnyDocumentDriver>>,
}

impl Registered {
    fn markdown_only(name: String, driver: impl Driver) -> Self {
        Self {
            name,
            driver: Arc::new(driver),
            documents: None,
        }
    }

    fn with_documents(name: String, driver: impl DocumentDriver) -> Self {
        let driver = Arc::new(driver);
        Self {
            name,
            driver: driver.clone(),
            documents: Some(driver),
        }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Whether the driver offers the capability for the format. Asks the
    /// driver's own declaration, never reads or parses a document.
    pub(crate) fn supports(&self, format: InputFormat, capability: Capability) -> bool {
        self.check_support(format, capability).is_ok()
    }

    pub(crate) fn check_support(
        &self,
        format: InputFormat,
        capability: Capability,
    ) -> Result<(), PaperMuxError> {
        if !self.driver.supports(format) {
            return Err(PaperMuxError::UnsupportedFormat);
        }
        if capability == Capability::Document
            && !self
                .documents
                .as_ref()
                .is_some_and(|driver| driver.supports_document(format))
        {
            return Err(PaperMuxError::UnsupportedCapability);
        }
        Ok(())
    }

    /// Checks the extraction's options against the driver's options type,
    /// then lets the driver validate them for the format, without reading or
    /// parsing a document.
    pub(crate) fn check_options(
        &self,
        options: Option<&ExtractionOptions>,
        format: InputFormat,
    ) -> Result<(), PaperMuxError> {
        self.driver
            .check_options(options, format)
            .map_err(|problem| PaperMuxError::InvalidOptions { problem })
    }

    /// Runs Markdown extraction within the panic boundary.
    pub(crate) async fn markdown(
        self: Arc<Self>,
        input: Input,
        options: Option<ExtractionOptions>,
    ) -> Result<String, PaperMuxError> {
        // `AnyDriver::markdown` only boxes an `async` block, so the driver's
        // own `markdown`, including any work it does before returning a
        // future, first runs when the boundary polls.
        PanicBoundary(self.driver.markdown(input, options)).await
    }

    pub(crate) async fn document(
        self: Arc<Self>,
        input: Input,
        options: Option<ExtractionOptions>,
    ) -> Result<Document, PaperMuxError> {
        let driver = self
            .documents
            .as_ref()
            .ok_or(PaperMuxError::UnsupportedCapability)?;
        let format = input.format();
        let mut document = PanicBoundary(driver.document(input, options)).await?;
        document.format = format;
        if let crate::Content::Paginated(pages) = &document.content
            && pages
                .iter()
                .enumerate()
                .any(|(index, page)| page.number != index + 1)
        {
            return Err(PaperMuxError::ExtractionFailed);
        }
        Ok(document)
    }
}

/// The panic boundary around one driver call: an unwinding panic while the
/// driver's future is polled ends the extraction with
/// [`PaperMuxError::ParserPanicked`].
///
/// Only polls of the driver's future are inside the boundary. Panics in
/// source reading, option checks, the fake or the caller's own code unwind
/// as usual.
struct PanicBoundary<'a, T>(DriverFuture<'a, T>);

impl<T> Future for PanicBoundary<'_, T> {
    type Output = Result<T, PaperMuxError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let future = self.0.as_mut();
        // Unwind safety is asserted for the driver's future and the waker
        // context alone. After a panic the future is never polled again: it
        // is dropped with this extraction, along with the input and options
        // it owns. PaperMux holds no lock or shared state across the poll,
        // and the registry and service are immutable, so nothing of
        // PaperMux's is left half-updated for later extractions. A driver's
        // own shared state is the driver's responsibility, as it would be
        // after any panic.
        match panic::catch_unwind(AssertUnwindSafe(|| future.poll(cx))) {
            Ok(poll) => poll,
            // The payload may quote credentials or document contents, so it
            // is dropped without being inspected.
            Err(_payload) => Poll::Ready(Err(PaperMuxError::ParserPanicked)),
        }
    }
}

/// The application's named drivers.
///
/// Register drivers through [`RegistersDrivers::papermux_drivers`] in a
/// service provider's `register` method or the application's
/// `with_services` callback. Each application has its own registry, so
/// separately created applications never share drivers.
///
/// Registration itself never fails. A name that is empty or malformed,
/// already registered, or reserved by a built-in driver is recorded and
/// rejected when the application boots, with
/// [`PaperMuxError::InvalidConfiguration`]: it never replaces another
/// driver.
///
/// The registry starts with the built-in drivers whose Cargo features are
/// enabled: `anydoc`, which is by default, and `liteparse`.
pub struct Drivers {
    registered: Vec<Arc<Registered>>,
    problems: Vec<ConfigurationProblem>,
}

impl Default for Drivers {
    fn default() -> Self {
        let mut drivers = Self {
            registered: Vec::new(),
            problems: Vec::new(),
        };
        for policy in BUILT_INS {
            if let Some(create) = policy.factory {
                drivers
                    .registered
                    .push(Arc::new(create(policy.name.to_owned())));
            }
        }
        drivers
    }
}

impl Drivers {
    /// Registers Markdown only, even if the driver implements [`DocumentDriver`].
    ///
    /// A name is 1 to 64 lowercase ASCII letters, digits, `-` and `_`,
    /// starting with a letter or digit. The built-in names `anydoc` and
    /// `liteparse` are reserved, whether or not their features are enabled.
    pub fn add(&mut self, name: impl Into<String>, driver: impl Driver) -> &mut Self {
        self.register(Registered::markdown_only(name.into(), driver))
    }

    /// Register one instance for both Markdown and structured extraction.
    pub fn add_document_driver(
        &mut self,
        name: impl Into<String>,
        driver: impl DocumentDriver,
    ) -> &mut Self {
        self.register(Registered::with_documents(name.into(), driver))
    }

    fn register(&mut self, registration: Registered) -> &mut Self {
        let problem = if !is_valid_name(&registration.name) {
            ConfigurationProblem::InvalidDriverName {
                name: registration.name,
            }
        } else if built_in(&registration.name).is_some() {
            ConfigurationProblem::ReservedDriverName {
                name: registration.name,
            }
        } else if self.get(&registration.name).is_some() {
            ConfigurationProblem::DuplicateDriver {
                name: registration.name,
            }
        } else {
            self.registered.push(Arc::new(registration));
            return self;
        };
        self.problems.push(problem);
        self
    }

    fn get(&self, name: &str) -> Option<&Arc<Registered>> {
        self.registered.iter().find(|driver| driver.name == name)
    }

    /// The registered drivers' names.
    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.registered.iter().map(|driver| driver.name.as_str())
    }

    /// The first registration problem, if any.
    pub(crate) fn problem(&self) -> Option<&ConfigurationProblem> {
        self.problems.first()
    }

    /// Looks up a driver by name, telling a compiled-out built-in driver
    /// apart from a name nothing registered.
    pub(crate) fn select(&self, name: &str) -> Result<Arc<Registered>, Unselectable> {
        match self.get(name) {
            Some(driver) => Ok(Arc::clone(driver)),
            None if built_in(name).is_some() => Err(Unselectable::Unavailable),
            None => Err(Unselectable::Unknown),
        }
    }
}

/// Why a driver name selects no driver.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Unselectable {
    /// Nothing is registered under the name.
    Unknown,
    /// The name is a built-in driver's whose feature is disabled.
    Unavailable,
}

impl From<Unselectable> for PaperMuxError {
    fn from(reason: Unselectable) -> Self {
        match reason {
            Unselectable::Unknown => Self::UnknownDriver,
            Unselectable::Unavailable => Self::DriverUnavailable,
        }
    }
}

/// Lists the registered names, never the drivers' own state.
impl fmt::Debug for Drivers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.registered.iter().map(|driver| &driver.name))
            .finish()
    }
}

fn is_valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts_well = bytes
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit());
    starts_well
        && name.len() <= MAX_NAME_LEN
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_'
        })
}

/// Registers PaperMux drivers from a service provider or the application's
/// `with_services` callback.
///
/// ```no_run
/// use laravel::Application;
/// use papermux_laravel::{PaperMuxServiceProvider, RegistersDrivers};
/// # struct Scanner;
/// # impl papermux_laravel::Driver for Scanner {
/// #     type Options = ();
/// #     fn supports(&self, _: papermux_laravel::InputFormat) -> bool { true }
/// #     async fn markdown(&self, _: papermux_laravel::Input, (): &())
/// #         -> Result<String, papermux_laravel::PaperMuxError> { Ok(String::new()) }
/// # }
///
/// Application::configure()
///     .with_providers(|providers| {
///         providers.add(PaperMuxServiceProvider);
///     })
///     .with_services(|app| {
///         app.papermux_drivers().add("scanner", Scanner);
///     });
/// ```
pub trait RegistersDrivers {
    /// The application's driver registry.
    fn papermux_drivers(&mut self) -> &mut Drivers;
}

impl RegistersDrivers for Registrar {
    fn papermux_drivers(&mut self) -> &mut Drivers {
        self.builder()
    }
}
