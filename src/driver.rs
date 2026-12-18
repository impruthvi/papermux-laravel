//! The driver contract and the per-application registry of named drivers.
//!
//! Drivers receive only resolved input: bytes within the input size limit and
//! a format their container signature does not contradict. Sources, uploads,
//! storage disks and size limits are PaperMux's concern, never a driver's.

use std::fmt;
use std::pin::Pin;
use std::sync::Arc;

use laravel::container::Registrar;

use crate::{ConfigurationProblem, InputFormat, PaperMuxError};

/// The names of PaperMux's built-in drivers. They are reserved whether or not
/// their Cargo feature is enabled, so enabling one later cannot change what an
/// application's own registration means.
const BUILT_IN: &[&str] = &["anydoc"];

/// The longest driver name accepted, in bytes.
const MAX_NAME_LEN: usize = 64;

/// An adapter that makes an engine available through PaperMux.
///
/// Markdown is the one operation every driver offers. A driver may support
/// only some [`InputFormat`]s and should fail the others with
/// [`PaperMuxError::UnsupportedFormat`].
///
/// A driver is shared by every extraction in the application, possibly at
/// the same time, so it must be `Send + Sync` and should keep per-extraction
/// state on the stack. Implement the method as an `async fn`:
///
/// ```
/// use papermux_laravel::{Driver, Input, InputFormat, PaperMuxError};
///
/// /// Renders plain-text CSV as a bullet per row.
/// struct CsvRows;
///
/// impl Driver for CsvRows {
///     async fn markdown(&self, input: Input) -> Result<String, PaperMuxError> {
///         if input.format() != InputFormat::Csv {
///             return Err(PaperMuxError::UnsupportedFormat);
///         }
///         let text = std::str::from_utf8(input.bytes())
///             .map_err(|_| PaperMuxError::InvalidDocument)?;
///         Ok(text.lines().map(|row| format!("- {row}\n")).collect())
///     }
/// }
/// ```
///
/// The future runs on an async worker thread. Move parsing that takes more
/// than a few microseconds onto a blocking thread with
/// [`laravel::task::spawn_blocking`], taking ownership of the bytes with
/// [`Input::into_bytes`] rather than copying them.
///
/// Return PaperMux's typed errors, such as
/// [`InvalidDocument`](PaperMuxError::InvalidDocument) for damaged input or
/// [`ExtractionFailed`](PaperMuxError::ExtractionFailed) otherwise, and keep
/// engine messages, which can quote the document, out of them. PaperMux
/// never retries a failed extraction or hands it to another driver.
///
/// PaperMux does not catch a panic in a driver's future: it unwinds into the
/// handler, job or command awaiting the extraction, like any other panic in
/// application code.
pub trait Driver: Send + Sync + 'static {
    /// Extracts the document as Markdown.
    fn markdown(&self, input: Input) -> impl Future<Output = Result<String, PaperMuxError>> + Send;
}

/// A document resolved for a driver.
///
/// By the time a driver sees it, the source has been read, the input size
/// limit enforced against the bytes actually read, and the format resolved
/// from its hint and checked against the content's container signature.
/// Formats that share a container, such as DOCX and XLSX, are not yet told
/// apart, and the content may still be damaged.
pub struct Input {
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
        Self { bytes, format }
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

type MarkdownFuture<'a> = Pin<Box<dyn Future<Output = Result<String, PaperMuxError>> + Send + 'a>>;

/// [`Driver`] in a form that can be stored behind a pointer.
trait AnyDriver: Send + Sync {
    fn markdown(&self, input: Input) -> MarkdownFuture<'_>;
}

impl<D: Driver> AnyDriver for D {
    fn markdown(&self, input: Input) -> MarkdownFuture<'_> {
        Box::pin(Driver::markdown(self, input))
    }
}

/// A driver registered under a name.
pub(crate) struct Registered {
    name: String,
    driver: Box<dyn AnyDriver>,
}

impl Registered {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) async fn markdown(&self, input: Input) -> Result<String, PaperMuxError> {
        self.driver.markdown(input).await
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
/// With the `anydoc` feature enabled, the registry starts with the built-in
/// `anydoc` driver.
pub struct Drivers {
    registered: Vec<Arc<Registered>>,
    problems: Vec<ConfigurationProblem>,
}

impl Default for Drivers {
    fn default() -> Self {
        #[cfg_attr(
            not(feature = "anydoc"),
            expect(unused_mut, reason = "only built-in drivers are added here")
        )]
        let mut drivers = Self {
            registered: Vec::new(),
            problems: Vec::new(),
        };
        #[cfg(feature = "anydoc")]
        drivers.insert("anydoc".to_owned(), crate::anydoc::AnyDoc);
        drivers
    }
}

impl Drivers {
    /// Registers a driver under a name.
    ///
    /// A name is 1 to 64 lowercase ASCII letters, digits, `-` and `_`,
    /// starting with a letter or digit. Built-in names such as `anydoc` are
    /// reserved.
    pub fn add(&mut self, name: impl Into<String>, driver: impl Driver) -> &mut Self {
        let name = name.into();
        let problem = if !is_valid_name(&name) {
            ConfigurationProblem::InvalidDriverName { name }
        } else if BUILT_IN.contains(&name.as_str()) {
            ConfigurationProblem::ReservedDriverName { name }
        } else if self.get(&name).is_some() {
            ConfigurationProblem::DuplicateDriver { name }
        } else {
            self.insert(name, driver);
            return self;
        };
        self.problems.push(problem);
        self
    }

    fn insert(&mut self, name: String, driver: impl Driver) {
        self.registered.push(Arc::new(Registered {
            name,
            driver: Box::new(driver),
        }));
    }

    fn get(&self, name: &str) -> Option<&Arc<Registered>> {
        self.registered.iter().find(|driver| driver.name == name)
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
            None if BUILT_IN.contains(&name) => Err(Unselectable::Unavailable),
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
/// #     async fn markdown(&self, _: papermux_laravel::Input)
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
